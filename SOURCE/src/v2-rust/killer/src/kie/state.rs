//! K-State: versioned infrastructure state with journal and migration.
//! Secrets must never be stored here in plain text (policy, enforced by review).
use super::ir::Value;
use std::collections::BTreeMap;
use std::fmt;

pub const STATE_VERSION: u32 = 2;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StateResource {
    pub resource_type: String,
    pub provider_id: String,
    pub props: BTreeMap<String, Value>,
    pub protected: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct JournalEntry {
    pub seq: u64,
    pub action: String,
    pub resource_id: String,
    pub detail: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct State {
    pub version: u32,
    pub system: String,
    pub resources: BTreeMap<String, StateResource>,
    pub journal: Vec<JournalEntry>,
}
impl State {
    pub fn new(system: &str) -> Self {
        State {
            version: STATE_VERSION,
            system: system.to_string(),
            resources: BTreeMap::new(),
            journal: Vec::new(),
        }
    }
    pub fn record(&mut self, action: &str, resource_id: &str, detail: &str) {
        let seq = self.journal.len() as u64 + 1;
        self.journal.push(JournalEntry {
            seq,
            action: action.into(),
            resource_id: resource_id.into(),
            detail: detail.into(),
        });
    }
    /// Deterministic text encoding (sorted keys everywhere).
    pub fn encode(&self) -> String {
        let mut s = format!("kie-state v{}\nsystem {}\n", self.version, esc(&self.system));
        for (id, r) in &self.resources {
            s.push_str(&format!(
                "resource {} {} {} protected={}\n",
                esc(id),
                esc(&r.resource_type),
                esc(&r.provider_id),
                r.protected
            ));
            for (k, v) in &r.props {
                s.push_str(&format!("prop {} {} {}\n", esc(id), esc(k), esc(&v.render())));
            }
        }
        for j in &self.journal {
            s.push_str(&format!(
                "journal {} {} {} {}\n",
                j.seq,
                esc(&j.action),
                esc(&j.resource_id),
                esc(&j.detail)
            ));
        }
        s
    }
    pub fn decode(text: &str) -> Result<State, StateError> {
        let mut lines = text.lines();
        let header = lines.next().ok_or(StateError::Empty)?;
        let version: u32 = header
            .strip_prefix("kie-state v")
            .and_then(|v| v.trim().parse().ok())
            .ok_or(StateError::BadHeader(header.to_string()))?;
        if version > STATE_VERSION {
            return Err(StateError::FutureVersion(version));
        }
        let mut state = State::new("");
        state.version = version;
        // v1 props were stored without provider_id/protected on the resource line.
        for line in lines {
            let parts: Vec<String> = split_esc(line);
            match parts.first().map(|s| s.as_str()) {
                Some("system") if parts.len() == 2 => state.system = parts[1].clone(),
                Some("resource") if version >= 2 && parts.len() == 5 => {
                    state.resources.insert(
                        parts[1].clone(),
                        StateResource {
                            resource_type: parts[2].clone(),
                            provider_id: parts[3].clone(),
                            props: BTreeMap::new(),
                            protected: parts[4] == "protected=true",
                        },
                    );
                }
                Some("resource") if version == 1 && parts.len() == 3 => {
                    state.resources.insert(
                        parts[1].clone(),
                        StateResource {
                            resource_type: parts[2].clone(),
                            provider_id: String::new(),
                            props: BTreeMap::new(),
                            protected: false,
                        },
                    );
                }
                Some("prop") if parts.len() == 4 => {
                    if let Some(r) = state.resources.get_mut(&parts[1]) {
                        r.props.insert(parts[2].clone(), parse_value(&parts[3]));
                    }
                }
                Some("journal") if parts.len() == 5 => {
                    state.journal.push(JournalEntry {
                        seq: parts[1].parse().unwrap_or(0),
                        action: parts[2].clone(),
                        resource_id: parts[3].clone(),
                        detail: parts[4].clone(),
                    });
                }
                _ => return Err(StateError::BadLine(line.to_string())),
            }
        }
        Ok(state.migrate())
    }
    /// Migrate older state to current version. v1 -> v2: provider_id defaults to
    /// resource id (to be reconciled on next refresh), protected defaults false.
    pub fn migrate(mut self) -> State {
        if self.version < 2 {
            for (id, r) in self.resources.iter_mut() {
                if r.provider_id.is_empty() {
                    r.provider_id = id.clone();
                }
            }
            self.record("migrate", "", &format!("v{} -> v{}", self.version, STATE_VERSION));
            self.version = STATE_VERSION;
        }
        self
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StateError {
    Empty,
    BadHeader(String),
    BadLine(String),
    FutureVersion(u32),
}
impl fmt::Display for StateError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            StateError::Empty => write!(f, "empty state"),
            StateError::BadHeader(h) => write!(f, "bad state header: {}", h),
            StateError::BadLine(l) => write!(f, "bad state line: {}", l),
            StateError::FutureVersion(v) => write!(f, "state version {} newer than supported {}", v, STATE_VERSION),
        }
    }
}
impl std::error::Error for StateError {}

fn esc(s: &str) -> String {
    s.replace('\\', "\\\\").replace(' ', "\\s").replace('\n', "\\n")
}
fn split_esc(line: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut chars = line.chars();
    while let Some(c) = chars.next() {
        match c {
            ' ' => {
                out.push(std::mem::take(&mut cur));
            }
            '\\' => match chars.next() {
                Some('s') => cur.push(' '),
                Some('n') => cur.push('\n'),
                Some(other) => cur.push(other),
                None => cur.push('\\'),
            },
            _ => cur.push(c),
        }
    }
    out.push(cur);
    out
}
fn parse_value(s: &str) -> Value {
    if s == "true" {
        return Value::Bool(true);
    }
    if s == "false" {
        return Value::Bool(false);
    }
    if let Ok(i) = s.parse::<i64>() {
        return Value::Int(i);
    }
    if s.starts_with('"') && s.ends_with('"') && s.len() >= 2 {
        // render() used {:?}; unescape the common cases
        let inner = &s[1..s.len() - 1];
        return Value::Str(inner.replace("\\\"", "\"").replace("\\\\", "\\"));
    }
    Value::Str(s.to_string())
}

/// Single-writer lock token. Real deployments back this with a remote lock;
/// the semantics (one holder, explicit release) are fixed here in v0.1.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StateLock {
    pub holder: String,
}
impl StateLock {
    pub fn acquire(current: &Option<StateLock>, holder: &str) -> Result<StateLock, String> {
        match current {
            Some(l) if l.holder != holder => Err(format!("state locked by {}", l.holder)),
            _ => Ok(StateLock {
                holder: holder.to_string(),
            }),
        }
    }
}
