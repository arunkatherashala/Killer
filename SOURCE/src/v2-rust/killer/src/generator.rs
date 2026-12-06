//! Lazy generators (coroutines).
//!
//! A function whose body contains `yield` starts with `Instruction::MakeGenerator`. Calling it
//! binds the arguments as usual, then `MakeGenerator` lifts the whole call frame (instruction
//! pointer, scope, local slots, operand stack, `try` handlers, closure captures) out of the VM
//! into a [`GenFrame`] stored here and returns `Value::Generator(id)` without running the body.
//!
//! `VirtualMachine::gen_resume` swaps the frame back in, runs until the next `Yield` (which saves
//! the frame again) or `Ret` (the generator is finished and removed). An id that is no longer
//! present therefore means "exhausted".

use crate::value::{Captures, Value};
use crate::vm::TryHandler;
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

/// Ids of generators whose last [`GenId`] handle was dropped, waiting for their manager to free the slot.
type DeadQueue = Rc<RefCell<Vec<String>>>;

struct GenToken {
    id: String,
    dead: DeadQueue,
}

impl Drop for GenToken {
    fn drop(&mut self) {
        // `try_borrow_mut`: a drop that happens while the manager is draining the queue cannot re-enter it
        if let Ok(mut q) = self.dead.try_borrow_mut() {
            q.push(std::mem::take(&mut self.id));
        }
    }
}

/// The value of a generator: its id plus a reference-counted token. When the last copy of the value is gone
/// (an abandoned, unfinished generator) the token tells the owning [`GeneratorManager`], which drops the suspended
/// frame at its next safe point, so a script that creates and drops generators does not accumulate frames.
#[derive(Clone)]
pub struct GenId(Rc<GenToken>);

impl GenId {
    /// A handle whose drop frees nothing (a copy that left the VM that owns the generator).
    pub fn detached_copy(&self) -> GenId {
        GenId(Rc::new(GenToken {
            id: self.0.id.clone(),
            dead: Rc::new(RefCell::new(Vec::new())),
        }))
    }
}

impl std::ops::Deref for GenId {
    type Target = str;
    fn deref(&self) -> &str {
        &self.0.id
    }
}

impl PartialEq for GenId {
    fn eq(&self, other: &Self) -> bool {
        self.0.id == other.0.id
    }
}

impl std::fmt::Debug for GenId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "GenId({})", self.0.id)
    }
}

/// A suspended generator call frame. `TryHandler` positions are stored relative to the frame's
/// bases (operand stack, scopes, locals) so the frame can be resumed at any VM depth.
pub struct GenFrame {
    /// The frame's scope plus any block scopes opened inside it.
    pub scopes: Vec<crate::vm::Scope>,
    pub locals: Vec<Value>,
    pub stack: Vec<Value>,
    pub(crate) handlers: Vec<TryHandler>,
    pub captured: Option<Captures>,
    /// Where execution continues (the instruction after the `Yield`, or after `MakeGenerator`).
    pub ip: usize,
}

/// A generator driven by Rust code instead of a bytecode frame (e.g. a streaming LLM reply).
pub trait NativeSource {
    /// The next value, `Ok(None)` when finished.
    fn next_value(&mut self) -> Result<Option<Value>, String>;
}

struct GenSlot {
    /// Set for native generators; `frame` is then always `None`.
    native: Option<Box<dyn NativeSource>>,
    /// `None` while the generator is running (a re-entrant `next` is an error).
    frame: Option<GenFrame>,
    /// A value produced early by `has_next`, handed out by the next `next`.
    peeked: Option<Value>,
}

/// What `take_frame` found.
pub enum Taken {
    Frame(GenFrame),
    /// Finished, or never existed.
    Exhausted,
    Running,
}

/// Owns every live generator of a VM.
pub struct GeneratorManager {
    slots: HashMap<String, GenSlot>,
    gen_counter: usize,
    dead: DeadQueue,
}

impl GeneratorManager {
    pub fn new() -> Self {
        Self {
            slots: HashMap::new(),
            gen_counter: 0,
            dead: Rc::new(RefCell::new(Vec::new())),
        }
    }

    /// The value for generator `id`: dropping its last copy frees the generator.
    pub fn handle(&self, id: String) -> GenId {
        GenId(Rc::new(GenToken {
            id,
            dead: Rc::clone(&self.dead),
        }))
    }

    /// Free the generators nobody holds any more (called whenever a new one is created).
    pub fn reap(&mut self) {
        let ids: Vec<String> = match self.dead.try_borrow_mut() {
            Ok(mut q) if !q.is_empty() => std::mem::take(&mut *q),
            _ => return,
        };
        for id in ids {
            // removed outside the queue borrow: dropping a frame can drop other generator handles
            self.slots.remove(&id);
        }
    }

    /// Register a new, not yet started generator.
    pub fn create(&mut self, frame: GenFrame) -> String {
        self.reap();
        let id = format!("gen_{}", self.gen_counter);
        self.gen_counter += 1;
        self.slots.insert(
            id.clone(),
            GenSlot {
                native: None,
                frame: Some(frame),
                peeked: None,
            },
        );
        id
    }

    /// Register a generator backed by a Rust [`NativeSource`].
    pub fn create_native(&mut self, src: Box<dyn NativeSource>) -> String {
        self.reap();
        let id = format!("gen_{}", self.gen_counter);
        self.gen_counter += 1;
        self.slots.insert(
            id.clone(),
            GenSlot {
                native: Some(src),
                frame: None,
                peeked: None,
            },
        );
        id
    }

