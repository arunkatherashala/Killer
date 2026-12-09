//! Purity analysis and bounded automatic memoization (speed plan B1, see docs/PURITY_RULES.md).
//!
//! [`analyze`] decides, from the final bytecode of a program, which functions are pure: their
//! result depends only on their arguments and they change nothing outside their own frame. Every
//! rule errs on the side of "impure"; an instruction this module does not know is impure.
//! [`assign_memo`] then picks the pure functions whose results get cached (`Program::memo`), and
//! [`MemoState`] is the cache a VM keeps for them (one per VM, so one per thread).
//!
//! The analysis is on bytecode, so it sees exactly what runs: a static `Call` always enters the same
//! code (a rebound global name compiles to a named `Load` plus `CallDynamic`, which is impure here),
//! every named variable access is impure, and so is every builtin not in [`PURE_BUILTINS`].

use crate::bytecode::{Instruction, Program};
use crate::fast_hash::{FastMap, FastSet};
use crate::value::Value;

/// Builtins that return a value computed only from their arguments and touch nothing else
/// (arithmetic, math, conversions, string and list functions that build new values). In-place list
/// functions (`push`, `pop`, `insert`, `sort`, `reverse`) are on the list too: inside a cached call
/// every list is one the call built itself (arguments are scalars), so they only change local values.
/// Anything not listed is impure, including every builtin added later that nobody classified.
pub use crate::compiler::PURE_BUILTINS;

/// Method names that may be called on a value inside a pure function. In a cached call no object of
/// a user class can exist (arguments are scalars and no pure instruction creates one), so these only
/// reach the built-in string, list and dict methods.
const PURE_METHODS: &[&str] = &[
    "upper",
    "lower",
    "trim",
    "strip",
    "lstrip",
    "rstrip",
    "split",
    "join",
    "replace",
    "contains",
    "starts_with",
    "ends_with",
    "startsWith",
    "endsWith",
    "len",
    "length",
    "size",
    "index_of",
    "indexOf",
    "find",
    "rfind",
    "slice",
    "substring",
    "substr",
    "charAt",
    "keys",
    "values",
    "push",
    "append",
    "pop",
    "get",
    "has",
    "includes",
    "reverse",
    "count",
    "repeat",
    "isdigit",
    "isalpha",
    "isalnum",
    "isspace",
    "isupper",
    "islower",
    "capitalize",
    "title",
];

/// Largest body (reachable instructions) the analysis looks at; bigger functions are impure.
const MAX_BODY: usize = 50_000;
/// Arguments a cache key holds; functions with more parameters are never cached.
pub const MAX_KEY: usize = 4;

/// What the compiler was told about a function (`@memo` / `@nomemo` before `fn`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Annotation {
    Memo,
    NoMemo,
}

/// A function whose results are cached (`Program::memo`, keyed by its first instruction).
#[derive(Clone, Debug)]
pub struct MemoSpec {
    /// Index of its cache in [`MemoState`].
    pub id: u32,
    pub arity: usize,
    /// `@memo`: always cached; automatic ones may be switched off when the hit rate is low.
    pub explicit: bool,
    pub name: String,
}

/// The verdict for one function.
#[derive(Clone, Debug)]
pub struct FnReport {
    pub start: usize,
    pub name: String,
    pub arity: usize,
    /// `None`: pure. `Some(reason)`: impure, and why.
    pub impure: Option<String>,
    /// Static calls to itself in its body.
    pub self_calls: usize,
    pub annotation: Option<Annotation>,
    /// Its results are cached (with the current settings).
    pub memo: bool,
    /// Why a pure function is not cached.
    pub why_not: Option<String>,
}

/// `KILLER_MEMO=0` turns caching off for the whole process.
pub fn memo_enabled() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| {
        !matches!(
            std::env::var("KILLER_MEMO").as_deref(),
            Ok("0") | Ok("off") | Ok("false")
        )
    })
}

fn builtin_name(id: u16) -> Option<&'static str> {
    crate::builtin::BUILTIN_ID_TABLE
        .iter()
        .find(|(_, i)| *i == id)
        .map(|(n, _)| *n)
}

fn short(i: &Instruction) -> String {
    let s = format!("{i:?}");
    let end = s.find([' ', '(', '{']).unwrap_or(s.len());
    s[..end].to_string()
}

