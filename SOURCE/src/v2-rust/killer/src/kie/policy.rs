//! Policy & governance: no blind automation. Every plan is checked before apply.
use super::plan::{Action, Plan};
use std::collections::BTreeSet;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Policy {
    pub allow_delete: bool,
    pub protected_types: BTreeSet<String>,
    pub max_changes: Option<usize>,
}
impl Default for Policy {
    fn default() -> Self {
        Policy { allow_delete: false, protected_types: BTreeSet::new(), max_changes: None }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Violation(pub String);

pub fn evaluate(policy: &Policy, plan: &Plan) -> Vec<Violation> {
    let mut out = Vec::new();
    let changes = plan.steps.iter().filter(|s| s.action != Action::Noop).count();
    if let Some(max) = policy.max_changes {
        if changes > max {
            out.push(Violation(format!("plan has {} changes, policy max is {}", changes, max)));
        }
    }
    for step in &plan.steps {
        if step.action == Action::Delete || step.action == Action::Replace {
            if !policy.allow_delete {
                out.push(Violation(format!("delete of {} not allowed by policy", step.resource_id)));
            }
            if step.protected {
                out.push(Violation(format!("{} is delete-protected", step.resource_id)));
            }
            let rtype = step.resource_id.rsplit_once('.').map(|(t, _)| t).unwrap_or("");
            if policy.protected_types.contains(rtype) {
                out.push(Violation(format!("type {} is protected by policy", rtype)));
            }
        }
    }
    out
}
