//! Killer-defined editor commands and panels (layer 3 host, no Studio types).
//!
//! ```text
//! command stairs "Parametric staircase" {
//!     param steps: int = 12 in 1..100
//!     param name: text = "Stairs"
//!     let m = mesh_new("Stairs")
//!     mesh_box(m, 0, 0, 0, 1, 0.2, 1)
//!     node_add(name, mesh = m)
//! }
//! panel stairs_panel "Staircase" for stairs {
//!     slider steps
//!     text name
//!     button "Build" run stairs
//! }
//! ```
//!
//! Running a command never touches a scene: it returns an [`Output`] (meshes and scene operations)
//! that the embedding editor turns into its own undoable commands. A failed, cancelled or timed-out
//! run therefore leaves everything unchanged.

use crate::stdlib::StdLib;
use crate::{run_hosted, Host, Result, ScriptError, Value};
use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

// ------------------------------------------------------------------ declarations

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ParamKind {
    Int,
    Float,
    Bool,
    Text,
}

#[derive(Clone, Debug, PartialEq)]
pub enum ParamValue {
    Num(f64),
    Bool(bool),
    Text(String),
}

#[derive(Clone, Debug, PartialEq)]
pub struct ParamDef {
    pub name: String,
    pub kind: ParamKind,
    pub default: ParamValue,
    pub range: Option<(f64, f64)>,
    pub line: u32,
}

