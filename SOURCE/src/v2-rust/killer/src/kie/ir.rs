//! K-IR: typed infrastructure intermediate representation.
//! Separate from Killer compiler IR; infrastructure declarations lower into this.
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Value {
    Str(String),
    Int(i64),
    Bool(bool),
    List(Vec<Value>),
    Map(BTreeMap<String, Value>),
}
impl Value {
    pub fn s(v: &str) -> Self {
        Value::Str(v.to_string())
    }
    /// Deterministic rendering (BTreeMap keys are sorted).
    pub fn render(&self) -> String {
        match self {
            Value::Str(s) => format!("{:?}", s),
            Value::Int(i) => i.to_string(),
            Value::Bool(b) => b.to_string(),
            Value::List(l) => format!("[{}]", l.iter().map(|v| v.render()).collect::<Vec<_>>().join(",")),
            Value::Map(m) => format!(
                "{{{}}}",
                m.iter()
                    .map(|(k, v)| format!("{}={}", k, v.render()))
                    .collect::<Vec<_>>()
                    .join(",")
            ),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Resource {
    /// Stable identity: "<type>.<name>", e.g. "aws.s3.bucket.lake".
    pub id: String,
    pub resource_type: String,
    pub name: String,
    pub props: BTreeMap<String, Value>,
    pub depends_on: BTreeSet<String>,
    /// Delete-protected: planner/policy must refuse deletion without explicit approval.
    pub protected: bool,
}
impl Resource {
    pub fn new(resource_type: &str, name: &str) -> Self {
        Resource {
            id: format!("{}.{}", resource_type, name),
            resource_type: resource_type.to_string(),
            name: name.to_string(),
            props: BTreeMap::new(),
            depends_on: BTreeSet::new(),
            protected: false,
        }
    }
    pub fn prop(mut self, k: &str, v: Value) -> Self {
        self.props.insert(k.to_string(), v);
        self
    }
    pub fn depends(mut self, id: &str) -> Self {
        self.depends_on.insert(id.to_string());
        self
    }
    pub fn protected(mut self) -> Self {
        self.protected = true;
        self
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct System {
    pub name: String,
    pub resources: BTreeMap<String, Resource>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum IrError {
    DuplicateResource(String),
    UnknownDependency { resource: String, dependency: String },
    InvalidId(String),
}
impl fmt::Display for IrError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            IrError::DuplicateResource(id) => write!(f, "duplicate resource id: {}", id),
            IrError::UnknownDependency { resource, dependency } => {
                write!(f, "resource {} depends on unknown {}", resource, dependency)
            }
            IrError::InvalidId(id) => write!(f, "invalid resource id: {}", id),
        }
    }
}
impl std::error::Error for IrError {}

impl System {
    pub fn new(name: &str) -> Self {
        System {
            name: name.to_string(),
            resources: BTreeMap::new(),
        }
    }
    pub fn add(&mut self, r: Resource) -> Result<(), IrError> {
        if r.resource_type.is_empty() || r.name.is_empty() || r.id != format!("{}.{}", r.resource_type, r.name) {
            return Err(IrError::InvalidId(r.id.clone()));
        }
        if self.resources.contains_key(&r.id) {
            return Err(IrError::DuplicateResource(r.id.clone()));
        }
        self.resources.insert(r.id.clone(), r);
        Ok(())
    }
    pub fn validate(&self) -> Result<(), IrError> {
        for r in self.resources.values() {
            for d in &r.depends_on {
                if !self.resources.contains_key(d) {
                    return Err(IrError::UnknownDependency {
                        resource: r.id.clone(),
                        dependency: d.clone(),
                    });
                }
            }
        }
        Ok(())
    }
}