/// What one body does: the first impure thing found, its static callees and its self-calls.
struct Body {
    impure: Option<String>,
    callees: Vec<usize>,
    self_calls: usize,
}

/// Names bound in the call's own scopes at one instruction (outermost block first): a `for` variable
/// or a `StoreLocal`. A named read is pure only when the name is bound on every path to it.
type Scopes = Vec<Vec<String>>;

/// Walk every instruction reachable from `start` (following jumps, ending at `Ret` / `Throw`).
fn scan_body(code: &[Instruction], start: usize, closures: &FastSet<usize>) -> Body {
    let mut states: FastMap<usize, Scopes> = FastMap::default();
    let mut steps = 0usize;
    let mut work: Vec<(usize, Scopes)> = vec![(start, vec![Vec::new()])];
    let mut callees: Vec<usize> = Vec::new();
    let mut self_sites: FastSet<usize> = FastSet::default();
    let fail = |why: String| Body {
        impure: Some(why),
        callees: Vec::new(),
        self_calls: 0,
    };
    while let Some((ip, incoming)) = work.pop() {
        steps += 1;
        if steps > 4 * MAX_BODY {
            return fail("body too large to analyze".into());
        }
        // join: a name stays bound only if it is bound on every incoming path
        let mut st = match states.get(&ip) {
            None => incoming,
            Some(prev) => {
                if prev.len() != incoming.len() {
                    return fail("block scopes do not match across paths".into());
                }
                let joined: Scopes = prev
                    .iter()
                    .zip(incoming.iter())
                    .map(|(a, b)| a.iter().filter(|n| b.contains(n)).cloned().collect())
                    .collect();
                if &joined == prev {
                    continue;
                }
                joined
            }
        };
        states.insert(ip, st.clone());
        let Some(ins) = code.get(ip) else {
            return fail("control flow leaves the program".into());
        };
        use Instruction as I;
        let mut next = true;
        match ins {
            I::ConstStr(_) | I::ConstNum(_) | I::ConstBool(_) | I::ConstNull | I::ConstBigInt(_) => {}
            // a look-ahead shortcut: also the plain `ConstStr`, and the statement it stands for follows
            I::SlotFieldUpdate(_) | I::NullRet => {}
            I::LoadSlot(_)
            | I::StoreSlot(_)
            | I::AppendSlot(_)
            | I::AddSlotConst(..)
            | I::SubSlotConst(..)
            | I::LtSlotConst(..)
            | I::GtSlotConst(..)
            | I::GeSlotConst(..)
            | I::LeSlotConst(..)
            | I::EqSlotConst(..)
            | I::PrefixStrSlot { .. }
            | I::SlotStrSuffix { .. }
            | I::PrefixSlotSuffix { .. }
            | I::IndexWriteSlot(_)
            | I::LoadSlotField { .. }
            | I::SlotFieldRet { .. }
            | I::LoadSlotIndexStr { .. }
            | I::LoadSlotConstOp { .. } => {}
            I::Add
            | I::Sub
            | I::Mul
            | I::Div
            | I::IntDiv
            | I::Mod
            | I::And
            | I::Or
            | I::Not
            | I::Eq
            | I::Ne
            | I::Gt
            | I::Ge
            | I::Lt
            | I::Le
            | I::NullCoalesce
            | I::Pop
            | I::Nop
            | I::BuildArray(_)
            | I::BuildDict(_)
            | I::IndexRead
            | I::GetField(_) => {}
            I::Jump(t) => {
                work.push((*t, st.clone()));
                next = false;
            }
            I::JumpIfFalse(t) | I::AndShort(t) | I::OrShort(t) | I::CoalesceShort(t) => work.push((*t, st.clone())),
            I::Ret | I::Throw | I::Raise => next = false,
            I::Call { target, .. } | I::TailCall { target, .. } => {
                if closures.contains(target) {
                    return fail("calls a closure".into());
                }
                if *target == start {
                    self_sites.insert(ip); // a site may be visited more than once
                }
                callees.push(*target);
            }
            I::CallBuiltin(name, _) => {
                if !PURE_BUILTINS.contains(&name.as_str()) {
                    return fail(format!("calls builtin `{name}`"));
                }
            }
            I::CallBuiltinId(id, _) => match builtin_name(*id) {
                Some(name) if PURE_BUILTINS.contains(&name) => {}
                Some(name) => return fail(format!("calls builtin `{name}`")),
                None => return fail(format!("calls builtin #{id}")),
            },
            I::CallMethodDynamic { method_name, .. } => {
                if !PURE_METHODS.contains(&method_name.as_str()) {
                    return fail(format!("calls method `.{method_name}()` on a value it may not own"));
                }
            }
            I::Load(n) | I::LoadField { name: n, .. } | I::LoadIndexStr { name: n, .. } => {
                if !st.iter().any(|scope| scope.contains(n)) {
                    return fail(format!("reads variable `{n}` by name (global, captured or rebindable)"));
                }
            }
            I::StoreLocal(n) => {
                if n == "args" || n == "this" {
                    return fail(format!("writes `{n}`"));
                }
                if let Some(top) = st.last_mut() {
                    if !top.contains(n) {
                        top.push(n.clone());
                    }
                }
            }
            I::Store(n) | I::IndexWrite(n) | I::BoxVar(n) => {
                return fail(format!("writes variable `{n}` by name"));
            }
            I::LoadOrBuiltin { name, .. } => return fail(format!("uses `{name}` as a value")),
            I::ConstFunc { .. } => return fail("creates a closure".into()),
            I::CallDynamic { .. } => return fail("calls a function value (callee not known statically)".into()),
            I::CallMethod { .. } | I::CallSuper { .. } | I::OptionalChain { .. } => {
                return fail("calls a method".into())
            }
            I::NewObject(_) | I::NewObjectN(..) | I::DefineClass { .. } => return fail("creates an object".into()),
            I::Print | I::PrintMultiple(_) => return fail("prints".into()),
            I::SpawnTask | I::SpawnCall { .. } | I::SpawnCallDirect { .. } | I::AwaitTask => {
                return fail("spawns or awaits a task".into())
            }
            I::Yield | I::MakeGenerator => return fail("is a generator".into()),
            I::TryEnter { .. }
            | I::TryBegin { .. }
            | I::TryExit
            | I::TryEnd
            | I::CatchEnter { .. }
            | I::FinallyEnter => return fail("uses try/catch".into()),
            I::ForNext { var, body, exit, .. } => {
                // `for x in list` / `for i in range(..)`: binds `var` locally, then the body
                let mut inner = st.clone();
                if let Some(top) = inner.last_mut() {
                    if !top.contains(var) {
                        top.push(var.clone());
                    }
                }
                work.push((*body, inner));
                work.push((*exit, st.clone()));
                next = false;
            }
            I::RangeInit { .. } => {}
            I::EnterScope => st.push(Vec::new()),
            I::ExitScope => {
                if st.len() < 2 {
                    return fail("leaves a scope it did not enter".into());
                }
                st.pop();
            }
            I::DebugLine(_) => return fail("debugger checkpoint".into()),
            I::Halt => return fail("reaches the end of the program".into()),
            other => return fail(format!("uses `{}`", short(other))),
        }
        if next {
            work.push((ip + 1, st));
        }
    }
    callees.sort_unstable();
    callees.dedup();
    Body {
        impure: None,
        callees,
        self_calls: self_sites.len(),
    }
}