#[derive(Clone, Debug, PartialEq)]
pub struct CommandDef {
    pub name: String,
    pub label: String,
    pub params: Vec<ParamDef>,
    /// Body text padded with blank lines, so that line numbers match the file.
    pub body: String,
    pub line: u32,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Widget {
    Slider(String),
    Checkbox(String),
    Text(String),
    Label(String),
    Button { label: String, command: String },
    Separator,
}

#[derive(Clone, Debug, PartialEq)]
pub struct PanelDef {
    pub name: String,
    pub title: String,
    pub command: String,
    pub widgets: Vec<Widget>,
    pub line: u32,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Library {
    pub commands: Vec<CommandDef>,
    pub panels: Vec<PanelDef>,
}

pub(crate) struct Raw {
    pub kind: String,
    pub head: String,
    pub body: String,
    pub head_line: u32,
    pub body_line: u32,
}

pub(crate) fn err(file: &str, line: u32, msg: impl std::fmt::Display) -> ScriptError {
    let file = if file.is_empty() { String::new() } else { format!("{file}, ") };
    ScriptError(format!("{file}line {line}: {msg}"))
}

/// Splits a library file into `command ... { }` and `panel ... { }` blocks.
pub(crate) fn scan(src: &str, file: &str, kinds: &[&str]) -> Result<Vec<Raw>> {
    let c: Vec<char> = src.chars().collect();
    let (mut i, mut line) = (0, 1u32);
    let mut out = Vec::new();
    let skip_line = |i: &mut usize| {
        while *i < c.len() && c[*i] != '\n' {
            *i += 1;
        }
    };
    while i < c.len() {
        match c[i] {
            '\n' => {
                line += 1;
                i += 1;
            }
            ch if ch.is_whitespace() => i += 1,
            '#' => skip_line(&mut i),
            '/' if c.get(i + 1) == Some(&'/') => skip_line(&mut i),
            _ => {
                let start = i;
                while i < c.len() && (c[i].is_alphanumeric() || c[i] == '_') {
                    i += 1;
                }
                let kind: String = c[start..i].iter().collect();
                if !kinds.contains(&kind.as_str()) {
                    return Err(err(
                        file,
                        line,
                        format!("expected {} at the top of a library file", kinds.join(" or ")),
                    ));
                }
                let head_line = line;
                let mut head = String::new();
                let mut in_str = false;
                while i < c.len() && (in_str || c[i] != '{') {
                    if c[i] == '"' {
                        in_str = !in_str;
                    }
                    if c[i] == '\n' {
                        return Err(err(
                            file,
                            head_line,
                            format!("'{kind}' header must end with '{{' on the same line"),
                        ));
                    }
                    head.push(c[i]);
                    i += 1;
                }
                if i >= c.len() {
                    return Err(err(file, head_line, format!("'{kind}' has no '{{'")));
                }
                i += 1;
                let body_line = line;
                let mut depth = 1;
                let mut body = String::new();
                let mut in_str = false;
                while i < c.len() {
                    let ch = c[i];
                    if in_str {
                        if ch == '"' {
                            in_str = false;
                        }
                    } else if ch == '"' {
                        in_str = true;
                    } else if ch == '#' || (ch == '/' && c.get(i + 1) == Some(&'/')) {
                        while i < c.len() && c[i] != '\n' {
                            body.push(c[i]);
                            i += 1;
                        }
                        continue;
                    } else if ch == '{' {
                        depth += 1;
                    } else if ch == '}' {
                        depth -= 1;
                        if depth == 0 {
                            break;
                        }
                    }
                    if ch == '\n' {
                        line += 1;
                    }
                    body.push(ch);
                    i += 1;
                }
                if depth != 0 {
                    return Err(err(file, head_line, format!("'{kind}' block is not closed")));
                }
                i += 1;
                out.push(Raw { kind, head, body, head_line, body_line });
            }
        }
    }
    Ok(out)
}

pub(crate) fn quoted(s: &str) -> Option<(String, &str)> {
    let s = s.trim_start();
    let rest = s.strip_prefix('"')?;
    let end = rest.find('"')?;
    Some((rest[..end].to_string(), &rest[end + 1..]))
}

fn parse_param(text: &str, line: u32, file: &str) -> Result<ParamDef> {
    let bad =
        |m: &str| err(file, line, format!("param: {m} (param NAME: int|float|bool|text = DEFAULT [in MIN..MAX])"));
    let (name, rest) = text.split_once(':').ok_or_else(|| bad("missing ':'"))?;
    let name = name.trim().to_string();
    if name.is_empty() || !name.chars().all(|ch| ch.is_alphanumeric() || ch == '_') {
        return Err(bad("bad name"));
    }
    let (kind, rest) = rest.split_once('=').ok_or_else(|| bad("missing '= default'"))?;
    let kind = match kind.trim() {
        "int" => ParamKind::Int,
        "float" => ParamKind::Float,
        "bool" => ParamKind::Bool,
        "text" => ParamKind::Text,
        other => return Err(bad(&format!("unknown type '{other}'"))),
    };
    let (default, tail) = if kind == ParamKind::Text {
        let (s, tail) = quoted(rest).ok_or_else(|| bad("text default must be in quotes"))?;
        (ParamValue::Text(s), tail.to_string())
    } else {
        let t = rest.trim();
        let (v, tail) = t.split_once(char::is_whitespace).unwrap_or((t, ""));
        let value = match (kind, v) {
            (ParamKind::Bool, "true") => ParamValue::Bool(true),
            (ParamKind::Bool, "false") => ParamValue::Bool(false),
            (ParamKind::Bool, _) => return Err(bad("bool default is true or false")),
            (_, v) => ParamValue::Num(v.parse::<f64>().map_err(|_| bad("default is not a number"))?),
        };
        (value, tail.to_string())
    };
    let mut range = None;
    let tail = tail.trim();
    if !tail.is_empty() {
        let r = tail.strip_prefix("in").ok_or_else(|| bad("expected 'in MIN..MAX'"))?.trim();
        let (a, b) = r.split_once("..").ok_or_else(|| bad("range is MIN..MAX"))?;
        let (a, b) = (a.trim().parse::<f64>(), b.trim().parse::<f64>());
        match (a, b, kind) {
            (Ok(a), Ok(b), ParamKind::Int | ParamKind::Float) if a <= b => range = Some((a, b)),
            _ => return Err(bad("range needs two numbers (MIN <= MAX) on an int or float")),
        }
    }
    if let (Some((a, b)), ParamValue::Num(d)) = (range, &default) {
        if *d < a || *d > b {
            return Err(bad("default is outside its range"));
        }
    }
    Ok(ParamDef { name, kind, default, range, line })
}

fn parse_command(raw: &Raw, file: &str) -> Result<CommandDef> {
    let head = raw.head.trim();
    let (name, rest) = head.split_once(char::is_whitespace).unwrap_or((head, ""));
    if name.is_empty() {
        return Err(err(file, raw.head_line, "command needs a name"));
    }
    let label = match quoted(rest) {
        Some((l, tail)) if tail.trim().is_empty() => l,
        None if rest.trim().is_empty() => name.to_string(),
        _ => return Err(err(file, raw.head_line, "command header is: command NAME \"Label\" {")),
    };
    let mut params: Vec<ParamDef> = Vec::new();
    let mut body = "\n".repeat(raw.body_line.saturating_sub(1) as usize);
    let mut in_header = true;
    for (k, l) in raw.body.split('\n').enumerate() {
        let line = raw.body_line + k as u32;
        let t = l.trim();
        if k > 0 {
            body.push('\n');
        }
        if in_header && (t.is_empty() || t.starts_with('#') || t.starts_with("//")) {
            continue;
        }
        if in_header && t.starts_with("param ") {
            let p = parse_param(t["param ".len()..].trim(), line, file)?;
            if params.iter().any(|q| q.name == p.name) {
                return Err(err(file, line, format!("param '{}' is declared twice", p.name)));
            }
            params.push(p);
            continue;
        }
        in_header = false;
        body.push_str(l);
    }
    Ok(CommandDef { name: name.to_string(), label, params, body, line: raw.head_line })
}

fn parse_panel(raw: &Raw, file: &str) -> Result<PanelDef> {
    let head = raw.head.trim();
    let (name, rest) = head.split_once(char::is_whitespace).unwrap_or((head, ""));
    let bad = || err(file, raw.head_line, "panel header is: panel NAME \"Title\" for COMMAND {");
    let (title, tail) = quoted(rest).ok_or_else(bad)?;
    let command = tail.trim().strip_prefix("for ").ok_or_else(bad)?.trim().to_string();
    let mut widgets = Vec::new();
    for (k, l) in raw.body.split('\n').enumerate() {
        let line = raw.body_line + k as u32;
        let t = l.trim();
        if t.is_empty() || t.starts_with('#') || t.starts_with("//") {
            continue;
        }
        let (word, arg) = t.split_once(char::is_whitespace).unwrap_or((t, ""));
        let arg = arg.trim();
        let w = match word {
            "slider" => Widget::Slider(arg.to_string()),
            "checkbox" => Widget::Checkbox(arg.to_string()),
            "text" => Widget::Text(arg.to_string()),
            "separator" => Widget::Separator,
            "label" => Widget::Label(quoted(arg).ok_or_else(|| err(file, line, "label \"text\""))?.0),
            "button" => {
                let (label, tail) = quoted(arg).ok_or_else(|| err(file, line, "button \"Label\" run COMMAND"))?;
                let command =
                    tail.trim().strip_prefix("run ").ok_or_else(|| err(file, line, "button \"Label\" run COMMAND"))?;
                Widget::Button { label, command: command.trim().to_string() }
            }
            other => {
                return Err(err(
                    file,
                    line,
                    format!("unknown widget '{other}' (slider, checkbox, text, label, button, separator)"),
                ))
            }
        };
        widgets.push((w, line));
    }
    Ok(PanelDef {
        name: name.to_string(),
        title,
        command,
        widgets: widgets.into_iter().map(|(w, _)| w).collect(),
        line: raw.head_line,
    })
}

/// Parses a library file; every error names the line.
pub fn parse_library(src: &str, file: &str) -> Result<Library> {
    let mut lib = Library::default();
    for raw in scan(src, file, &["command", "panel"])? {
        if raw.kind == "command" {
            let c = parse_command(&raw, file)?;
            if lib.commands.iter().any(|o| o.name == c.name) {
                return Err(err(file, c.line, format!("command '{}' is declared twice", c.name)));
            }
            lib.commands.push(c);
        } else {
            lib.panels.push(parse_panel(&raw, file)?);
        }
    }
    // Panels may only bind to parameters and commands that exist.
    for p in &lib.panels {
        let cmd =
            lib.commands.iter().find(|c| c.name == p.command).ok_or_else(|| {
                err(file, p.line, format!("panel '{}' is for unknown command '{}'", p.name, p.command))
            })?;
        for w in &p.widgets {
            let param = match w {
                Widget::Slider(n) | Widget::Checkbox(n) | Widget::Text(n) => Some(n),
                _ => None,
            };
            if let Some(n) = param {
                let def = cmd.params.iter().find(|q| &q.name == n);
                let ok = match (w, def.map(|d| d.kind)) {
                    (Widget::Slider(_), Some(ParamKind::Int | ParamKind::Float)) => {
                        def.is_some_and(|d| d.range.is_some())
                    }
                    (Widget::Checkbox(_), Some(ParamKind::Bool)) | (Widget::Text(_), Some(ParamKind::Text)) => true,
                    _ => false,
                };
                if !ok {
                    return Err(err(file, p.line, format!("panel '{}': widget cannot bind to parameter '{n}' (missing, wrong type, or slider without a range)", p.name)));
                }
            }
            if let Widget::Button { command, .. } = w {
                if !lib.commands.iter().any(|c| &c.name == command) {
                    return Err(err(
                        file,
                        p.line,
                        format!("panel '{}': button runs unknown command '{command}'", p.name),
                    ));
                }
            }
        }
    }
    Ok(lib)
}

impl CommandDef {
    pub fn defaults(&self) -> BTreeMap<String, ParamValue> {
        self.params.iter().map(|p| (p.name.clone(), p.default.clone())).collect()
    }

