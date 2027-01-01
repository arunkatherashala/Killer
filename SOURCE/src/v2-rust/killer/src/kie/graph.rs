//! K-Graph: deterministic dependency ordering. Same input => same order, always.
use super::ir::System;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CycleError(pub Vec<String>);
impl fmt::Display for CycleError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "dependency cycle involving: {}", self.0.join(", "))
    }
}
impl std::error::Error for CycleError {}

/// Topological order (dependencies first), ties broken by resource id.
pub fn topo_order(system: &System) -> Result<Vec<String>, CycleError> {
    let mut indeg: BTreeMap<String, usize> = BTreeMap::new();
    let mut dependents: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for r in system.resources.values() {
        let deps: Vec<&String> = r
            .depends_on
            .iter()
            .filter(|d| system.resources.contains_key(*d))
            .collect();
        indeg.insert(r.id.clone(), deps.len());
        for d in deps {
            dependents.entry(d.clone()).or_default().insert(r.id.clone());
        }
    }
    let mut ready: BTreeSet<String> = indeg.iter().filter(|(_, &d)| d == 0).map(|(k, _)| k.clone()).collect();
    let mut out = Vec::with_capacity(system.resources.len());
    while let Some(id) = ready.iter().next().cloned() {
        ready.remove(&id);
        out.push(id.clone());
        if let Some(ds) = dependents.get(&id) {
            for d in ds {
                if let Some(e) = indeg.get_mut(d) {
                    *e -= 1;
                    if *e == 0 {
                        ready.insert(d.clone());
                    }
                }
            }
        }
    }
    if out.len() != system.resources.len() {
        let remaining: Vec<String> = indeg.iter().filter(|(_, &d)| d > 0).map(|(k, _)| k.clone()).collect();
        return Err(CycleError(remaining));
    }
    Ok(out)
}

/// Transitive dependency path for explanations, e.g. a -> b -> c (sorted, deterministic).
pub fn dependency_path(system: &System, id: &str) -> Vec<String> {
    let mut seen = BTreeSet::new();
    let mut stack = vec![id.to_string()];
    let mut order = Vec::new();
    while let Some(cur) = stack.pop() {
        if !seen.insert(cur.clone()) {
            continue;
        }
        order.push(cur.clone());
        if let Some(r) = system.resources.get(&cur) {
            // push reversed so traversal is in sorted order
            for d in r.depends_on.iter().rev() {
                stack.push(d.clone());
            }
        }
    }
    order
}
