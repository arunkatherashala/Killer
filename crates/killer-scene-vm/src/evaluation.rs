//! EXPERIMENT (feature `evaluation`, off by default): evaluation graph with caching.
//!
//! A change to an input (a character's arm length) must recompute only what depends on it. Values are
//! memoised; a recomputed value that comes out equal to the old one stops the propagation (early cutoff).
//! The graph does not replace the scene or the undo stack: it is a separate structure that a host may
//! feed from scene properties. See `docs/EVALUATION_GRAPH.md`.
//!
//! Killer syntax (experimental):
//!
//! ```text
//! input arm.length { 0.6 }
//! computed rig.reach {
//!     depends_on arm.length, arm.scale
//!     emit(arm_length * arm_scale)       # dots in names become underscores inside the body
//! }
//! ```

use crate::commands::{err, scan};
use crate::{run_hosted, Host, Result, ScriptError, Value};
use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::rc::Rc;

type Compute = Box<dyn Fn(&[Value]) -> Result<Value>>;

struct Node {
    name: String,
    deps: Vec<usize>,
    compute: Option<Compute>,
    value: Option<Value>,
    /// Revision at which the value last changed / was last checked.
    changed_at: u64,
    verified_at: u64,
    evals: u64,
}

/// Declarations first, then [`Graph::finalize`] (checks names and cycles), then `set` and `get`.
#[derive(Default)]
pub struct Graph {
    nodes: Vec<Node>,
    index: HashMap<String, usize>,
    pending: Vec<(usize, Vec<String>)>,
    revision: u64,
    /// Deterministic order: dependencies first, ties by name.
    order: Vec<usize>,
    dependents: Vec<Vec<usize>>,
    finalized: bool,
}

impl Graph {
    pub fn new() -> Self {
        Self::default()
    }

    fn declare(&mut self, name: &str, deps: &[&str], compute: Option<Compute>, value: Option<Value>) -> Result<()> {
        if self.finalized {
            return Err(ScriptError("graph is finalized".into()));
        }
        if self.index.contains_key(name) {
            return Err(ScriptError(format!("'{name}' is declared twice")));
        }
        let id = self.nodes.len();
        self.index.insert(name.to_string(), id);
        self.nodes.push(Node {
            name: name.into(),
            deps: vec![],
            compute,
            value,
            changed_at: 0,
            verified_at: 0,
            evals: 0,
        });
        self.pending.push((id, deps.iter().map(|d| d.to_string()).collect()));
        Ok(())
    }

    pub fn input(&mut self, name: &str, value: Value) -> Result<()> {
        self.declare(name, &[], None, Some(value))
    }

    pub fn computed(
        &mut self,
        name: &str,
        deps: &[&str],
        f: impl Fn(&[Value]) -> Result<Value> + 'static,
    ) -> Result<()> {
        self.declare(name, deps, Some(Box::new(f)), None)
    }

    /// Resolves dependencies, rejects unknown names and cycles (naming the path), fixes the evaluation order.
    pub fn finalize(&mut self) -> Result<()> {
        for (id, deps) in std::mem::take(&mut self.pending) {
            let mut ids = Vec::new();
            for d in deps {
                ids.push(
                    *self
                        .index
                        .get(&d)
                        .ok_or_else(|| ScriptError(format!("'{}' depends on unknown '{d}'", self.nodes[id].name)))?,
                );
            }
            self.nodes[id].deps = ids;
        }
        // Depth-first search in name order: finds a cycle with its path, and gives the order.
        let mut by_name: Vec<usize> = (0..self.nodes.len()).collect();
        by_name.sort_by(|a, b| self.nodes[*a].name.cmp(&self.nodes[*b].name));
        let mut state = vec![0u8; self.nodes.len()]; // 0 new, 1 on the path, 2 done
        let mut order = Vec::new();
        let mut path: Vec<usize> = Vec::new();
        fn visit(g: &Graph, n: usize, state: &mut [u8], order: &mut Vec<usize>, path: &mut Vec<usize>) -> Result<()> {
            match state[n] {
                2 => return Ok(()),
                1 => {
                    let start = path.iter().position(|p| *p == n).unwrap_or(0);
                    let mut names: Vec<&str> = path[start..].iter().map(|i| g.nodes[*i].name.as_str()).collect();
                    names.push(&g.nodes[n].name);
                    return Err(ScriptError(format!("dependency cycle: {}", names.join(" -> "))));
                }
                _ => {}
            }
            state[n] = 1;
            path.push(n);
            let mut deps = g.nodes[n].deps.clone();
            deps.sort_by(|a, b| g.nodes[*a].name.cmp(&g.nodes[*b].name));
            for d in deps {
                visit(g, d, state, order, path)?;
            }
            path.pop();
            state[n] = 2;
            order.push(n);
            Ok(())
        }
        for n in by_name {
            visit(self, n, &mut state, &mut order, &mut path)?;
        }
        self.dependents = vec![vec![]; self.nodes.len()];
        for (i, n) in self.nodes.iter().enumerate() {
            for d in &n.deps {
                self.dependents[*d].push(i);
            }
        }
        self.order = order;
        self.finalized = true;
        self.revision = 1;
        for n in &mut self.nodes {
            if n.compute.is_none() {
                n.changed_at = 1;
                n.verified_at = 1;
            }
        }
        Ok(())
    }