/// Function name for reports (`function_names`, else `fn@START`).
fn name_of(program: &Program, start: usize) -> String {
    program
        .function_names
        .get(&start)
        .cloned()
        .unwrap_or_else(|| format!("fn@{start}"))
}

/// The purity verdict of every function of `program` (sorted by start), plus whether its results are
/// cached under the current settings (`Program::memo_marks` holds the `@memo` / `@nomemo` marks).
pub fn analyze(program: &Program) -> Vec<FnReport> {
    let code = &program.instructions;
    let annotations = &program.memo_marks;
    // bodies of closures (functions with captures) and methods are never cached; a static call
    // into one is impure
    let mut closures: FastSet<usize> = FastSet::default();
    for i in code {
        if let Instruction::ConstFunc {
            bytecode_start,
            captured_names,
            ..
        } = i
        {
            if !captured_names.is_empty() {
                closures.insert(*bytecode_start);
            }
        }
    }
    let methods: FastSet<usize> = program.method_bytecode.values().copied().collect();
    let mut starts: Vec<usize> = program.function_arities.keys().copied().collect();
    starts.sort_unstable();

    let mut bodies: FastMap<usize, Body> = FastMap::default();
    for &s in &starts {
        let body = if methods.contains(&s) || program.this_in_slot(s) {
            Body {
                impure: Some("is a method (its receiver is outside state)".into()),
                callees: Vec::new(),
                self_calls: 0,
            }
        } else if closures.contains(&s) {
            Body {
                impure: Some("is a closure (reads captured variables)".into()),
                callees: Vec::new(),
                self_calls: 0,
            }
        } else {
            scan_body(code, s, &closures)
        };
        bodies.insert(s, body);
    }

    // greatest fixpoint: assume every locally clean function pure (so recursion, also mutual,
    // passes), then drop any that calls a function outside the set until nothing changes
    let mut pure: FastSet<usize> = starts.iter().copied().filter(|s| bodies[s].impure.is_none()).collect();
    loop {
        let mut dropped: Vec<(usize, String)> = Vec::new();
        for &s in &starts {
            if !pure.contains(&s) {
                continue;
            }
            if let Some(&c) = bodies[&s].callees.iter().find(|c| !pure.contains(c)) {
                let why = if bodies.contains_key(&c) {
                    format!("calls impure function `{}`", name_of(program, c))
                } else {
                    format!("calls unknown code at {c}")
                };
                dropped.push((s, why));
            }
        }
        if dropped.is_empty() {
            break;
        }
        for (s, why) in dropped {
            pure.remove(&s);
            if let Some(b) = bodies.get_mut(&s) {
                b.impure = Some(why);
            }
        }
    }

    let enabled = memo_enabled();
    starts
        .iter()
        .map(|&s| {
            let b = &bodies[&s];
            let arity = program.function_arities.get(&s).copied().unwrap_or(0);
            let annotation = annotations.get(&s).copied();
            let mut why_not = None;
            let memo = if b.impure.is_some() {
                false
            } else if annotation == Some(Annotation::NoMemo) {
                why_not = Some("@nomemo".to_string());
                false
            } else if arity > MAX_KEY {
                why_not = Some(format!("more than {MAX_KEY} parameters"));
                false
            } else if !program.param_slots {
                why_not = Some("program does not pass parameters in slots".to_string());
                false
            } else if annotation != Some(Annotation::Memo) && b.self_calls < 2 {
                why_not = Some("not tree-recursive (fewer than 2 self-calls); add @memo to cache it".to_string());
                false
            } else if !enabled {
                why_not = Some("KILLER_MEMO=0".to_string());
                false
            } else {
                true
            };
            FnReport {
                start: s,
                name: name_of(program, s),
                arity,
                impure: b.impure.clone(),
                self_calls: b.self_calls,
                annotation,
                memo,
                why_not,
            }
        })
        .collect()
}

