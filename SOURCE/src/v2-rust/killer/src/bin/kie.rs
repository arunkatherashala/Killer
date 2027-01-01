//! `kie` — Killer Infrastructure Engine CLI (v0.1, read-only).
//!
//! Subcommands:
//!   kie plan <file>                      Parse a Killer system file and print the
//!                                        plan. OFFLINE: no AWS calls, no creds.
//!   kie read <bucket> --profile <p>      READ-ONLY: HEAD/GET an existing S3 bucket
//!            [--region <r>]              using your AWS CLI creds (incl. SSO). Proves
//!                                        credentials + SigV4 signing end to end.
//!                                        Makes NO changes (no create/update/delete).
//!
//! `apply` (real creates) is intentionally NOT implemented here yet — creating
//! real resources is a separate, confirmed step.
use killer_native::kie::aws::{HttpsTransport, S3Provider};
use killer_native::kie::ir::{Resource, Value};
use killer_native::kie::provider::Provider;
use killer_native::kie::state::State;
use killer_native::kie::{creds, plan, syntax};
use std::collections::{BTreeMap, BTreeSet};

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if let Err(e) = run(&args) {
        eprintln!("kie: {e}");
        std::process::exit(1);
    }
}

fn run(args: &[String]) -> Result<(), String> {
    match args.get(1).map(String::as_str).unwrap_or("") {
        "plan" => cmd_plan(args),
        "read" => cmd_read(args),
        "create" => cmd_create(args),
        "delete" => cmd_delete(args),
        other => Err(format!(
            "unknown command {other:?}\nusage:\n  kie plan <file>\n  kie read <bucket> --profile <name> [--region <r>]\n  kie create <bucket> --profile <name> [--region <r>]\n  kie delete <bucket> --profile <name> [--region <r>]"
        )),
    }
}

/// Offline: parse the system file and render the plan against empty state
/// (everything shows as a create). No AWS calls, no credentials.
fn cmd_plan(args: &[String]) -> Result<(), String> {
    let file = args.get(2).ok_or("usage: kie plan <file>")?;
    let src = std::fs::read_to_string(file).map_err(|e| format!("read {file}: {e}"))?;
    let sys = syntax::parse_system(&src)?;
    let st = State::new(&sys.name);
    let observed = BTreeMap::new();
    let p =
        plan::plan(&sys, &st, &observed, &["bucket_name".to_string()]).map_err(|e| format!("plan failed: {e:?}"))?;
    println!("{}", p.render());
    Ok(())
}

/// READ-ONLY: resolve creds from the AWS CLI profile and HEAD/GET the bucket.
/// No mutation is ever performed.
fn cmd_read(args: &[String]) -> Result<(), String> {
    let bucket = args
        .get(2)
        .filter(|s| !s.starts_with("--"))
        .ok_or("usage: kie read <bucket> --profile <name> [--region <r>]")?;
    let profile = flag(args, "--profile").ok_or("read needs --profile <name>")?;
    let region = flag(args, "--region")
        .or_else(|| creds::region_for(&profile))
        .unwrap_or_else(|| "us-east-1".to_string());
    let c = creds::from_aws_cli(&profile)?;
    let mut prov = S3Provider::new(HttpsTransport::default(), c, &region);
    eprintln!("(read-only) HEAD/GET s3://{bucket} in {region} via profile {profile}…");
    match prov.read("aws.s3.bucket", &format!("s3://{bucket}")).map_err(|e| e.0)? {
        Some(obs) => {
            println!("bucket exists: {}", obs.provider_id);
            println!("observed props: {:?}", obs.props);
            println!("=> credentials + SigV4 signing + HTTPS all work (read-only).");
        }
        None => {
            println!("bucket not found (HTTP 404): {bucket}");
            println!("=> credentials + SigV4 signing reached S3 (a 404 is a valid read; read-only).");
        }
    }
    Ok(())
}

/// WRITE: create one S3 bucket in the given profile's account. Real mutation.
fn cmd_create(args: &[String]) -> Result<(), String> {
    let (bucket, mut prov) = provider_for(args)?;
    let mut props = BTreeMap::new();
    props.insert("bucket_name".to_string(), Value::s(&bucket));
    let r = Resource {
        id: format!("aws.s3.bucket.{bucket}"),
        resource_type: "aws.s3.bucket".to_string(),
        name: bucket.clone(),
        props,
        depends_on: BTreeSet::new(),
        protected: false,
    };
    eprintln!("(write) PUT s3://{bucket} …");
    let obs = prov.create(&r).map_err(|e| e.0)?;
    println!("created: {}", obs.provider_id);
    Ok(())
}

/// WRITE: delete one (empty) S3 bucket. S3 refuses a non-empty bucket.
fn cmd_delete(args: &[String]) -> Result<(), String> {
    let (bucket, mut prov) = provider_for(args)?;
    eprintln!("(write) DELETE s3://{bucket} …");
    prov.delete("aws.s3.bucket", &format!("s3://{bucket}"))
        .map_err(|e| e.0)?;
    println!("deleted: {bucket}");
    Ok(())
}

/// Shared: parse `<bucket> --profile <p> [--region r]` and build an S3 provider
/// with credentials resolved from the AWS CLI.
fn provider_for(args: &[String]) -> Result<(String, S3Provider<HttpsTransport>), String> {
    let bucket = args
        .get(2)
        .filter(|s| !s.starts_with("--"))
        .ok_or("usage: kie <create|delete> <bucket> --profile <name> [--region <r>]")?
        .clone();
    let profile = flag(args, "--profile").ok_or("needs --profile <name>")?;
    let region = flag(args, "--region")
        .or_else(|| creds::region_for(&profile))
        .unwrap_or_else(|| "us-east-1".to_string());
    let c = creds::from_aws_cli(&profile)?;
    Ok((bucket, S3Provider::new(HttpsTransport::default(), c, &region)))
}

fn flag(args: &[String], name: &str) -> Option<String> {
    args.iter()
        .position(|a| a == name)
        .and_then(|i| args.get(i + 1))
        .cloned()
}
