//! AWS S3 provider for KIE (v0.3). SigV4-signed S3 REST calls behind an
//! `HttpTransport` trait: `HttpsTransport` does real HTTPS through Killer's
//! in-process rustls client (`crate::http_native`, default `tls-rustls`
//! feature; a build without it fails loudly, never silently downgrades),
//! tests use a mock transport (no credentials, no spend, no real AWS calls
//! in tests). Session tokens are sent as a signed `x-amz-security-token`
//! header; the signing date comes from the real UTC clock unless a test
//! injects a fixed one. Credentials are never logged or stored in state.
use super::ir::{Resource, Value};
use super::provider::{Capabilities, Observed, Provider, ProviderError};
use super::sha256::{hex, hmac_sha256, sha256_hex};
use std::collections::BTreeMap;

#[derive(Clone)]
pub struct Credentials {
    pub access_key: String,
    pub secret_key: String,
    pub session_token: Option<String>,
}
impl std::fmt::Debug for Credentials {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "Credentials({}… redacted)",
            &self.access_key.chars().take(4).collect::<String>()
        )
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HttpRequest {
    pub method: String,
    pub url: String,
    pub headers: Vec<(String, String)>,
    pub body: String,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HttpResponse {
    pub status: u16,
    pub body: String,
}

pub trait HttpTransport {
    fn send(&mut self, req: &HttpRequest) -> Result<HttpResponse, ProviderError>;
}

/// Test transport: records requests, returns queued responses.
#[derive(Default)]
pub struct MockTransport {
    pub requests: Vec<HttpRequest>,
    pub responses: Vec<HttpResponse>,
}
impl HttpTransport for MockTransport {
    fn send(&mut self, req: &HttpRequest) -> Result<HttpResponse, ProviderError> {
        self.requests.push(req.clone());
        if self.responses.is_empty() {
            Ok(HttpResponse {
                status: 200,
                body: String::new(),
            })
        } else {
            Ok(self.responses.remove(0))
        }
    }
}

/// Production transport: real HTTPS via Killer's native rustls client
/// (verified certificates, SSRF guard, proxies). No redirect following:
/// S3 answers directly, and a redirect would need re-signing anyway.
#[derive(Clone, Debug)]
pub struct HttpsTransport {
    pub timeout_s: f64,
}
impl Default for HttpsTransport {
    fn default() -> Self {
        HttpsTransport { timeout_s: 30.0 }
    }
}
impl HttpTransport for HttpsTransport {
    fn send(&mut self, req: &HttpRequest) -> Result<HttpResponse, ProviderError> {
        if !req.url.starts_with("https://") {
            return Err(ProviderError(format!(
                "HttpsTransport refuses non-https url: {}",
                req.url
            )));
        }
        #[cfg(feature = "tls-rustls")]
        {
            let mut spec = crate::http_req::ReqSpec::new(&req.method, &req.url);
            spec.headers = req.headers.clone();
            spec.body = if req.body.is_empty() {
                None
            } else {
                Some(req.body.clone())
            };
            spec.timeout_s = self.timeout_s;
            spec.head = req.method.eq_ignore_ascii_case("HEAD");
            spec.allow_http = false;
            let (status, _headers, bytes) = crate::http_native::fetch_once(&spec, 8 << 20)
                .map_err(|e| ProviderError(format!("https transport: {}", e)))?;
            Ok(HttpResponse {
                status,
                body: String::from_utf8_lossy(&bytes).into_owned(),
            })
        }
        #[cfg(not(feature = "tls-rustls"))]
        {
            let _ = req;
            Err(ProviderError(
                "HttpsTransport needs the default tls-rustls feature; this build has no TLS client".into(),
            ))
        }
    }
}

/// Current UTC time as an SigV4 `amz_date` (YYYYMMDDTHHMMSSZ), from the
/// real system clock. Civil-date conversion is Howard Hinnant's algorithm.
pub fn amz_date_now() -> String {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    amz_date_from_unix(secs)
}
pub fn amz_date_from_unix(secs: i64) -> String {
    let days = secs.div_euclid(86_400);
    let tod = secs.rem_euclid(86_400);
    let (h, mi, sec) = (tod / 3600, (tod % 3600) / 60, tod % 60);
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    format!("{:04}{:02}{:02}T{:02}{:02}{:02}Z", y, m, d, h, mi, sec)
}

/// AWS Signature Version 4 signing. `amz_date` = YYYYMMDDTHHMMSSZ.
pub fn sigv4_authorization(
    creds: &Credentials,
    region: &str,
    service: &str,
    method: &str,
    host: &str,
    path: &str,
    query: &str,
    body: &str,
    amz_date: &str,
) -> String {
    let payload_hash = sha256_hex(body.as_bytes());
    let mut headers: Vec<(String, String)> = vec![
        ("host".into(), host.into()),
        ("x-amz-content-sha256".into(), payload_hash.clone()),
        ("x-amz-date".into(), amz_date.into()),
    ];
    if let Some(t) = &creds.session_token {
        headers.push(("x-amz-security-token".into(), t.clone()));
    }
    sigv4_sign(
        creds,
        region,
        service,
        method,
        path,
        query,
        &headers,
        &payload_hash,
        amz_date,
    )
}

/// General SigV4 signer over an explicit header set (names lower-cased and
/// sorted, values trimmed). Proven against AWS's documented IAM example
/// signature in tests.
pub fn sigv4_sign(
    creds: &Credentials,
    region: &str,
    service: &str,
    method: &str,
    path: &str,
    query: &str,
    headers: &[(String, String)],
    payload_hash: &str,
    amz_date: &str,
) -> String {
    let date = &amz_date[..8];
    let mut hs: Vec<(String, String)> = headers
        .iter()
        .map(|(k, v)| (k.to_ascii_lowercase(), v.trim().to_string()))
        .collect();
    hs.sort();
    hs.dedup_by(|a, b| a.0 == b.0);
    let canonical_headers: String = hs.iter().map(|(k, v)| format!("{}:{}\n", k, v)).collect();
    let signed_headers: Vec<&str> = hs.iter().map(|(k, _)| k.as_str()).collect();
    let signed_headers = signed_headers.join(";");
    let canonical = format!(
        "{}\n{}\n{}\n{}\n{}\n{}",
        method, path, query, canonical_headers, signed_headers, payload_hash
    );
    let scope = format!("{}/{}/{}/aws4_request", date, region, service);
    let to_sign = format!(
        "AWS4-HMAC-SHA256\n{}\n{}\n{}",
        amz_date,
        scope,
        sha256_hex(canonical.as_bytes())
    );
    let k_date = hmac_sha256(format!("AWS4{}", creds.secret_key).as_bytes(), date.as_bytes());
    let k_region = hmac_sha256(&k_date, region.as_bytes());
    let k_service = hmac_sha256(&k_region, service.as_bytes());
    let k_signing = hmac_sha256(&k_service, b"aws4_request");
    let signature = hex(&hmac_sha256(&k_signing, to_sign.as_bytes()));
    format!(
        "AWS4-HMAC-SHA256 Credential={}/{}, SignedHeaders={}, Signature={}",
        creds.access_key, scope, signed_headers, signature
    )
}

pub struct S3Provider<T: HttpTransport> {
    pub transport: T,
    pub creds: Credentials,
    pub region: String,
    /// Signing date: real UTC clock by default; tests inject a fixed value.
    pub amz_date: String,
}
impl<T: HttpTransport> S3Provider<T> {
    pub fn new(transport: T, creds: Credentials, region: &str) -> Self {
        S3Provider {
            transport,
            creds,
            region: region.into(),
            amz_date: amz_date_now(),
        }
    }
    fn call(&mut self, method: &str, bucket: &str, query: &str, body: &str) -> Result<HttpResponse, ProviderError> {
        let host = format!("{}.s3.{}.amazonaws.com", bucket, self.region);
        let auth = sigv4_authorization(
            &self.creds,
            &self.region,
            "s3",
            method,
            &host,
            "/",
            query,
            body,
            &self.amz_date,
        );
        let mut headers = vec![
            ("host".into(), host.clone()),
            ("x-amz-content-sha256".into(), sha256_hex(body.as_bytes())),
            ("x-amz-date".into(), self.amz_date.clone()),
            ("authorization".into(), auth),
        ];
        if let Some(t) = &self.creds.session_token {
            headers.push(("x-amz-security-token".into(), t.clone()));
        }
        let url = if query.is_empty() {
            format!("https://{}/", host)
        } else {
            format!("https://{}/?{}", host, query)
        };
        let resp = self.transport.send(&HttpRequest {
            method: method.into(),
            url,
            headers,
            body: body.into(),
        })?;
        if resp.status >= 400 && resp.status != 404 {
            return Err(ProviderError(format!(
                "S3 {} {} -> {} {}",
                method,
                bucket,
                resp.status,
                xml_tag(&resp.body, "Code").unwrap_or_default()
            )));
        }
        Ok(resp)
    }
    fn bucket_name(r: &Resource) -> Result<String, ProviderError> {
        match r.props.get("bucket_name") {
            Some(Value::Str(s)) if valid_bucket_name(s) => Ok(s.clone()),
            _ => Err(ProviderError("aws.s3.bucket needs valid bucket_name prop".into())),
        }
    }
    fn configure(&mut self, r: &Resource, bucket: &str) -> Result<(), ProviderError> {
        if let Some(Value::Bool(v)) = r.props.get("versioning") {
            let status = if *v { "Enabled" } else { "Suspended" };
            self.call(
                "PUT",
                bucket,
                "versioning",
                &format!(
                    "<VersioningConfiguration><Status>{}</Status></VersioningConfiguration>",
                    status
                ),
            )?;
        }
        if let Some(Value::Map(tags)) = r.props.get("tags") {
            let mut xml = String::from("<Tagging><TagSet>");
            for (k, v) in tags {
                if let Value::Str(s) = v {
                    xml.push_str(&format!(
                        "<Tag><Key>{}</Key><Value>{}</Value></Tag>",
                        xml_escape(k),
                        xml_escape(s)
                    ));
                }
            }
            xml.push_str("</TagSet></Tagging>");
            self.call("PUT", bucket, "tagging", &xml)?;
        }
        Ok(())
    }
}
pub fn valid_bucket_name(s: &str) -> bool {
    (3..=63).contains(&s.len())
        && s.chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '.')
        && !s.starts_with(['-', '.'])
        && !s.ends_with(['-', '.'])
        && !s.contains("..")
}
fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}
pub fn xml_tag(xml: &str, tag: &str) -> Option<String> {
    let open = format!("<{}>", tag);
    let close = format!("</{}>", tag);
    let start = xml.find(&open)? + open.len();
    let end = xml[start..].find(&close)? + start;
    Some(xml[start..end].to_string())
}
impl<T: HttpTransport> Provider for S3Provider<T> {
    fn name(&self) -> &str {
        "aws"
    }
    fn capabilities(&self) -> Capabilities {
        Capabilities {
            resource_types: vec!["aws.s3.bucket".into()],
            supports_import: true,
            supports_dry_run: true,
            replace_on_change: vec!["bucket_name".into()],
            consistency: "strong read-after-write (S3); list eventual".into(),
        }
    }
    fn create(&mut self, r: &Resource) -> Result<Observed, ProviderError> {
        let bucket = Self::bucket_name(r)?;
        let body = if self.region == "us-east-1" {
            String::new()
        } else {
            format!(
                "<CreateBucketConfiguration><LocationConstraint>{}</LocationConstraint></CreateBucketConfiguration>",
                self.region
            )
        };
        self.call("PUT", &bucket, "", &body)?;
        self.configure(r, &bucket)?;
        Ok(Observed {
            provider_id: format!("s3://{}", bucket),
            props: r.props.clone(),
        })
    }
    fn read(&mut self, _t: &str, provider_id: &str) -> Result<Option<Observed>, ProviderError> {
        let bucket = provider_id.strip_prefix("s3://").unwrap_or(provider_id);
        let head = self.call("HEAD", bucket, "", "")?;
        if head.status == 404 {
            return Ok(None);
        }
        let mut props = BTreeMap::new();
        props.insert("bucket_name".into(), Value::s(bucket));
        let v = self.call("GET", bucket, "versioning", "")?;
        props.insert(
            "versioning".into(),
            Value::Bool(xml_tag(&v.body, "Status").as_deref() == Some("Enabled")),
        );
        let t = self.call("GET", bucket, "tagging", "")?;
        let mut tags = BTreeMap::new();
        let mut rest = t.body.as_str();
        while let Some(k) = xml_tag(rest, "Key") {
            if let Some(pos) = rest.find("</Key>") {
                rest = &rest[pos + 6..];
            }
            if let Some(val) = xml_tag(rest, "Value") {
                tags.insert(k, Value::Str(val));
            }
            if let Some(pos) = rest.find("</Value>") {
                rest = &rest[pos + 8..];
            } else {
                break;
            }
        }
        if !tags.is_empty() {
            props.insert("tags".into(), Value::Map(tags));
        }
        Ok(Some(Observed {
            provider_id: provider_id.into(),
            props,
        }))
    }
    fn update(&mut self, r: &Resource, provider_id: &str) -> Result<Observed, ProviderError> {
        let bucket = provider_id.strip_prefix("s3://").unwrap_or(provider_id).to_string();
        self.configure(r, &bucket)?;
        Ok(Observed {
            provider_id: provider_id.into(),
            props: r.props.clone(),
        })
    }
    fn delete(&mut self, _t: &str, provider_id: &str) -> Result<(), ProviderError> {
        let bucket = provider_id.strip_prefix("s3://").unwrap_or(provider_id);
        // S3 refuses non-empty bucket delete (BucketNotEmpty) — surfaced loudly, never force-emptied.
        self.call("DELETE", bucket, "", "")?;
        Ok(())
    }
    fn import(&mut self, t: &str, provider_id: &str) -> Result<Observed, ProviderError> {
        self.read(t, provider_id)?
            .ok_or_else(|| ProviderError(format!("bucket not found for import: {}", provider_id)))
    }
}