/// Fill `program.memo` with the functions whose results are cached.
pub fn assign_memo(program: &mut Program) {
    program.memo = Default::default();
    if !memo_enabled() || program.function_arities.is_empty() {
        return;
    }
    let reports = analyze(program);
    for (id, r) in reports.into_iter().filter(|r| r.memo).enumerate() {
        program.memo.insert(
            r.start,
            MemoSpec {
                id: id as u32,
                arity: r.arity,
                explicit: r.annotation == Some(Annotation::Memo),
                name: r.name,
            },
        );
    }
}

/// The text `killer --explain-purity` prints: one line per function, with the reason for every
/// impure verdict and for every pure function that is not cached.
pub fn explain(program: &Program) -> String {
    let mut out = String::new();
    let reports = analyze(program);
    for r in &reports {
        if r.name.starts_with("__") {
            continue; // compiler-made wrappers
        }
        let ann = match r.annotation {
            Some(Annotation::Memo) => " @memo",
            Some(Annotation::NoMemo) => " @nomemo",
            None => "",
        };
        let line = match (&r.impure, r.memo, &r.why_not) {
            (Some(why), _, _) => format!("{}/{}{}: impure: {}", r.name, r.arity, ann, why),
            (None, true, _) => format!("{}/{}{}: pure, memoized", r.name, r.arity, ann),
            (None, false, Some(why)) => format!("{}/{}{}: pure, not memoized: {}", r.name, r.arity, ann, why),
            (None, false, None) => format!("{}/{}{}: pure", r.name, r.arity, ann),
        };
        out.push_str(&line);
        out.push('\n');
    }
    out
}

// ------------------------------------------------------------------------------------- the cache

use crate::value::KStr;
use std::rc::Rc;
use std::sync::atomic::{AtomicUsize, Ordering};

