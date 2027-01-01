//! K-Provider: extensible provider interface with declared capabilities.
//! Cloud SDKs/APIs are legitimate integrations behind this trait; the engine is ours.
use super::ir::{Resource, Value};
use std::collections::BTreeMap;
use std::fmt;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Capabilities {
    pub resource_types: Vec<String>,
    pub supports_import: bool,
    pub supports_dry_run: bool,
    /// Props whose change forces replacement instead of in-place update.
    pub replace_on_change: Vec<String>,
    /// Consistency note, e.g. "eventual" for S3-style stores.
    pub consistency: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Observed {
    pub provider_id: String,
    pub props: BTreeMap<String, Value>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProviderError(pub String);
impl fmt::Display for ProviderError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "provider error: {}", self.0)
    }
}
impl std::error::Error for ProviderError {}

pub trait Provider {
    fn name(&self) -> &str;
    fn capabilities(&self) -> Capabilities;
    fn create(&mut self, r: &Resource) -> Result<Observed, ProviderError>;
    fn read(&mut self, resource_type: &str, provider_id: &str) -> Result<Option<Observed>, ProviderError>;
    fn update(&mut self, r: &Resource, provider_id: &str) -> Result<Observed, ProviderError>;
    fn delete(&mut self, resource_type: &str, provider_id: &str) -> Result<(), ProviderError>;
    fn import(&mut self, resource_type: &str, provider_id: &str) -> Result<Observed, ProviderError> {
        let _ = (resource_type, provider_id);
        Err(ProviderError("import not supported".into()))
    }
}

/// In-memory mock provider: the v0.1 proof surface before any real cloud.
#[derive(Clone, Debug, Default)]
pub struct MockProvider {
    pub store: BTreeMap<String, Observed>, // provider_id -> observed
    pub fail_next: usize,                  // inject failures for recovery tests
    pub calls: Vec<String>,
}
impl MockProvider {
    pub fn new() -> Self {
        Self::default()
    }
    /// Simulate out-of-band change (drift) directly in the "cloud".
    pub fn inject_drift(&mut self, provider_id: &str, key: &str, value: Value) {
        if let Some(o) = self.store.get_mut(provider_id) {
            o.props.insert(key.to_string(), value);
        }
    }
    fn gate(&mut self, op: &str, id: &str) -> Result<(), ProviderError> {
        self.calls.push(format!("{} {}", op, id));
        if self.fail_next > 0 {
            self.fail_next -= 1;
            return Err(ProviderError(format!("injected failure on {} {}", op, id)));
        }
        Ok(())
    }
}
impl Provider for MockProvider {
    fn name(&self) -> &str {
        "mock"
    }
    fn capabilities(&self) -> Capabilities {
        Capabilities {
            resource_types: vec!["mock.bucket".into(), "mock.queue".into(), "aws.s3.bucket".into()],
            supports_import: true,
            supports_dry_run: true,
            replace_on_change: vec!["bucket_name".into()],
            consistency: "strong (mock)".into(),
        }
    }
    fn create(&mut self, r: &Resource) -> Result<Observed, ProviderError> {
        self.gate("create", &r.id)?;
        let pid = format!("mock://{}", r.id);
        if self.store.contains_key(&pid) {
            return Err(ProviderError(format!("already exists: {}", pid)));
        }
        let obs = Observed {
            provider_id: pid.clone(),
            props: r.props.clone(),
        };
        self.store.insert(pid, obs.clone());
        Ok(obs)
    }
    fn read(&mut self, _t: &str, provider_id: &str) -> Result<Option<Observed>, ProviderError> {
        Ok(self.store.get(provider_id).cloned())
    }
    fn update(&mut self, r: &Resource, provider_id: &str) -> Result<Observed, ProviderError> {
        self.gate("update", &r.id)?;
        let obs = Observed {
            provider_id: provider_id.to_string(),
            props: r.props.clone(),
        };
        self.store.insert(provider_id.to_string(), obs.clone());
        Ok(obs)
    }
    fn delete(&mut self, _t: &str, provider_id: &str) -> Result<(), ProviderError> {
        self.gate("delete", provider_id)?;
        self.store.remove(provider_id);
        Ok(())
    }
    fn import(&mut self, _t: &str, provider_id: &str) -> Result<Observed, ProviderError> {
        self.store
            .get(provider_id)
            .cloned()
            .ok_or_else(|| ProviderError(format!("not found for import: {}", provider_id)))
    }
}
