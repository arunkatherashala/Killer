//! KIE — Killer Infrastructure Engine (v0.1).
//!
//! Native infrastructure management for the Killer platform: typed K-IR,
//! deterministic explainable plans, versioned state, provider capabilities,
//! policy-gated apply, drift detection and interrupted-apply recovery.
//! No Terraform/Pulumi/CloudFormation runtime dependency; cloud APIs sit
//! behind the `Provider` trait. v0.1 proves the engine against a mock
//! provider; AWS S3 is the first real provider (next milestone).
//! Architecture: DOCS/KIE_ARCHITECTURE.md
pub mod graph;
pub mod ir;
pub mod plan;
pub mod policy;
pub mod provider;
pub mod state;

#[cfg(test)]
mod tests {
    use super::ir::{Resource, System, Value};
    use super::plan::{apply, plan, refresh, Action};
    use super::policy::Policy;
    use super::provider::{MockProvider, Provider};
    use super::state::State;
    use std::collections::BTreeMap;

    fn system() -> System {
        let mut s = System::new("kore-platform");
        s.add(Resource::new("mock.bucket", "lake")
            .prop("bucket_name", Value::s("kore-lake"))
            .prop("versioning", Value::Bool(true))).unwrap();
        s.add(Resource::new("mock.queue", "jobs")
            .prop("retention", Value::Int(7))
            .depends("mock.bucket.lake")).unwrap();
        s
    }
    fn permissive() -> Policy { Policy { allow_delete: true, ..Default::default() } }

    #[test]
    fn duplicate_resource_rejected() {
        let mut s = system();
        let dup = Resource::new("mock.bucket", "lake");
        assert!(s.add(dup).is_err());
    }

    #[test]
    fn unknown_dependency_rejected() {
        let mut s = System::new("x");
        s.add(Resource::new("mock.queue", "q").depends("mock.bucket.missing")).unwrap();
        assert!(s.validate().is_err());
    }

    #[test]
    fn cycle_rejected() {
        let mut s = System::new("x");
        s.add(Resource::new("mock.bucket", "a").depends("mock.bucket.b")).unwrap();
        s.add(Resource::new("mock.bucket", "b").depends("mock.bucket.a")).unwrap();
        let state = State::new("x");
        let err = plan(&s, &state, &BTreeMap::new(), &[]).unwrap_err();
        assert!(format!("{}", err).contains("cycle"), "{}", err);
    }

    #[test]
    fn plan_is_deterministic_and_dependency_ordered() {
        let s = system();
        let state = State::new("kore-platform");
        let p1 = plan(&s, &state, &BTreeMap::new(), &[]).unwrap();
        let p2 = plan(&s, &state, &BTreeMap::new(), &[]).unwrap();
        assert_eq!(p1.render(), p2.render());
        assert_eq!(p1.steps[0].resource_id, "mock.bucket.lake");
        assert_eq!(p1.steps[1].resource_id, "mock.queue.jobs");
        assert!(p1.steps.iter().all(|st| st.action == Action::Create));
        assert!(p1.steps.iter().all(|st| !st.reason.is_empty()));
    }

    #[test]
    fn apply_then_noop_plan() {
        let s = system();
        let mut state = State::new("kore-platform");
        let mut provider = MockProvider::new();
        let p = plan(&s, &state, &BTreeMap::new(), &[]).unwrap();
        let report = apply(&p, &s, &mut state, &mut provider, &permissive()).unwrap();
        assert_eq!(report.completed.len(), 2);
        assert!(report.failed.is_none());
        let observed = refresh(&mut provider, &state).unwrap();
        let p2 = plan(&s, &state, &observed, &[]).unwrap();
        assert!(p2.is_empty(), "{}", p2.render());
    }

    #[test]
    fn drift_detected_and_corrected() {
        let s = system();
        let mut state = State::new("kore-platform");
        let mut provider = MockProvider::new();
        let p = plan(&s, &state, &BTreeMap::new(), &[]).unwrap();
        apply(&p, &s, &mut state, &mut provider, &permissive()).unwrap();
        provider.inject_drift("mock://mock.bucket.lake", "versioning", Value::Bool(false));
        let observed = refresh(&mut provider, &state).unwrap();
        let p2 = plan(&s, &state, &observed, &[]).unwrap();
        let step = p2.steps.iter().find(|st| st.resource_id == "mock.bucket.lake").unwrap();
        assert_eq!(step.action, Action::Update);
        assert!(step.reason.contains("drift"), "{}", step.reason);
        apply(&p2, &s, &mut state, &mut provider, &permissive()).unwrap();
        let observed = refresh(&mut provider, &state).unwrap();
        assert!(plan(&s, &state, &observed, &[]).unwrap().is_empty());
    }