/// One argument of a cache key: an immutable scalar. Numbers by bit pattern (`0.0` and `-0.0` differ).
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
enum KeyPart {
    Null,
    Num(u64),
    Int(i64),
    Bool(bool),
    Str(KStr),
    Big(Rc<crate::bigint::BigInt>),
}

/// The arguments of one call, padded with `Null` up to [`MAX_KEY`] (a missing argument is bound as
/// `null`, so padding cannot merge two calls that behave differently).
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct MemoKey([KeyPart; MAX_KEY]);

impl MemoKey {
    /// The key of a call with `args` to a function of `arity` parameters, or `None` when an argument
    /// is not an immutable scalar (or is NaN).
    pub fn of(args: &[Value], arity: usize) -> Option<MemoKey> {
        let mut parts: [KeyPart; MAX_KEY] = [KeyPart::Null, KeyPart::Null, KeyPart::Null, KeyPart::Null];
        if arity > MAX_KEY {
            return None;
        }
        for (i, part) in parts.iter_mut().enumerate().take(arity) {
            *part = match args.get(i) {
                None | Some(Value::Null) => KeyPart::Null,
                Some(Value::Number(n)) if n.is_nan() => return None,
                Some(Value::Number(n)) => KeyPart::Num(n.to_bits()),
                Some(Value::Integer(n)) => KeyPart::Int(*n),
                Some(Value::Bool(b)) => KeyPart::Bool(*b),
                Some(Value::Str(s)) => KeyPart::Str(s.clone()),
                Some(Value::BigInt(b)) => KeyPart::Big(b.clone()),
                Some(_) => return None,
            };
        }
        Some(MemoKey(parts))
    }

    /// Estimated bytes of one cache entry with this key (the budget counts keys plus a fixed cost).
    fn cost(&self) -> usize {
        let extra: usize = self
            .0
            .iter()
            .map(|p| match p {
                KeyPart::Str(s) => s.len(),
                KeyPart::Big(b) => b.to_string().len() / 2 + 16,
                _ => 0,
            })
            .sum();
        ENTRY_COST + extra
    }
}

/// A result that may be cached: immutable scalars only (a returned list could be mutated by the
/// caller and would then change the cached value).
fn cacheable_result(v: &Value) -> bool {
    matches!(
        v,
        Value::Null | Value::Number(_) | Value::Integer(_) | Value::Bool(_) | Value::Str(_) | Value::BigInt(_)
    )
}

/// Fixed bytes counted per entry (key array, value, two hash-table slots).
const ENTRY_COST: usize = 2 * std::mem::size_of::<MemoKey>() + 2 * std::mem::size_of::<Value>();
/// An automatic cache is switched off after this many lookups when fewer than 1 in
/// [`MIN_HIT_RATIO`] hit (it would only cost time).
const SAMPLE: u64 = 4096;
const MIN_HIT_RATIO: u64 = 8;

/// Bytes held by every memo cache of the process (all threads).
static MEMO_BYTES: AtomicUsize = AtomicUsize::new(0);

/// `KILLER_MEMO_MAX_MB` (default 64): byte budget of all caches together.
fn budget_bytes() -> usize {
    static B: std::sync::OnceLock<usize> = std::sync::OnceLock::new();
    *B.get_or_init(|| {
        std::env::var("KILLER_MEMO_MAX_MB")
            .ok()
            .and_then(|v| v.trim().parse::<usize>().ok())
            .unwrap_or(64)
            .saturating_mul(1 << 20)
    })
}

/// `KILLER_MEMO_MAX_ENTRIES` (default 100,000): entries one function's cache keeps.
pub fn max_entries() -> usize {
    static N: std::sync::OnceLock<usize> = std::sync::OnceLock::new();
    *N.get_or_init(|| {
        std::env::var("KILLER_MEMO_MAX_ENTRIES")
            .ok()
            .and_then(|v| v.trim().parse::<usize>().ok())
            .unwrap_or(100_000)
            .max(2)
    })
}

/// Bytes all memo caches of the process hold now.
pub fn bytes_in_use() -> usize {
    MEMO_BYTES.load(Ordering::Relaxed)
}