    /// `Some(result)` when `id` is a native generator (it is forgotten once it ends or fails).
    pub fn native_next(&mut self, id: &str) -> Option<Result<Option<Value>, String>> {
        let slot = self.slots.get_mut(id)?;
        let src = slot.native.as_mut()?;
        let r = src.next_value();
        if !matches!(r, Ok(Some(_))) {
            self.slots.remove(id);
        }
        Some(r)
    }

    /// Drop a generator now (a native source releases its resources, e.g. kills curl).
    pub fn close(&mut self, id: &str) {
        self.slots.remove(id);
    }

    /// A value `has_next` already produced, if any.
    pub fn take_peeked(&mut self, id: &str) -> Option<Value> {
        self.slots.get_mut(id).and_then(|s| s.peeked.take())
    }

    pub fn set_peeked(&mut self, id: &str, value: Value) {
        if let Some(s) = self.slots.get_mut(id) {
            s.peeked = Some(value);
        }
    }

    pub fn has_peeked(&self, id: &str) -> bool {
        self.slots.get(id).map_or(false, |s| s.peeked.is_some())
    }

    /// Take the frame out to run it.
    pub fn take_frame(&mut self, id: &str) -> Taken {
        match self.slots.get_mut(id) {
            None => Taken::Exhausted,
            Some(slot) => match slot.frame.take() {
                Some(f) => Taken::Frame(f),
                None => Taken::Running,
            },
        }
    }

    /// Put a suspended frame back after a `Yield`.
    pub fn put_frame(&mut self, id: &str, frame: GenFrame) {
        if let Some(slot) = self.slots.get_mut(id) {
            slot.frame = Some(frame);
        }
    }

    /// The generator finished (or failed): forget it.
    pub fn finish(&mut self, id: &str) {
        self.slots.remove(id);
    }

    /// True while the generator exists and has not finished (it may still turn out to be empty).
    pub fn is_live(&self, id: &str) -> bool {
        self.slots.contains_key(id)
    }

    pub fn live_count(&self) -> usize {
        self.slots.len()
    }

    /// Number of generators still stored after freeing the abandoned ones (for tests and diagnostics).
    pub fn live_count_after_reap(&mut self) -> usize {
        self.reap();
        self.slots.len()
    }

    pub fn clear(&mut self) {
        self.slots.clear();
        // handles issued before this point keep pointing at the old queue, so a late drop can never free a new generator
        self.dead = Rc::new(RefCell::new(Vec::new()));
        self.gen_counter = 0;
    }
}

impl Default for GeneratorManager {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(ip: usize) -> GenFrame {
        GenFrame {
            scopes: vec![Default::default()],
            locals: vec![Value::Number(1.0)],
            stack: Vec::new(),
            handlers: Vec::new(),
            captured: None,
            ip,
        }
    }

    #[test]
    fn create_gives_distinct_ids() {
        let mut gm = GeneratorManager::new();
        let a = gm.create(frame(1));
        let b = gm.create(frame(2));
        assert_ne!(a, b);
        assert!(a.starts_with("gen_"));
        assert_eq!(gm.live_count(), 2);
        assert!(gm.is_live(&a));
    }

    #[test]
    fn take_and_put_frame_round_trip() {
        let mut gm = GeneratorManager::new();
        let id = gm.create(frame(7));
        match gm.take_frame(&id) {
            Taken::Frame(f) => {
                assert_eq!(f.ip, 7);
                // while taken, a second take is a re-entrant resume
                assert!(matches!(gm.take_frame(&id), Taken::Running));
                gm.put_frame(&id, GenFrame { ip: 9, ..f });
            }
            _ => panic!("expected a frame"),
        }
        match gm.take_frame(&id) {
            Taken::Frame(f) => assert_eq!(f.ip, 9),
            _ => panic!("expected a frame"),
        }
    }

    #[test]
    fn finished_or_unknown_is_exhausted() {
        let mut gm = GeneratorManager::new();
        let id = gm.create(frame(1));
        gm.finish(&id);
        assert!(!gm.is_live(&id));
        assert!(matches!(gm.take_frame(&id), Taken::Exhausted));
        assert!(matches!(gm.take_frame("gen_nope"), Taken::Exhausted));
    }

    #[test]
    fn peeked_value_is_handed_out_once() {
        let mut gm = GeneratorManager::new();
        let id = gm.create(frame(1));
        assert!(!gm.has_peeked(&id));
        gm.set_peeked(&id, Value::Number(5.0));
        assert!(gm.has_peeked(&id));
        assert_eq!(gm.take_peeked(&id), Some(Value::Number(5.0)));
        assert_eq!(gm.take_peeked(&id), None);
    }

    #[test]
    fn clear_resets_everything() {
        let mut gm = GeneratorManager::new();
        gm.create(frame(1));
        gm.clear();
        assert_eq!(gm.live_count(), 0);
        assert_eq!(gm.create(frame(1)), "gen_0");
    }

    #[test]
    fn dropping_the_last_handle_frees_the_generator() {
        let mut gm = GeneratorManager::new();
        let id = gm.create(frame(1));
        let h = gm.handle(id.clone());
        let h2 = h.clone();
        drop(h);
        assert_eq!(gm.live_count_after_reap(), 1, "a copy of the handle is still alive");
        drop(h2);
        assert_eq!(
            gm.live_count_after_reap(),
            0,
            "the last copy is gone: the suspended frame must be freed"
        );
        assert!(!gm.is_live(&id));
    }

    #[test]
    fn a_handle_from_before_clear_cannot_free_a_new_generator() {
        let mut gm = GeneratorManager::new();
        let first = gm.create(frame(1));
        let old = gm.handle(first);
        gm.clear();
        let fresh = gm.create(frame(2)); // reuses the id "gen_0"
        drop(old);
        assert_eq!(gm.live_count_after_reap(), 1);
        assert!(gm.is_live(&fresh));
    }
}