    /// Checks `args` against the declarations; missing ones take their default.
    pub fn resolve(&self, args: &BTreeMap<String, ParamValue>) -> Result<BTreeMap<String, ParamValue>> {
        for k in args.keys() {
            if !self.params.iter().any(|p| &p.name == k) {
                let known: Vec<_> = self.params.iter().map(|p| p.name.as_str()).collect();
                return Err(ScriptError(format!(
                    "command '{}' has no parameter '{k}' (has: {})",
                    self.name,
                    known.join(", ")
                )));
            }
        }
        let mut out = self.defaults();
        for (k, v) in args {
            let p = self.params.iter().find(|p| &p.name == k).expect("checked");
            let v = match (p.kind, v) {
                (ParamKind::Int, ParamValue::Num(n)) if n.fract() == 0.0 => v.clone(),
                (ParamKind::Float, ParamValue::Num(n)) if n.is_finite() => v.clone(),
                (ParamKind::Bool, ParamValue::Bool(_)) | (ParamKind::Text, ParamValue::Text(_)) => v.clone(),
                _ => return Err(ScriptError(format!("parameter '{k}' has the wrong type"))),
            };
            if let (Some((a, b)), ParamValue::Num(n)) = (p.range, &v) {
                if *n < a || *n > b {
                    return Err(ScriptError(format!("parameter '{k}' = {n} is outside {a}..{b}")));
                }
            }
            out.insert(k.clone(), v);
        }
        Ok(out)
    }
}

// ------------------------------------------------------------------ running

/// Cooperative cancel flag; clone it into another thread (or a button handler) and call `cancel`.
#[derive(Clone, Debug, Default)]
pub struct CancelToken(Arc<AtomicBool>);

impl CancelToken {
    pub fn new() -> Self {
        Self::default()
    }
    pub fn cancel(&self) {
        self.0.store(true, Ordering::Relaxed);
    }
    pub fn is_cancelled(&self) -> bool {
        self.0.load(Ordering::Relaxed)
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Limits {
    pub timeout: Duration,
    /// Loop iterations plus calls.
    pub max_steps: u64,
    pub max_vertices: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Limits { timeout: Duration::from_secs(10), max_steps: 200_000_000, max_vertices: 2_000_000 }
    }
}

/// Read-only view of the scene given to a command.
#[derive(Clone, Debug, Default)]
pub struct Context {
    pub nodes: Vec<(String, [f32; 3])>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct GenMesh {
    pub name: String,
    pub positions: Vec<[f32; 3]>,
    pub indices: Vec<u32>,
}

impl GenMesh {
    /// FNV-1a over the exact bits: equal hash means equal geometry.
    pub fn digest(&self) -> u64 {
        let mut h = 0xcbf2_9ce4_8422_2325u64;
        let mut eat = |b: u32| {
            for byte in b.to_le_bytes() {
                h = (h ^ byte as u64).wrapping_mul(0x100_0000_01b3);
            }
        };
        for p in &self.positions {
            p.iter().for_each(|v| eat(v.to_bits()));
        }
        self.indices.iter().for_each(|i| eat(*i));
        h
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Op {
    AddNode {
        name: String,
        /// Index into [`Output::meshes`]; `None` makes a group.
        mesh: Option<usize>,
        /// Index of an earlier `AddNode` in this output.
        parent: Option<usize>,
        position: [f32; 3],
        rotate_y_degrees: f32,
        scale: [f32; 3],
        color: [f32; 3],
    },
    SetPosition {
        name: String,
        position: [f32; 3],
    },
    Remove {
        name: String,
    },
}

#[derive(Clone, Debug, Default)]
pub struct Output {
    pub meshes: Vec<GenMesh>,
    pub ops: Vec<Op>,
    pub log: Vec<String>,
    pub steps: u64,
}

impl Output {
    /// One hash over every mesh, for determinism checks.
    pub fn digest(&self) -> u64 {
        self.meshes.iter().fold(0xcbf2_9ce4_8422_2325u64, |h, m| (h ^ m.digest()).wrapping_mul(0x100_0000_01b3))
    }
}

struct State {
    out: Output,
    std: StdLib,
    ctx: Context,
    limits: Limits,
    cancel: CancelToken,
    start: Instant,
    steps: u64,
}

struct EditHost(Rc<RefCell<State>>);

fn split<'a>(args: &'a [Value]) -> (Vec<&'a Value>, HashMap<&'a str, &'a Value>) {
    let mut pos = Vec::new();
    let mut named = HashMap::new();
    for a in args {
        match a {
            Value::Named(n, v) => {
                named.insert(n.as_str(), &**v);
            }
            other => pos.push(other),
        }
    }
    (pos, named)
}
fn n(v: Option<&&Value>, f: &str, i: usize) -> Result<f64> {
    match v {
        Some(Value::Num(x)) if x.is_finite() => Ok(*x),
        other => Err(ScriptError(format!("{f}: argument {} must be a finite number, got {other:?}", i + 1))),
    }
}
fn vec3(v: &Value, f: &str) -> Result<[f32; 3]> {
    match v {
        Value::List(l) if l.len() == 3 => {
            let mut o = [0.0; 3];
            for (k, x) in l.iter().enumerate() {
                match x {
                    Value::Num(x) if x.is_finite() => o[k] = *x as f32,
                    _ => return Err(ScriptError(format!("{f}: expected [x, y, z] of numbers"))),
                }
            }
            Ok(o)
        }
        _ => Err(ScriptError(format!("{f}: expected [x, y, z]"))),
    }
}
fn text(v: Option<&&Value>, f: &str) -> Result<String> {
    match v {
        Some(Value::Str(s)) => Ok(s.clone()),
        other => Err(ScriptError(format!("{f}: expected text, got {other:?}"))),
    }
}

impl State {
    fn mesh(&mut self, v: Option<&&Value>, f: &str) -> Result<&mut GenMesh> {
        let i = n(v, f, 0)? as usize;
        let count = self.out.meshes.len();
        self.out.meshes.get_mut(i).ok_or_else(|| ScriptError(format!("{f}: no mesh {i} (have {count})")))
    }
    fn check_size(&self) -> Result<()> {
        let total: usize = self.out.meshes.iter().map(|m| m.positions.len()).sum();
        if total > self.limits.max_vertices {
            return Err(ScriptError(format!("meshes hold more than {} vertices", self.limits.max_vertices)));
        }
        Ok(())
    }