    fn id(&self, name: &str) -> Result<usize> {
        self.index.get(name).copied().ok_or_else(|| ScriptError(format!("no value named '{name}'")))
    }

    /// Sets an input. Equal values change nothing.
    pub fn set(&mut self, name: &str, value: Value) -> Result<()> {
        let id = self.id(name)?;
        if self.nodes[id].compute.is_some() {
            return Err(ScriptError(format!("'{name}' is computed, not an input")));
        }
        if self.nodes[id].value.as_ref() != Some(&value) {
            self.revision += 1;
            self.nodes[id].value = Some(value);
            self.nodes[id].changed_at = self.revision;
        }
        Ok(())
    }

    /// Everything that depends (directly or not) on `name`, in evaluation order: what a change makes stale.
    pub fn dirty_set(&self, name: &str) -> Result<Vec<String>> {
        let id = self.id(name)?;
        let mut seen = BTreeSet::new();
        let mut stack = vec![id];
        while let Some(n) = stack.pop() {
            for d in &self.dependents[n] {
                if seen.insert(*d) {
                    stack.push(*d);
                }
            }
        }
        Ok(self.order.iter().filter(|i| seen.contains(i)).map(|i| self.nodes[*i].name.clone()).collect())
    }

    /// Value of `name`, recomputing only what is stale.
    pub fn get(&mut self, name: &str) -> Result<Value> {
        let id = self.id(name)?;
        self.ensure(id)?;
        Ok(self.nodes[id].value.clone().expect("evaluated"))
    }

    fn ensure(&mut self, id: usize) -> Result<()> {
        if self.nodes[id].compute.is_none() || self.nodes[id].verified_at == self.revision {
            return Ok(());
        }
        let deps = self.nodes[id].deps.clone();
        for d in &deps {
            self.ensure(*d)?;
        }
        let never = self.nodes[id].value.is_none();
        let stale = never || deps.iter().any(|d| self.nodes[*d].changed_at > self.nodes[id].verified_at);
        if stale {
            let inputs: Vec<Value> = deps.iter().map(|d| self.nodes[*d].value.clone().expect("evaluated")).collect();
            let f = self.nodes[id].compute.as_ref().expect("computed");
            let v = f(&inputs).map_err(|e| ScriptError(format!("{}: {}", self.nodes[id].name, e.0)))?;
            let n = &mut self.nodes[id];
            n.evals += 1;
            if n.value.as_ref() != Some(&v) {
                n.value = Some(v);
                n.changed_at = self.revision;
            }
        }
        self.nodes[id].verified_at = self.revision;
        Ok(())
    }

    /// Evaluates everything stale, in the deterministic order. Returns the names that were recomputed.
    pub fn evaluate_all(&mut self) -> Result<Vec<String>> {
        let before: Vec<u64> = self.nodes.iter().map(|n| n.evals).collect();
        for i in self.order.clone() {
            self.ensure(i)?;
        }
        Ok(self
            .order
            .iter()
            .filter(|i| self.nodes[**i].evals != before[**i])
            .map(|i| self.nodes[*i].name.clone())
            .collect())
    }

    /// How often `name` was computed so far (for tests and the profiler).
    pub fn evals(&self, name: &str) -> Result<u64> {
        Ok(self.nodes[self.id(name)?].evals)
    }

