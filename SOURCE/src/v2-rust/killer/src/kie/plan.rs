//! K-Plan: deterministic, explainable planning and safe apply with recovery.
//! Every step carries a reason, dependency path and risk class.
use super::graph::{dependency_path, topo_order, CycleError};
use super::ir::{Resource, System, Value};
use super::policy::{evaluate, Policy, Violation};
use super::provider::{Observed, Provider, ProviderError};
use super::state::{State, StateResource};
use std::collections::BTreeMap;
use std::fmt;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    Create,
    Update,
    Delete,
    Replace,
    Noop,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Risk {
    Low,
    Medium,
    High,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Step {
    pub action: Action,
    pub resource_id: String,
    pub reason: String,
    pub dependency_path: Vec<String>,
    pub risk: Risk,
    pub protected: bool,
    pub changed_keys: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Plan {
    pub system: String,
    pub steps: Vec<Step>,
}
impl Plan {
    /// Deterministic rendering: identical inputs render byte-identically.
    pub fn render(&self) -> String {
        let mut s = format!("plan for {}\n", self.system);
        for step in &self.steps {
            s.push_str(&format!(
                "{:?} {} risk={:?} reason={} path={} changed={}\n",
                step.action,
                step.resource_id,
                step.risk,
                step.reason,
                step.dependency_path.join("->"),
                step.changed_keys.join(",")
            ));
        }
        s
    }
    pub fn is_empty(&self) -> bool {
        self.steps.iter().all(|s| s.action == Action::Noop)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PlanError {
    Cycle(CycleError),
    Policy(Vec<Violation>),
    Provider(ProviderError),
}
impl fmt::Display for PlanError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            PlanError::Cycle(c) => write!(f, "{}", c),
            PlanError::Policy(v) => write!(
                f,
                "policy violations: {}",
                v.iter().map(|x| x.0.clone()).collect::<Vec<_>>().join("; ")
            ),
            PlanError::Provider(p) => write!(f, "{}", p),
        }
    }
}
impl std::error::Error for PlanError {}

fn changed_keys(desired: &BTreeMap<String, Value>, actual: &BTreeMap<String, Value>) -> Vec<String> {
    let mut keys: Vec<String> = desired.keys().chain(actual.keys()).cloned().collect();
    keys.sort();
    keys.dedup();
    keys.into_iter().filter(|k| desired.get(k) != actual.get(k)).collect()
}

/// Build a plan. `observed` is refreshed reality (drift detection); when a
/// resource is in state but missing in observed, it is planned for re-create.
pub fn plan(
    desired: &System,
    state: &State,
    observed: &BTreeMap<String, Option<Observed>>,
    replace_on_change: &[String],
) -> Result<Plan, PlanError> {
    desired
        .validate()
        .map_err(|e| PlanError::Provider(ProviderError(e.to_string())))?;
    let order = topo_order(desired).map_err(PlanError::Cycle)?;
    let mut steps = Vec::new();
    for id in &order {
        let r = &desired.resources[id];
        let path = dependency_path(desired, id);
        match state.resources.get(id) {
            None => steps.push(Step {
                action: Action::Create,
                resource_id: id.clone(),
                reason: "not in state".into(),
                dependency_path: path,
                risk: Risk::Low,
                protected: r.protected,
                changed_keys: r.props.keys().cloned().collect(),
            }),
            Some(sr) => {
                let obs = observed.get(id).cloned().flatten();
                match obs {
                    None => steps.push(Step {
                        action: Action::Create,
                        resource_id: id.clone(),
                        reason: "in state but missing in provider (drift: deleted out-of-band)".into(),
                        dependency_path: path,
                        risk: Risk::Medium,
                        protected: r.protected,
                        changed_keys: r.props.keys().cloned().collect(),
                    }),
                    Some(obs) => {
                        let changed = changed_keys(&r.props, &obs.props);
                        if changed.is_empty() {
                            steps.push(Step {
                                action: Action::Noop,
                                resource_id: id.clone(),
                                reason: "desired matches observed".into(),
                                dependency_path: path,
                                risk: Risk::Low,
                                protected: r.protected,
                                changed_keys: vec![],
                            });
                        } else if changed.iter().any(|k| replace_on_change.contains(k)) {
                            steps.push(Step {
                                action: Action::Replace,
                                resource_id: id.clone(),
                                reason: format!("replace-on-change prop changed: {}", changed.join(",")),
                                dependency_path: path,
                                risk: Risk::High,
                                protected: r.protected,
                                changed_keys: changed,
                            });
                        } else {
                            let drift = sr.props != obs.props;
                            steps.push(Step {
                                action: Action::Update,
                                resource_id: id.clone(),
                                reason: if drift {
                                    "drift detected: observed differs from state".into()
                                } else {
                                    "desired props changed".into()
                                },
                                dependency_path: path,
                                risk: Risk::Medium,
                                protected: r.protected,
                                changed_keys: changed,
                            });
                        }
                    }
                }
            }
        }
    }
    // Deletes: in state, not desired. Reverse id order keeps it deterministic;
    // dependency-safe delete ordering arrives with graph edges in state (v0.2).
    let mut deletes: Vec<&String> = state
        .resources
        .keys()
        .filter(|id| !desired.resources.contains_key(*id))
        .collect();
    deletes.sort();
    deletes.reverse();
    for id in deletes {
        let sr = &state.resources[id];
        steps.push(Step {
            action: Action::Delete,
            resource_id: id.clone(),
            reason: "in state but not in desired system".into(),
            dependency_path: vec![id.clone()],
            risk: Risk::High,
            protected: sr.protected,
            changed_keys: vec![],
        });
    }
    Ok(Plan {
        system: desired.name.clone(),
        steps,
    })
}

/// Refresh observed reality for everything in state.
pub fn refresh<P: Provider>(provider: &mut P, state: &State) -> Result<BTreeMap<String, Option<Observed>>, PlanError> {
    let mut out = BTreeMap::new();
    for (id, sr) in &state.resources {
        out.insert(
            id.clone(),
            provider
                .read(&sr.resource_type, &sr.provider_id)
                .map_err(PlanError::Provider)?,
        );
    }
    Ok(out)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ApplyReport {
    pub completed: Vec<String>,
    pub failed: Option<String>,
}

/// Apply a plan under policy. On provider failure, stops immediately; state
/// already reflects completed steps, so re-planning resumes the remainder
/// (interrupted-apply recovery). Journal records every step.
pub fn apply<P: Provider>(
    plan: &Plan,
    desired: &System,
    state: &mut State,
    provider: &mut P,
    policy: &Policy,
) -> Result<ApplyReport, PlanError> {
    let violations = evaluate(policy, plan);
    if !violations.is_empty() {
        return Err(PlanError::Policy(violations));
    }
    let mut report = ApplyReport {
        completed: Vec::new(),
        failed: None,
    };
    for step in &plan.steps {
        let id = &step.resource_id;
        let result: Result<(), ProviderError> = (|| match step.action {
            Action::Noop => Ok(()),
            Action::Create => {
                let r: &Resource = &desired.resources[id];
                let obs = provider.create(r)?;
                state.resources.insert(
                    id.clone(),
                    StateResource {
                        resource_type: r.resource_type.clone(),
                        provider_id: obs.provider_id,
                        props: obs.props,
                        protected: r.protected,
                    },
                );
                Ok(())
            }
            Action::Update => {
                let r: &Resource = &desired.resources[id];
                let pid = state.resources[id].provider_id.clone();
                let obs = provider.update(r, &pid)?;
                let sr = state
                    .resources
                    .get_mut(id)
                    .ok_or_else(|| ProviderError(format!("update: {} missing from state", id)))?;
                sr.props = obs.props;
                sr.protected = r.protected;
                Ok(())
            }
            Action::Replace => {
                let r: &Resource = &desired.resources[id];
                let pid = state.resources[id].provider_id.clone();
                provider.delete(&r.resource_type, &pid)?;
                let obs = provider.create(r)?;
                state.resources.insert(
                    id.clone(),
                    StateResource {
                        resource_type: r.resource_type.clone(),
                        provider_id: obs.provider_id,
                        props: obs.props,
                        protected: r.protected,
                    },
                );
                Ok(())
            }
            Action::Delete => {
                let sr = state.resources[id].clone();
                provider.delete(&sr.resource_type, &sr.provider_id)?;
                state.resources.remove(id);
                Ok(())
            }
        })();
        match result {
            Ok(()) => {
                if step.action != Action::Noop {
                    state.record(&format!("{:?}", step.action).to_lowercase(), id, &step.reason);
                    report.completed.push(id.clone());
                }
            }
            Err(e) => {
                state.record("failed", id, &e.0);
                report.failed = Some(format!("{}: {}", id, e.0));
                return Ok(report);
            }
        }
    }
    Ok(report)
}