/// One function's cache: two generations (an approximate LRU in O(1)). New entries go to `young`;
/// when `young` holds half the cap it becomes `old` and the previous `old` is dropped, so the
/// cache never holds more than the cap. A hit in `old` moves the entry back to `young`.
#[derive(Default)]
struct FnCache {
    young: FastMap<MemoKey, Value>,
    old: FastMap<MemoKey, Value>,
    young_bytes: usize,
    old_bytes: usize,
    hits: u64,
    misses: u64,
    lookups: u64,
    /// Switched off (low hit rate): calls behave as if the function were not cached.
    off: bool,
}

impl FnCache {
    fn drop_old(&mut self) {
        MEMO_BYTES.fetch_sub(self.old_bytes, Ordering::Relaxed);
        self.old_bytes = 0;
        self.old = FastMap::default();
    }

    fn clear(&mut self) {
        self.drop_old();
        MEMO_BYTES.fetch_sub(self.young_bytes, Ordering::Relaxed);
        self.young_bytes = 0;
        self.young = FastMap::default();
    }

    fn insert(&mut self, key: MemoKey, value: Value) {
        let cost = key.cost();
        if self.young.len() >= max_entries() / 2 {
            self.drop_old();
            self.old = std::mem::take(&mut self.young);
            self.old_bytes = std::mem::take(&mut self.young_bytes);
        }
        if MEMO_BYTES.load(Ordering::Relaxed) + cost > budget_bytes() {
            self.drop_old();
            if MEMO_BYTES.load(Ordering::Relaxed) + cost > budget_bytes() {
                return; // over the process budget: run uncached
            }
        }
        if self.young.insert(key, value).is_none() {
            self.young_bytes += cost;
            MEMO_BYTES.fetch_add(cost, Ordering::Relaxed);
        }
    }

    fn entries(&self) -> usize {
        self.young.len() + self.old.len()
    }
}

/// What a call to a cached function does.
pub enum Lookup {
    /// The cached result.
    Hit(Value),
    /// Not cached yet: run the body, then [`MemoState::finish`] stores the result under this key.
    Miss(MemoKey),
    /// Run the call as if the function were not cached (an argument is not a scalar, or the cache
    /// is off).
    Skip,
    /// The automatic cache was just switched off for a low hit rate (the caller may let the
    /// function JIT compile it again); run uncached.
    TurnedOff,
}

/// The memo caches of one VM (so of one thread: a VM never crosses threads). Created on the first
/// cached call; reset when the VM runs a different program.
#[derive(Default)]
pub struct MemoState {
    uid: u64,
    fns: Vec<FnCache>,
    /// Calls being computed: (call depth of their frame, cache id, key).
    pending: Vec<(usize, u32, MemoKey)>,
}

impl Drop for MemoState {
    fn drop(&mut self) {
        for f in &mut self.fns {
            f.clear();
        }
    }
}

impl MemoState {
    /// Forget everything (a new run, or a pooled VM taking a new task).
    pub fn reset(&mut self) {
        for f in &mut self.fns {
            f.clear();
        }
        self.fns.clear();
        self.pending.clear();
        self.uid = 0;
    }

    /// Look up a call of `spec` with `args` in `program`.
    pub fn lookup(&mut self, program: &Program, spec: &MemoSpec, args: &[Value]) -> Lookup {
        if self.uid != program.memo_uid {
            self.reset();
            self.uid = program.memo_uid;
        }
        let id = spec.id as usize;
        if self.fns.len() <= id {
            self.fns.resize_with(program.memo.len().max(id + 1), FnCache::default);
        }
        let f = &mut self.fns[id];
        if f.off {
            return Lookup::Skip;
        }
        let Some(key) = MemoKey::of(args, spec.arity) else {
            return Lookup::Skip;
        };
        f.lookups += 1;
        if let Some(v) = f.young.get(&key) {
            f.hits += 1;
            return Lookup::Hit(v.clone());
        }
        if let Some(v) = f.old.remove(&key) {
            f.hits += 1;
            let cost = key.cost();
            f.old_bytes = f.old_bytes.saturating_sub(cost);
            MEMO_BYTES.fetch_sub(cost, Ordering::Relaxed);
            f.insert(key, v.clone());
            return Lookup::Hit(v);
        }
        f.misses += 1;
        if !spec.explicit && f.lookups.is_multiple_of(SAMPLE) && f.hits * MIN_HIT_RATIO < f.lookups {
            f.off = true;
            f.clear();
            return Lookup::TurnedOff;
        }
        Lookup::Miss(key)
    }