    pub fn order(&self) -> Vec<&str> {
        self.order.iter().map(|i| self.nodes[*i].name.as_str()).collect()
    }
}

struct Emit(Rc<RefCell<Option<Value>>>);
impl Host for Emit {
    fn call(&mut self, name: &str, args: &[Value]) -> Option<Result<Value>> {
        (name == "emit").then(|| match args {
            [v] => {
                *self.0.borrow_mut() = Some(v.clone());
                Ok(Value::None)
            }
            _ => Err(ScriptError("emit(value) takes one value".into())),
        })
    }
}

fn var_name(dotted: &str) -> String {
    dotted.replace('.', "_")
}

/// Builds a graph from `input` and `computed` declarations in Killer text.
pub fn from_source(src: &str, file: &str) -> Result<Graph> {
    let mut g = Graph::new();
    for raw in scan(src, file, &["input", "computed"])? {
        let name = raw.head.trim().to_string();
        if name.is_empty() {
            return Err(err(file, raw.head_line, format!("{} needs a name", raw.kind)));
        }
        if raw.kind == "input" {
            let v: f64 = raw.body.trim().parse().map_err(|_| err(file, raw.head_line, "input { number }"))?;
            g.input(&name, Value::Num(v)).map_err(|e| err(file, raw.head_line, e.0))?;
            continue;
        }
        let mut deps: Vec<String> = Vec::new();
        let mut body = "\n".repeat(raw.body_line.saturating_sub(1) as usize);
        let mut header = true;
        for (k, l) in raw.body.split('\n').enumerate() {
            let t = l.trim();
            if k > 0 {
                body.push('\n');
            }
            if header && (t.is_empty() || t.starts_with('#')) {
                continue;
            }
            if header && t.starts_with("depends_on ") {
                deps.extend(
                    t["depends_on ".len()..].split(',').map(|d| d.trim().to_string()).filter(|d| !d.is_empty()),
                );
                continue;
            }
            header = false;
            body.push_str(l);
        }
        let names: Vec<String> = deps.iter().map(|d| var_name(d)).collect();
        let dep_refs: Vec<&str> = deps.iter().map(String::as_str).collect();
        g.computed(&name, &dep_refs, move |vals| {
            let vars = names.iter().cloned().zip(vals.iter().cloned()).collect();
            let slot = Rc::new(RefCell::new(None));
            run_hosted(&body, vars, Box::new(Emit(slot.clone())))?;
            let out = slot.borrow_mut().take();
            out.ok_or_else(|| ScriptError("the body never called emit(value)".into()))
        })
        .map_err(|e| err(file, raw.head_line, e.0))?;
    }
    g.finalize()?;
    Ok(g)
}

