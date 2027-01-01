//! KIE — Killer Infrastructure Engine (v0.3).
//!
//! Native infrastructure management for the Killer platform: typed K-IR,
//! deterministic explainable plans, versioned state, provider capabilities,
//! policy-gated apply, drift detection and interrupted-apply recovery.
//! No Terraform/Pulumi/CloudFormation runtime dependency; cloud APIs sit
//! behind the `Provider` trait. v0.1 proves the engine against a mock
//! provider; AWS S3 is the first real provider (next milestone).
//! Architecture: DOCS/KIE_ARCHITECTURE.md
pub mod aws;
pub mod creds;
pub mod graph;
pub mod ir;
pub mod plan;
pub mod policy;
pub mod provider;
pub mod sha256;
pub mod state;
pub mod syntax;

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
        s.add(
            Resource::new("mock.bucket", "lake")
                .prop("bucket_name", Value::s("kore-lake"))
                .prop("versioning", Value::Bool(true)),
        )
        .unwrap();
        s.add(
            Resource::new("mock.queue", "jobs")
                .prop("retention", Value::Int(7))
                .depends("mock.bucket.lake"),
        )
        .unwrap();
        s
    }
    fn permissive() -> Policy {
        Policy {
            allow_delete: true,
            ..Default::default()
        }
    }

    #[test]
    fn duplicate_resource_rejected() {
        let mut s = system();
        let dup = Resource::new("mock.bucket", "lake");
        assert!(s.add(dup).is_err());
    }

    #[test]
    fn unknown_dependency_rejected() {
        let mut s = System::new("x");
        s.add(Resource::new("mock.queue", "q").depends("mock.bucket.missing"))
            .unwrap();
        assert!(s.validate().is_err());
    }

    #[test]
    fn cycle_rejected() {
        let mut s = System::new("x");
        s.add(Resource::new("mock.bucket", "a").depends("mock.bucket.b"))
            .unwrap();
        s.add(Resource::new("mock.bucket", "b").depends("mock.bucket.a"))
            .unwrap();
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
        s2.add(
            Resource::new("mock.bucket", "lake")
                .prop("bucket_name", Value::s("kore-lake-2"))
                .prop("versioning", Value::Bool(true)),
        )
        .unwrap();
        s2.add(
            Resource::new("mock.queue", "jobs")
                .prop("retention", Value::Int(7))
                .depends("mock.bucket.lake"),
        )
        .unwrap();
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
        assert_eq!(
            decoded.resources["mock.bucket.lake"].props["bucket_name"],
            Value::s("kore-lake")
        );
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

    #[test]
    fn sha256_known_vectors() {
        assert_eq!(
            super::sha256::sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert_eq!(
            super::sha256::sha256_hex(b""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
    }
    #[test]
    fn sigv4_aws_documented_example() {
        // AWS's own documented SigV4 example (IAM ListUsers): exact signature.
        let creds = super::aws::Credentials {
            access_key: "AKIDEXAMPLE".into(),
            secret_key: "wJalrXUtnFEMI/K7MDENG+bPxRfiCYEXAMPLEKEY".into(),
            session_token: None,
        };
        let headers = vec![
            (
                "content-type".to_string(),
                "application/x-www-form-urlencoded; charset=utf-8".to_string(),
            ),
            ("host".to_string(), "iam.amazonaws.com".to_string()),
            ("x-amz-date".to_string(), "20150830T123600Z".to_string()),
        ];
        let a = super::aws::sigv4_sign(
            &creds,
            "us-east-1",
            "iam",
            "GET",
            "/",
            "Action=ListUsers&Version=2010-05-08",
            &headers,
            &super::sha256::sha256_hex(b""),
            "20150830T123600Z",
        );
        assert_eq!(
            a,
            "AWS4-HMAC-SHA256 Credential=AKIDEXAMPLE/20150830/us-east-1/iam/aws4_request, \
            SignedHeaders=content-type;host;x-amz-date, \
            Signature=5d672d79c15b13162d9279b0855cfba6789a8edb4c82c400e06b5924a6f2b5d7"
        );
        assert!(!format!("{:?}", creds).contains("wJalr")); // secret never in Debug
    }
    #[test]
    fn sigv4_session_token_is_signed_header() {
        let base = super::aws::Credentials {
            access_key: "AKIDEXAMPLE".into(),
            secret_key: "secret".into(),
            session_token: None,
        };
        let with = super::aws::Credentials {
            session_token: Some("TOKEN123".into()),
            ..base.clone()
        };
        let a = super::aws::sigv4_authorization(
            &base,
            "us-east-1",
            "s3",
            "GET",
            "b.s3.us-east-1.amazonaws.com",
            "/",
            "",
            "",
            "20270101T000000Z",
        );
        let b = super::aws::sigv4_authorization(
            &with,
            "us-east-1",
            "s3",
            "GET",
            "b.s3.us-east-1.amazonaws.com",
            "/",
            "",
            "",
            "20270101T000000Z",
        );
        assert!(
            b.contains("SignedHeaders=host;x-amz-content-sha256;x-amz-date;x-amz-security-token"),
            "{}",
            b
        );
        assert_ne!(a, b); // token changes the signature, not just an unsigned header
                          // S3 call carries the token header itself.
        use super::aws::{HttpResponse, MockTransport, S3Provider};
        use super::provider::Provider;
        let mut p = S3Provider::new(MockTransport::default(), with, "us-east-1");
        p.amz_date = "20270101T000000Z".into();
        p.transport.responses = vec![HttpResponse {
            status: 404,
            body: String::new(),
        }];
        assert!(p.read("aws.s3.bucket", "s3://gone-bucket").unwrap().is_none());
        assert!(p.transport.requests[0]
            .headers
            .iter()
            .any(|(k, v)| k == "x-amz-security-token" && v == "TOKEN123"));
    }
    #[test]
    fn amz_date_real_clock_conversion() {
        assert_eq!(super::aws::amz_date_from_unix(0), "19700101T000000Z");
        assert_eq!(super::aws::amz_date_from_unix(1_440_938_160), "20150830T123600Z");
        assert_eq!(super::aws::amz_date_from_unix(951_782_400), "20000229T000000Z"); // leap day
        let now = super::aws::amz_date_now();
        assert_eq!(now.len(), 16);
        assert!(now.ends_with('Z') && now.as_bytes()[8] == b'T');
        assert_ne!(now, "20270101T000000Z"); // not the old hardcoded value
    }
    #[test]
    fn https_transport_refuses_plain_http() {
        use super::aws::{HttpRequest, HttpTransport, HttpsTransport};
        let mut t = HttpsTransport::default();
        let req = HttpRequest {
            method: "GET".into(),
            url: "http://example.com/".into(),
            headers: vec![],
            body: String::new(),
        };
        let err = t.send(&req).unwrap_err();
        assert!(format!("{}", err).contains("non-https"), "{}", err);
    }
    #[test]
    fn s3_provider_mock_http_create_read_delete() {
        use super::aws::{Credentials, HttpResponse, MockTransport, S3Provider};
        use super::provider::Provider;
        let creds = Credentials {
            access_key: "AKIDEXAMPLE".into(),
            secret_key: "secret".into(),
            session_token: None,
        };
        let mut tags = BTreeMap::new();
        tags.insert("env".to_string(), Value::s("prod"));
        let r = Resource::new("aws.s3.bucket", "lake")
            .prop("bucket_name", Value::s("kore-lake-123"))
            .prop("versioning", Value::Bool(true))
            .prop("tags", Value::Map(tags));
        let mut p = S3Provider::new(MockTransport::default(), creds, "ap-south-1");
        let obs = p.create(&r).unwrap();
        assert_eq!(obs.provider_id, "s3://kore-lake-123");
        let reqs = &p.transport.requests;
        assert_eq!(reqs.len(), 3); // create + versioning + tagging
        assert!(reqs[0].url.contains("kore-lake-123.s3.ap-south-1.amazonaws.com"));
        assert!(reqs[0].body.contains("ap-south-1"));
        assert!(reqs[1].url.contains("versioning") && reqs[1].body.contains("Enabled"));
        assert!(reqs[2].body.contains("prod"));
        assert!(reqs.iter().all(|q| q
            .headers
            .iter()
            .any(|(k, v)| k == "authorization" && v.starts_with("AWS4-HMAC-SHA256"))));
        // read: HEAD 200, versioning Enabled, tagging XML
        p.transport.responses = vec![
            HttpResponse {
                status: 200,
                body: String::new(),
            },
            HttpResponse {
                status: 200,
                body: "<VersioningConfiguration><Status>Enabled</Status></VersioningConfiguration>".into(),
            },
            HttpResponse {
                status: 200,
                body: "<Tagging><TagSet><Tag><Key>env</Key><Value>prod</Value></Tag></TagSet></Tagging>".into(),
            },
        ];
        let read = p.read("aws.s3.bucket", "s3://kore-lake-123").unwrap().unwrap();
        assert_eq!(read.props["versioning"], Value::Bool(true));
        // 404 -> None (drift/deleted outside)
        p.transport.responses = vec![HttpResponse {
            status: 404,
            body: String::new(),
        }];
        assert!(p.read("aws.s3.bucket", "s3://gone-bucket").unwrap().is_none());
        // invalid bucket name rejected before any HTTP
        let bad = Resource::new("aws.s3.bucket", "x").prop("bucket_name", Value::s("Bad_Name!"));
        assert!(p.create(&bad).is_err());
        // non-empty delete error surfaces loudly
        p.transport.responses = vec![HttpResponse {
            status: 409,
            body: "<Error><Code>BucketNotEmpty</Code></Error>".into(),
        }];
        assert!(format!("{}", p.delete("aws.s3.bucket", "s3://kore-lake-123").unwrap_err()).contains("BucketNotEmpty"));
    }
    #[test]
    fn syntax_lowers_to_kir_and_plans() {
        let src = r#"system "kore-platform" {
            resource aws.s3.bucket lake {
                bucket_name = "kore-lake-123"
                versioning = true
                protected = true
                tags = { env = "prod" }
            }
            resource mock.queue jobs { retention = 7 depends_on = ["aws.s3.bucket.lake"] }
        }"#;
        let s = super::syntax::parse_system(src).unwrap();
        assert_eq!(s.resources.len(), 2);
        assert!(s.resources["aws.s3.bucket.lake"].protected);
        let state = State::new("kore-platform");
        let p = plan(&s, &state, &BTreeMap::new(), &["bucket_name".into()]).unwrap();
        assert_eq!(p.steps[0].resource_id, "aws.s3.bucket.lake");
        assert!(super::syntax::parse_system("system x { resource a.b c { k = } }").is_err());
        assert!(super::syntax::parse_system("system x { resource a.b c {} resource a.b c {} }").is_err());
    }
}
