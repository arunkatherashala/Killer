//! AWS S3 provider for KIE. SigV4-signed S3 REST calls behind an
//! `HttpTransport` trait: production transport does real HTTPS, tests use a
//! mock transport (no credentials, no spend, no real AWS calls in tests).
//! Credentials are never logged or stored in state.
use super::ir::{Resource, Value};
use super::provider::{Capabilities, Observed, Provider, ProviderError};
use super::sha256::{hex, hmac_sha256, sha256_hex};
use std::collections::BTreeMap;

#[derive(Clone)]
pub struct Credentials { pub access_key: String, pub secret_key: String, pub session_token: Option<String> }
impl std::fmt::Debug for Credentials {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Credentials({}… redacted)", &self.access_key.chars().take(4).collect::<String>())
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HttpRequest { pub method: String, pub url: String, pub headers: Vec<(String,String)>, pub body: String }
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HttpResponse { pub status: u16, pub body: String }

pub trait HttpTransport { fn send(&mut self, req: &HttpRequest) -> Result<HttpResponse, ProviderError>; }

/// Test transport: records requests, returns queued responses.
#[derive(Default)]
pub struct MockTransport { pub requests: Vec<HttpRequest>, pub responses: Vec<HttpResponse> }
impl HttpTransport for MockTransport {
    fn send(&mut self, req: &HttpRequest) -> Result<HttpResponse, ProviderError> {
        self.requests.push(req.clone());
        if self.responses.is_empty() { Ok(HttpResponse{status:200, body:String::new()}) }
        else { Ok(self.responses.remove(0)) }
    }
}

/// AWS Signature Version 4 signing. `amz_date` = YYYYMMDDTHHMMSSZ.
pub fn sigv4_authorization(creds: &Credentials, region: &str, service: &str,
    method: &str, host: &str, path: &str, query: &str, body: &str, amz_date: &str) -> String {
    let date = &amz_date[..8];
    let payload_hash = sha256_hex(body.as_bytes());
    let canonical = format!("{}\n{}\n{}\nhost:{}\nx-amz-content-sha256:{}\nx-amz-date:{}\n\nhost;x-amz-content-sha256;x-amz-date\n{}",
        method, path, query, host, payload_hash, amz_date, payload_hash);
    let scope = format!("{}/{}/{}/aws4_request", date, region, service);
    let to_sign = format!("AWS4-HMAC-SHA256\n{}\n{}\n{}", amz_date, scope, sha256_hex(canonical.as_bytes()));
    let k_date = hmac_sha256(format!("AWS4{}", creds.secret_key).as_bytes(), date.as_bytes());
    let k_region = hmac_sha256(&k_date, region.as_bytes());
    let k_service = hmac_sha256(&k_region, service.as_bytes());
    let k_signing = hmac_sha256(&k_service, b"aws4_request");
    let signature = hex(&hmac_sha256(&k_signing, to_sign.as_bytes()));
    format!("AWS4-HMAC-SHA256 Credential={}/{}, SignedHeaders=host;x-amz-content-sha256;x-amz-date, Signature={}",
        creds.access_key, scope, signature)
}

pub struct S3Provider<T: HttpTransport> {
    pub transport: T, pub creds: Credentials, pub region: String,
    /// Injectable clock for deterministic tests: YYYYMMDDTHHMMSSZ.
    pub amz_date: String,
}
impl<T: HttpTransport> S3Provider<T> {
    pub fn new(transport: T, creds: Credentials, region: &str) -> Self {
        S3Provider { transport, creds, region: region.into(), amz_date: "20270101T000000Z".into() }
    }
    fn call(&mut self, method: &str, bucket: &str, query: &str, body: &str) -> Result<HttpResponse, ProviderError> {
        let host = format!("{}.s3.{}.amazonaws.com", bucket, self.region);
        let auth = sigv4_authorization(&self.creds, &self.region, "s3", method, &host, "/", query, body, &self.amz_date);
        let mut headers = vec![
            ("host".into(), host.clone()),
            ("x-amz-content-sha256".into(), sha256_hex(body.as_bytes())),
            ("x-amz-date".into(), self.amz_date.clone()),
            ("authorization".into(), auth)];
        if let Some(t) = &self.creds.session_token { headers.push(("x-amz-security-token".into(), t.clone())); }
        let url = if query.is_empty() { format!("https://{}/", host) } else { format!("https://{}/?{}", host, query) };
        let resp = self.transport.send(&HttpRequest{method: method.into(), url, headers, body: body.into()})?;
        if resp.status >= 400 && resp.status != 404 {
            return Err(ProviderError(format!("S3 {} {} -> {} {}", method, bucket, resp.status, xml_tag(&resp.body, "Code").unwrap_or_default())));
        }
        Ok(resp)
    }
    fn bucket_name(r: &Resource) -> Result<String, ProviderError> {
        match r.props.get("bucket_name") { Some(Value::Str(s)) if valid_bucket_name(s) => Ok(s.clone()),
            _ => Err(ProviderError("aws.s3.bucket needs valid bucket_name prop".into())) }
    }
    fn configure(&mut self, r: &Resource, bucket: &str) -> Result<(), ProviderError> {
        if let Some(Value::Bool(v)) = r.props.get("versioning") {
            let status = if *v { "Enabled" } else { "Suspended" };
            self.call("PUT", bucket, "versioning", &format!("<VersioningConfiguration><Status>{}</Status></VersioningConfiguration>", status))?;
        }
        if let Some(Value::Map(tags)) = r.props.get("tags") {
            let mut xml = String::from("<Tagging><TagSet>");
            for (k, v) in tags { if let Value::Str(s) = v {
                xml.push_str(&format!("<Tag><Key>{}</Key><Value>{}</Value></Tag>", xml_escape(k), xml_escape(s))); } }
            xml.push_str("</TagSet></Tagging>");
            self.call("PUT", bucket, "tagging", &xml)?;
        }
        Ok(())
    }
}
pub fn valid_bucket_name(s: &str) -> bool {
    (3..=63).contains(&s.len()) && s.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '.')
        && !s.starts_with(['-','.']) && !s.ends_with(['-','.']) && !s.contains("..")
}
fn xml_escape(s: &str) -> String { s.replace('&',"&amp;").replace('<',"&lt;").replace('>',"&gt;") }
pub fn xml_tag(xml: &str, tag: &str) -> Option<String> {
    let open = format!("<{}>", tag); let close = format!("</{}>", tag);
    let start = xml.find(&open)? + open.len();
    let end = xml[start..].find(&close)? + start;
    Some(xml[start..end].to_string())
}
impl<T: HttpTransport> Provider for S3Provider<T> {
    fn name(&self) -> &str { "aws" }
    fn capabilities(&self) -> Capabilities {
        Capabilities { resource_types: vec!["aws.s3.bucket".into()], supports_import: true,
            supports_dry_run: true, replace_on_change: vec!["bucket_name".into()],
            consistency: "strong read-after-write (S3); list eventual".into() }
    }
    fn create(&mut self, r: &Resource) -> Result<Observed, ProviderError> {
        let bucket = Self::bucket_name(r)?;
        let body = if self.region == "us-east-1" { String::new() } else {
            format!("<CreateBucketConfiguration><LocationConstraint>{}</LocationConstraint></CreateBucketConfiguration>", self.region) };
        self.call("PUT", &bucket, "", &body)?;
        self.configure(r, &bucket)?;
        Ok(Observed{provider_id: format!("s3://{}", bucket), props: r.props.clone()})
    }
    fn read(&mut self, _t: &str, provider_id: &str) -> Result<Option<Observed>, ProviderError> {
        let bucket = provider_id.strip_prefix("s3://").unwrap_or(provider_id);
        let head = self.call("HEAD", bucket, "", "")?;
        if head.status == 404 { return Ok(None); }
        let mut props = BTreeMap::new();
        props.insert("bucket_name".into(), Value::s(bucket));
        let v = self.call("GET", bucket, "versioning", "")?;
        props.insert("versioning".into(), Value::Bool(xml_tag(&v.body, "Status").as_deref() == Some("Enabled")));
        let t = self.call("GET", bucket, "tagging", "")?;
        let mut tags = BTreeMap::new();
        let mut rest = t.body.as_str();
        while let Some(k) = xml_tag(rest, "Key") {
            if let Some(pos) = rest.find("</Key>") { rest = &rest[pos+6..]; }
            if let Some(val) = xml_tag(rest, "Value") { tags.insert(k, Value::Str(val)); }
            if let Some(pos) = rest.find("</Value>") { rest = &rest[pos+8..]; } else { break; }
        }
        if !tags.is_empty() { props.insert("tags".into(), Value::Map(tags)); }
        Ok(Some(Observed{provider_id: provider_id.into(), props}))
    }
    fn update(&mut self, r: &Resource, provider_id: &str) -> Result<Observed, ProviderError> {
        let bucket = provider_id.strip_prefix("s3://").unwrap_or(provider_id).to_string();
        self.configure(r, &bucket)?;
        Ok(Observed{provider_id: provider_id.into(), props: r.props.clone()})
    }
    fn delete(&mut self, _t: &str, provider_id: &str) -> Result<(), ProviderError> {
        let bucket = provider_id.strip_prefix("s3://").unwrap_or(provider_id);
        // S3 refuses non-empty bucket delete (BucketNotEmpty) — surfaced loudly, never force-emptied.
        self.call("DELETE", bucket, "", "")?;
        Ok(())
    }
    fn import(&mut self, t: &str, provider_id: &str) -> Result<Observed, ProviderError> {
        self.read(t, provider_id)?.ok_or_else(|| ProviderError(format!("bucket not found for import: {}", provider_id)))
    }
}