/// Values of every node, for tests and debugging.
pub fn snapshot(g: &mut Graph) -> Result<BTreeMap<String, Value>> {
    let names: Vec<String> = g.order().iter().map(|s| s.to_string()).collect();
    names.into_iter().map(|n| g.get(&n).map(|v| (n, v))).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    const RIG: &str = r#"
input arm.length { 0.6 }
input arm.scale { 1 }
input light.power { 3 }
computed rig.reach {
    depends_on arm.length, arm.scale
    emit(arm_length * arm_scale)
}
computed skin.weights {
    depends_on rig.reach
    emit(floor(rig_reach * 10))
}
computed anim.reach_clip {
    depends_on rig.reach
    emit(rig_reach + 1)
}
computed physics.shape {
    depends_on rig.reach
    emit(rig_reach / 2)
}
computed render.data {
    depends_on skin.weights, anim.reach_clip, physics.shape, light.energy
    emit(skin_weights + anim_reach_clip + physics_shape + light_energy)
}
computed light.energy {
    depends_on light.power
    emit(light_power * 2)
}
"#;

    fn n(g: &mut Graph, name: &str) -> f64 {
        match g.get(name).unwrap() {
            Value::Num(x) => x,
            other => panic!("{other:?}"),
        }
    }

    // floor() is not a language function: the graph's bodies may use the stdlib through the host.
    fn graph() -> Graph {
        // `floor` is provided by replacing it with plain arithmetic for the test text.
        let src = RIG.replace("floor(rig_reach * 10)", "rig_reach * 10");
        from_source(&src, "rig.killer").unwrap()
    }

    #[test]
    fn only_dependents_recompute() {
        let mut g = graph();
        g.evaluate_all().unwrap();
        for name in ["rig.reach", "skin.weights", "anim.reach_clip", "physics.shape", "render.data", "light.energy"] {
            assert_eq!(g.evals(name).unwrap(), 1, "{name}");
        }
        g.set("arm.length", Value::Num(0.9)).unwrap();
        assert_eq!(
            g.dirty_set("arm.length").unwrap(),
            ["rig.reach", "anim.reach_clip", "physics.shape", "skin.weights", "render.data"]
        );
        let again = g.evaluate_all().unwrap();
        assert_eq!(again, ["rig.reach", "anim.reach_clip", "physics.shape", "skin.weights", "render.data"]);
        assert_eq!(g.evals("light.energy").unwrap(), 1, "unrelated value is not recomputed");
        assert_eq!(g.evals("rig.reach").unwrap(), 2);
        assert!((n(&mut g, "rig.reach") - 0.9).abs() < 1e-12);
    }

    #[test]
    fn memoised_reads_do_not_recompute_and_equal_results_cut_off() {
        let mut g = graph();
        g.get("render.data").unwrap();
        g.get("render.data").unwrap();
        assert_eq!(g.evals("render.data").unwrap(), 1);
        // same value: nothing is stale
        g.set("arm.length", Value::Num(0.6)).unwrap();
        assert!(g.evaluate_all().unwrap().is_empty());
        // a change whose result is equal stops the propagation: 0.6 * 1 == 0.3 * 2
        g.set("arm.length", Value::Num(0.3)).unwrap();
        g.set("arm.scale", Value::Num(2.0)).unwrap();
        let recomputed = g.evaluate_all().unwrap();
        assert_eq!(recomputed, ["rig.reach"], "rig.reach came out equal, so its dependents stay cached");
    }

    #[test]
    fn cycles_unknown_names_and_duplicates_are_reported() {
        let e = from_source("computed a { depends_on b\n emit(b) }\ncomputed b { depends_on c\n emit(c) }\ncomputed c { depends_on a\n emit(a) }", "c.killer").err().unwrap().0;
        assert_eq!(e, "dependency cycle: a -> b -> c -> a");
        let e = from_source("computed a { depends_on nope\n emit(1) }", "c.killer").err().unwrap().0;
        assert!(e.contains("unknown 'nope'"), "{e}");
        let e = from_source("input a { 1 }\ninput a { 2 }", "c.killer").err().unwrap().0;
        assert!(e.contains("c.killer, line 2:") && e.contains("twice"), "{e}");
    }

    #[test]
    fn order_is_deterministic_and_dependencies_come_first() {
        let a = graph();
        let b = graph();
        assert_eq!(a.order(), b.order());
        let order = a.order();
        let pos = |n: &str| order.iter().position(|x| *x == n).unwrap();
        assert!(pos("rig.reach") < pos("skin.weights") && pos("skin.weights") < pos("render.data"));
        assert!(pos("light.energy") < pos("render.data"));
    }

    #[test]
    fn body_errors_keep_file_line_numbers() {
        let mut g =
            from_source("input a { 1 }\ncomputed b {\n depends_on a\n let x = 1\n emit(nope)\n}", "b.killer").unwrap();
        let e = g.get("b").unwrap_err().0;
        assert!(e.starts_with("b: line 5:"), "{e}");
        let mut g = from_source("computed q {\n let x = 1\n}", "q.killer").unwrap();
        assert!(g.get("q").unwrap_err().0.contains("never called emit"));
    }

    #[test]
    fn graph_api_without_killer_text() {
        let hits = Rc::new(Cell::new(0));
        let h = hits.clone();
        let mut g = Graph::new();
        g.input("x", Value::Num(2.0)).unwrap();
        g.computed("y", &["x"], move |v| {
            h.set(h.get() + 1);
            Ok(match &v[0] {
                Value::Num(n) => Value::Num(n * n),
                _ => Value::None,
            })
        })
        .unwrap();
        g.finalize().unwrap();
        assert_eq!(g.get("y").unwrap(), Value::Num(4.0));
        g.set("x", Value::Num(3.0)).unwrap();
        assert_eq!(g.get("y").unwrap(), Value::Num(9.0));
        assert_eq!(hits.get(), 2);
        assert!(g.set("y", Value::Num(1.0)).is_err());
    }
}