    fn call(&mut self, name: &str, args: &[Value]) -> Option<Result<Value>> {
        if let Some(r) = self.std.call(name, args) {
            return Some(r);
        }
        let (pos, named) = split(args);
        let r: Result<Value> = (|| {
            Ok(match name {
                "log" => {
                    let text = pos.iter().map(|v| match v {
                        Value::Str(s) => s.clone(),
                        Value::Num(x) => format!("{x}"),
                        other => format!("{other:?}"),
                    });
                    self.out.log.push(text.collect::<Vec<_>>().join(" "));
                    Value::None
                }
                "fail" => return Err(ScriptError(format!("command failed: {}", text(pos.first(), "fail")?))),
                "mesh_new" => {
                    self.out.meshes.push(GenMesh { name: text(pos.first(), name)?, ..GenMesh::default() });
                    Value::Num((self.out.meshes.len() - 1) as f64)
                }
                "mesh_vertex" => {
                    let (x, y, z) = (n(pos.get(1), name, 1)?, n(pos.get(2), name, 2)?, n(pos.get(3), name, 3)?);
                    let m = self.mesh(pos.first(), name)?;
                    m.positions.push([x as f32, y as f32, z as f32]);
                    let idx = m.positions.len() - 1;
                    self.check_size()?;
                    Value::Num(idx as f64)
                }
                "mesh_tri" | "mesh_quad" => {
                    let k = if name == "mesh_tri" { 3 } else { 4 };
                    let ids: Vec<u32> =
                        (1..=k).map(|i| n(pos.get(i), name, i).map(|v| v as u32)).collect::<Result<_>>()?;
                    let m = self.mesh(pos.first(), name)?;
                    if ids.iter().any(|i| *i as usize >= m.positions.len()) {
                        return Err(ScriptError(format!(
                            "{name}: vertex index out of range (mesh has {})",
                            m.positions.len()
                        )));
                    }
                    m.indices.extend([ids[0], ids[1], ids[2]]);
                    if k == 4 {
                        m.indices.extend([ids[0], ids[2], ids[3]]);
                    }
                    Value::None
                }
                "mesh_box" => {
                    let v: Vec<f32> =
                        (1..=6).map(|i| n(pos.get(i), name, i).map(|x| x as f32)).collect::<Result<_>>()?;
                    let m = self.mesh(pos.first(), name)?;
                    let (a, b) = ([v[0], v[1], v[2]], [v[3], v[4], v[5]]);
                    let c = |x: usize, y: usize, z: usize| [[a[0], b[0]][x], [a[1], b[1]][y], [a[2], b[2]][z]];
                    // Six faces, four own vertices each (flat shading), counter-clockwise from outside.
                    let faces: [[[usize; 3]; 4]; 6] = [
                        [[0, 0, 1], [1, 0, 1], [1, 1, 1], [0, 1, 1]],
                        [[1, 0, 0], [0, 0, 0], [0, 1, 0], [1, 1, 0]],
                        [[0, 0, 0], [0, 0, 1], [0, 1, 1], [0, 1, 0]],
                        [[1, 0, 1], [1, 0, 0], [1, 1, 0], [1, 1, 1]],
                        [[0, 1, 1], [1, 1, 1], [1, 1, 0], [0, 1, 0]],
                        [[0, 0, 0], [1, 0, 0], [1, 0, 1], [0, 0, 1]],
                    ];
                    for f in faces {
                        let base = m.positions.len() as u32;
                        for p in f {
                            m.positions.push(c(p[0], p[1], p[2]));
                        }
                        m.indices.extend([base, base + 1, base + 2, base, base + 2, base + 3]);
                    }
                    self.check_size()?;
                    Value::None
                }
                "mesh_translate" | "mesh_scale" => {
                    let (x, y, z) = (
                        n(pos.get(1), name, 1)? as f32,
                        n(pos.get(2), name, 2)? as f32,
                        n(pos.get(3), name, 3)? as f32,
                    );
                    let scale = name == "mesh_scale";
                    for p in &mut self.mesh(pos.first(), name)?.positions {
                        if scale {
                            *p = [p[0] * x, p[1] * y, p[2] * z];
                        } else {
                            *p = [p[0] + x, p[1] + y, p[2] + z];
                        }
                    }
                    Value::None
                }
                "mesh_displace" => {
                    // Seeded jitter of every vertex: modifies geometry that already exists.
                    let amount = n(pos.get(1), name, 1)?;
                    let i = n(pos.first(), name, 0)? as usize;
                    let len = self
                        .out
                        .meshes
                        .get(i)
                        .ok_or_else(|| ScriptError(format!("{name}: no mesh {i}")))?
                        .positions
                        .len();
                    let noise: Vec<[f32; 3]> = (0..len)
                        .map(|_| {
                            let mut d = [0.0f32; 3];
                            for v in &mut d {
                                *v = ((self.std.next_f64() * 2.0 - 1.0) * amount) as f32;
                            }
                            d
                        })
                        .collect();
                    for (p, d) in self.out.meshes[i].positions.iter_mut().zip(noise) {
                        *p = [p[0] + d[0], p[1] + d[1], p[2] + d[2]];
                    }
                    Value::None
                }
                "mesh_vertex_count" => Value::Num(self.mesh(pos.first(), name)?.positions.len() as f64),
                "node_add" => {
                    let label = text(pos.first(), name)?;
                    let mesh = match named.get("mesh") {
                        Some(v) => {
                            let i = n(Some(v), name, 1)? as usize;
                            if i >= self.out.meshes.len() {
                                return Err(ScriptError(format!("node_add: no mesh {i}")));
                            }
                            Some(i)
                        }
                        None => None,
                    };
                    let parent = match named.get("parent") {
                        Some(v) => {
                            let i = n(Some(v), name, 1)? as usize;
                            let adds = self.out.ops.iter().filter(|o| matches!(o, Op::AddNode { .. })).count();
                            if i >= adds {
                                return Err(ScriptError(format!("node_add: no node {i} to be the parent")));
                            }
                            Some(i)
                        }
                        None => None,
                    };
                    let position = named.get("at").map(|v| vec3(v, name)).transpose()?.unwrap_or([0.0; 3]);
                    let scale = named.get("scale").map(|v| vec3(v, name)).transpose()?.unwrap_or([1.0; 3]);
                    let color = named.get("color").map(|v| vec3(v, name)).transpose()?.unwrap_or([0.72, 0.72, 0.74]);
                    let rotate_y_degrees =
                        named.get("rotate_y").map(|v| n(Some(v), name, 1)).transpose()?.unwrap_or(0.0) as f32;
                    for k in named.keys() {
                        if !["mesh", "parent", "at", "scale", "color", "rotate_y"].contains(k) {
                            return Err(ScriptError(format!("node_add: unknown argument '{k}'")));
                        }
                    }
                    self.out.ops.push(Op::AddNode {
                        name: label,
                        mesh,
                        parent,
                        position,
                        rotate_y_degrees,
                        scale,
                        color,
                    });
                    Value::Num((self.out.ops.iter().filter(|o| matches!(o, Op::AddNode { .. })).count() - 1) as f64)
                }
                "node_exists" => {
                    let want = text(pos.first(), name)?;
                    Value::Num(f64::from(u8::from(self.ctx.nodes.iter().any(|(nm, _)| *nm == want))))
                }
                "node_position" => {
                    let want = text(pos.first(), name)?;
                    let p = self
                        .ctx
                        .nodes
                        .iter()
                        .find(|(nm, _)| *nm == want)
                        .ok_or_else(|| ScriptError(format!("node_position: no node named '{want}'")))?
                        .1;
                    Value::List(p.iter().map(|v| Value::Num(f64::from(*v))).collect())
                }
                "node_move" => {
                    let want = text(pos.first(), name)?;
                    if !self.ctx.nodes.iter().any(|(nm, _)| *nm == want) {
                        return Err(ScriptError(format!("node_move: no node named '{want}'")));
                    }
                    let position =
                        vec3(pos.get(1).ok_or_else(|| ScriptError("node_move(name, [x, y, z])".into()))?, name)?;
                    self.out.ops.push(Op::SetPosition { name: want, position });
                    Value::None
                }
                "node_remove" => {
                    let want = text(pos.first(), name)?;
                    if !self.ctx.nodes.iter().any(|(nm, _)| *nm == want) {
                        return Err(ScriptError(format!("node_remove: no node named '{want}'")));
                    }
                    self.out.ops.push(Op::Remove { name: want });
                    Value::None
                }
                _ => return Err(ScriptError(String::new())),
            })
        })();
        match r {
            Err(ScriptError(m)) if m.is_empty() => None,
            other => Some(other),
        }
    }
}

impl Host for EditHost {
    fn call(&mut self, name: &str, args: &[Value]) -> Option<Result<Value>> {
        self.0.borrow_mut().call(name, args)
    }
    fn tick(&mut self) -> Result<()> {
        let mut s = self.0.borrow_mut();
        s.steps += 1;
        if s.cancel.is_cancelled() {
            return Err(ScriptError("cancelled".into()));
        }
        if s.steps > s.limits.max_steps {
            return Err(ScriptError(format!("stopped after {} steps (limit)", s.limits.max_steps)));
        }
        if s.steps % 64 == 0 && s.start.elapsed() > s.limits.timeout {
            return Err(ScriptError(format!("timed out after {} ms", s.limits.timeout.as_millis())));
        }
        Ok(())
    }
}

/// Runs one command. On any error nothing is returned, so the caller's scene is untouched.
pub fn run_command(
    def: &CommandDef,
    args: &BTreeMap<String, ParamValue>,
    ctx: &Context,
    cancel: &CancelToken,
    limits: Limits,
) -> Result<Output> {
    let resolved = def.resolve(args)?;
    let vars = resolved
        .into_iter()
        .map(|(k, v)| {
            let v = match v {
                ParamValue::Num(x) => Value::Num(x),
                ParamValue::Bool(b) => Value::Num(f64::from(u8::from(b))),
                ParamValue::Text(s) => Value::Str(s),
            };
            (k, v)
        })
        .collect();
    let state = Rc::new(RefCell::new(State {
        out: Output::default(),
        std: StdLib::default(),
        ctx: ctx.clone(),
        limits,
        cancel: cancel.clone(),
        start: Instant::now(),
        steps: 0,
    }));
    run_hosted(&def.body, vars, Box::new(EditHost(state.clone())))?;
    let mut s = state.borrow_mut();
    let mut out = std::mem::take(&mut s.out);
    out.steps = s.steps;
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    const LIB: &str = r#"
# a library
command box "Make a box" {
    param size: float = 2 in 0.5..10
    param count: int = 1 in 1..5
    param tag: text = "Box one"
    param hot: bool = false
    let m = mesh_new("Box")
    mesh_box(m, 0, 0, 0, size, size, size)
    for i in range(0, count) {
        node_add(tag + i, mesh = m, at = [i * size, 0, 0])
    }
}
panel box_panel "Box" for box {
    slider size
    slider count
    text tag
    checkbox hot
    separator
    label "hello"
    button "Make" run box
}
"#;

    fn run(src: &str, args: &[(&str, ParamValue)]) -> Result<Output> {
        let lib = parse_library(src, "t.killer")?;
        let a = args.iter().map(|(k, v)| (k.to_string(), v.clone())).collect();
        run_command(&lib.commands[0], &a, &Context::default(), &CancelToken::new(), Limits::default())
    }

    #[test]
    fn library_parses_params_ranges_and_panels() {
        let lib = parse_library(LIB, "t.killer").unwrap();
        assert_eq!(lib.commands.len(), 1);
        let c = &lib.commands[0];
        assert_eq!((c.name.as_str(), c.label.as_str()), ("box", "Make a box"));
        assert_eq!(c.params.len(), 4);
        assert_eq!(c.params[0].range, Some((0.5, 10.0)));
        assert_eq!(c.params[2].default, ParamValue::Text("Box one".into()));
        assert_eq!(lib.panels[0].widgets.len(), 7);
        let out = run(LIB, &[("count", ParamValue::Num(3.0))]).unwrap();
        assert_eq!(out.ops.len(), 3);
        assert_eq!(out.meshes[0].positions.len(), 24);
    }

    #[test]
    fn declaration_errors_name_the_line() {
        let cases = [
            ("command a \"A\" {\n param x: int = 5 in 1..3\n}", "line 2:"),
            ("command a \"A\" {\n param x: weird = 5\n}", "line 2:"),
            ("command a \"A\" {\n}\npanel p \"P\" for nope {\n}", "line 3:"),
            ("command a \"A\" {\n param x: int = 1 in 0..3\n}\npanel p \"P\" for a {\n slider y\n}", "line 4:"),
            ("command a \"A\" {\n}\npanel p \"P\" for a {\n spinner x\n}", "line 4:"),
            ("stuff", "line 1:"),
        ];
        for (src, want) in cases {
            let e = parse_library(src, "f.killer").unwrap_err().0;
            assert!(e.contains(want) && e.contains("f.killer"), "{src} -> {e}");
        }
    }

    #[test]
    fn body_errors_use_file_line_numbers() {
        let src = "command a \"A\" {\n    param n: int = 1\n    let x = 1\n\n    let y = nope\n}";
        let e = run(src, &[]).unwrap_err().0;
        assert!(e.starts_with("line 5:"), "{e}");
        let e = run("command a \"A\" {\n  fail(\"stop here\")\n}", &[]).unwrap_err().0;
        assert!(e.starts_with("line 2:") && e.contains("stop here"), "{e}");
    }

    #[test]
    fn arguments_are_checked() {
        assert!(run(LIB, &[("size", ParamValue::Num(99.0))]).unwrap_err().0.contains("outside"));
        assert!(run(LIB, &[("nope", ParamValue::Num(1.0))]).unwrap_err().0.contains("no parameter"));
        assert!(run(LIB, &[("count", ParamValue::Num(1.5))]).unwrap_err().0.contains("wrong type"));
    }

    #[test]
    fn seeded_random_is_repeatable() {
        let src = "command r \"R\" {\n seed(5)\n let m = mesh_new(\"M\")\n mesh_box(m, 0, 0, 0, 1, 1, 1)\n mesh_displace(m, 0.1)\n}";
        let a = run(src, &[]).unwrap();
        assert_eq!(a.digest(), run(src, &[]).unwrap().digest());
        let b = run(&src.replace("seed(5)", "seed(6)"), &[]).unwrap();
        assert_ne!(a.digest(), b.digest());
    }

    #[test]
    fn cancel_timeout_and_limits_stop_the_run() {
        let long =
            "command l \"L\" {\n for i in range(0, 100000) {\n  for j in range(0, 1000) { let z = i + j }\n }\n}";
        let lib = parse_library(long, "").unwrap();
        let t = CancelToken::new();
        t.cancel();
        let e =
            run_command(&lib.commands[0], &BTreeMap::new(), &Context::default(), &t, Limits::default()).unwrap_err().0;
        assert!(e.contains("cancelled") && e.starts_with("line "), "{e}");
        let limits = Limits { timeout: Duration::from_millis(50), ..Limits::default() };
        let start = Instant::now();
        let e = run_command(&lib.commands[0], &BTreeMap::new(), &Context::default(), &CancelToken::new(), limits)
            .unwrap_err()
            .0;
        assert!(e.contains("timed out"), "{e}");
        assert!(start.elapsed() < Duration::from_secs(1));
        let limits = Limits { max_steps: 1000, ..Limits::default() };
        let e = run_command(&lib.commands[0], &BTreeMap::new(), &Context::default(), &CancelToken::new(), limits)
            .unwrap_err()
            .0;
        assert!(e.contains("steps"), "{e}");
    }

    #[test]
    fn vertex_limit_is_enforced() {
        let src = "command big \"B\" {\n let m = mesh_new(\"M\")\n for i in range(0, 100) { mesh_box(m, 0, 0, 0, 1, 1, 1) }\n}";
        let lib = parse_library(src, "").unwrap();
        let limits = Limits { max_vertices: 1000, ..Limits::default() };
        let e = run_command(&lib.commands[0], &BTreeMap::new(), &Context::default(), &CancelToken::new(), limits)
            .unwrap_err()
            .0;
        assert!(e.contains("more than 1000 vertices"), "{e}");
    }
}