    /// A missed call enters its frame at call depth `depth`.
    pub fn begin(&mut self, depth: usize, id: u32, key: MemoKey) {
        // entries at this depth or deeper belong to frames an error unwound
        while self.pending.last().is_some_and(|p| p.0 >= depth) {
            self.pending.pop();
        }
        self.pending.push((depth, id, key));
    }

    /// The frame at call depth `depth` of a missed call returns `result`.
    pub fn finish(&mut self, depth: usize, result: &Value) {
        while self.pending.last().is_some_and(|p| p.0 > depth) {
            self.pending.pop();
        }
        if self.pending.last().is_some_and(|p| p.0 == depth) {
            let Some((_, id, key)) = self.pending.pop() else {
                return;
            };
            if cacheable_result(result) {
                if let Some(f) = self.fns.get_mut(id as usize) {
                    if !f.off {
                        f.insert(key, result.clone());
                    }
                }
            }
        }
    }

    /// (hits, misses, entries) of cache `id`, or of all caches for `None`.
    pub fn stats(&self, id: Option<u32>) -> (u64, u64, usize) {
        let mut t = (0, 0, 0);
        for (i, f) in self.fns.iter().enumerate() {
            if id.is_none_or(|id| id as usize == i) {
                t.0 += f.hits;
                t.1 += f.misses;
                t.2 += f.entries();
            }
        }
        t
    }

    /// These caches belong to `program` (so the counters are its counters).
    pub fn uid_matches(&self, program: &Program) -> bool {
        self.uid == program.memo_uid
    }

    /// Cache `id` was switched off for a low hit rate.
    pub fn is_off(&self, id: u32) -> bool {
        self.fns.get(id as usize).is_some_and(|f| f.off)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn verdict_of_builtin_call(ins: Instruction) -> Option<String> {
        let code = vec![ins, Instruction::Ret];
        scan_body(&code, 0, &FastSet::default()).impure
    }

    /// Allowlist default: every builtin the compiler knows is either on `PURE_BUILTINS` or makes its
    /// caller impure, both by name and by id, so a builtin added later is never pure by accident.
    #[test]
    fn every_builtin_is_pure_only_when_allowlisted() {
        for name in crate::compiler::BUILTINS {
            let v = verdict_of_builtin_call(Instruction::CallBuiltin(name.to_string(), 1));
            assert_eq!(v.is_none(), PURE_BUILTINS.contains(name), "builtin `{name}`: {v:?}");
        }
        for (name, id) in crate::builtin::BUILTIN_ID_TABLE {
            let v = verdict_of_builtin_call(Instruction::CallBuiltinId(*id, 1));
            // an id may be shared by aliases; the first name decides, and it must be allowlisted to pass
            let first = builtin_name(*id).unwrap_or(name);
            assert_eq!(
                v.is_none(),
                PURE_BUILTINS.contains(&first),
                "builtin #{id} `{first}`: {v:?}"
            );
        }
        // an unknown name or id is impure
        assert!(verdict_of_builtin_call(Instruction::CallBuiltin("not_a_builtin_yet".into(), 0)).is_some());
        assert!(verdict_of_builtin_call(Instruction::CallBuiltinId(60_000, 0)).is_some());
        // no typo on the allowlist: each entry is a real builtin
        for name in PURE_BUILTINS {
            assert!(crate::compiler::BUILTINS.contains(name), "`{name}` is not a builtin");
        }
        for bad in [
            "print", "println", "random", "time_ms", "readFile", "env_get", "eval", "http_get", "sleep",
        ] {
            assert!(!PURE_BUILTINS.contains(&bad), "`{bad}` must not be pure");
        }
    }

    #[test]
    fn keys_distinguish_scalars_and_skip_containers() {
        let k = |v: Value| MemoKey::of(&[v], 1);
        assert_ne!(k(Value::Number(0.0)), k(Value::Number(-0.0)));
        assert_ne!(k(Value::Number(1.0)), k(Value::Bool(true)));
        assert_ne!(k(Value::Number(0.0)), k(Value::Null));
        assert!(k(Value::Number(f64::NAN)).is_none());
        assert!(k(Value::from(vec![Value::Number(1.0)])).is_none());
        assert_eq!(MemoKey::of(&[], 1), k(Value::Null)); // a missing argument is bound as null
        assert!(MemoKey::of(&[], MAX_KEY + 1).is_none());
    }
}
