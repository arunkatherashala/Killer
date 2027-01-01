//! Load AWS credentials from the user's own AWS CLI configuration, including
//! SSO. We do NOT implement the SSO device flow or token cache here: we ask the
//! installed AWS CLI to resolve the profile (SSO cache, STS, assume-role or
//! static keys) and print temporary credentials, then hand them to KIE's
//! `Credentials`. Credentials are never logged or written anywhere; the
//! `Credentials` Debug impl already redacts them.
//!
//! Requires the `aws` CLI on PATH and a valid session for the profile
//! (e.g. after `aws sso login --profile <name>`).
use super::aws::Credentials;
use std::process::Command;

/// Resolve credentials for an AWS CLI profile via
/// `aws configure export-credentials --profile <p> --format env`.
/// The `env` format prints `export AWS_ACCESS_KEY_ID=...` lines (the optional
/// leading `export ` is tolerated so `env-no-export` works too).
pub fn from_aws_cli(profile: &str) -> Result<Credentials, String> {
    let out = Command::new("aws")
        .args([
            "configure",
            "export-credentials",
            "--profile",
            profile,
            "--format",
            "env",
        ])
        .output()
        .map_err(|e| format!("could not run the aws cli (is it installed and on PATH?): {e}"))?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr);
        return Err(format!(
            "aws export-credentials failed for profile '{profile}' (try `aws sso login --profile {profile}`): {}",
            err.trim()
        ));
    }
    let text = String::from_utf8_lossy(&out.stdout);
    let mut access = None;
    let mut secret = None;
    let mut token = None;
    for line in text.lines() {
        let line = line.trim().trim_start_matches("export ").trim();
        if let Some(v) = line.strip_prefix("AWS_ACCESS_KEY_ID=") {
            access = Some(unquote(v));
        } else if let Some(v) = line.strip_prefix("AWS_SECRET_ACCESS_KEY=") {
            secret = Some(unquote(v));
        } else if let Some(v) = line.strip_prefix("AWS_SESSION_TOKEN=") {
            token = Some(unquote(v));
        }
    }
    Ok(Credentials {
        access_key: access.ok_or("aws cli returned no AWS_ACCESS_KEY_ID")?,
        secret_key: secret.ok_or("aws cli returned no AWS_SECRET_ACCESS_KEY")?,
        session_token: token,
    })
}

/// Region configured for a profile (`aws configure get region --profile <p>`),
/// if any. Falls back to the caller's default when absent.
pub fn region_for(profile: &str) -> Option<String> {
    let out = Command::new("aws")
        .args(["configure", "get", "region", "--profile", profile])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let r = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if r.is_empty() {
        None
    } else {
        Some(r)
    }
}

fn unquote(s: &str) -> String {
    s.trim().trim_matches('"').to_string()
}