    #[test]
    fn delete_protection_and_policy() {
        let mut s = System::new("kore-platform");
        s.add(Resource::new("mock.bucket", "lake").protected()).unwrap();
        let mut state = State::new("kore-platform");
        let mut provider = MockProvider::new();
        let p = plan(&s, &state, &BTreeMap::new(), &[]).unwrap();
        apply(&p, &s, &mut state, &mut provider, &permissive()).unwrap();
        // Remove from desired: delete planned, but protected + default policy refuses.
        let empty = System::new("kore-platform");
        let observed = refresh(&mut provider, &state).unwrap();
        let p2 = plan(&empty, &state, &observed, &[]).unwrap();
        assert_eq!(p2.steps[0].action, Action::Delete);
        let err = apply(&p2, &empty, &mut state, &mut provider, &Policy::default()).unwrap_err();
        assert!(format!("{}", err).contains("protected"), "{}", err);
        assert!(state.resources.contains_key("mock.bucket.lake"));
    }

    #[test]
    fn interrupted_apply_recovers_by_replan() {
        let s = system();
        let mut state = State::new("kore-platform");
        let mut provider = MockProvider::new();
        provider.fail_next = 1; // first create fails
        let p = plan(&s, &state, &BTreeMap::new(), &[]).unwrap();
        let report = apply(&p, &s, &mut state, &mut provider, &permissive()).unwrap();
        assert!(report.failed.is_some());
        // Re-plan from partial state and finish.
        let observed = refresh(&mut provider, &state).unwrap();
        let p2 = plan(&s, &state, &observed, &[]).unwrap();
        let report2 = apply(&p2, &s, &mut state, &mut provider, &permissive()).unwrap();
        assert!(report2.failed.is_none());
        let observed = refresh(&mut provider, &state).unwrap();
        assert!(plan(&s, &state, &observed, &[]).unwrap().is_empty());
        assert!(state.journal.iter().any(|j| j.action == "failed"));
    }

    #[test]
    fn replace_on_change_prop() {
        let s = system();
        let mut state = State::new("kore-platform");
        let mut provider = MockProvider::new();
        let p = plan(&s, &state, &BTreeMap::new(), &[]).unwrap();
        apply(&p, &s, &mut state, &mut provider, &permissive()).unwrap();
        let mut s2 = System::new("kore-platform");
        s2.add(Resource::new("mock.bucket", "lake")
            .prop("bucket_name", Value::s("kore-lake-2"))
            .prop("versioning", Value::Bool(true))).unwrap();
        s2.add(Resource::new("mock.queue", "jobs")
            .prop("retention", Value::Int(7)).depends("mock.bucket.lake")).unwrap();
        let observed = refresh(&mut provider, &state).unwrap();
        let caps = provider.capabilities();
        let p2 = plan(&s2, &state, &observed, &caps.replace_on_change).unwrap();
        let step = p2.steps.iter().find(|st| st.resource_id == "mock.bucket.lake").unwrap();
        assert_eq!(step.action, Action::Replace);
    }

    #[test]
    fn state_round_trip_and_migration() {
        let s = system();
        let mut state = State::new("kore-platform");
        let mut provider = MockProvider::new();
        let p = plan(&s, &state, &BTreeMap::new(), &[]).unwrap();
        apply(&p, &s, &mut state, &mut provider, &permissive()).unwrap();
        let decoded = State::decode(&state.encode()).unwrap();
        assert_eq!(decoded.resources.len(), 2);
        assert_eq!(decoded.resources["mock.bucket.lake"].props["bucket_name"], Value::s("kore-lake"));
        // v1 state migrates to v2.
        let v1 = "kie-state v1\nsystem kore-platform\nresource mock.bucket.lake mock.bucket\nprop mock.bucket.lake versioning true\n";
        let migrated = State::decode(v1).unwrap();
        assert_eq!(migrated.version, super::state::STATE_VERSION);
        assert_eq!(migrated.resources["mock.bucket.lake"].provider_id, "mock.bucket.lake");
        // Future version refused loudly.
        assert!(State::decode("kie-state v99\nsystem x\n").is_err());
    }

    #[test]
    fn import_existing_resource() {
        let mut provider = MockProvider::new();
        let r = Resource::new("mock.bucket", "existing").prop("versioning", Value::Bool(true));
        let obs = provider.create(&r).unwrap();
        let imported = provider.import("mock.bucket", &obs.provider_id).unwrap();
        assert_eq!(imported.props["versioning"], Value::Bool(true));
        assert!(provider.import("mock.bucket", "mock://nope").is_err());
    }
}
