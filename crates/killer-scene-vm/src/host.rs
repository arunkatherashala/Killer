//! Embedding hook: lets a program that hosts Killer (an editor, a build tool) add its own
//! functions and watch the run. Nothing here knows about the Studio.

use crate::{interpret, Result, Value};
use std::collections::HashMap;

/// Functions and run control supplied by the embedding program.
pub trait Host {
    /// Called for a function name the language does not know. `None` means "not mine".
    fn call(&mut self, name: &str, args: &[Value]) -> Option<Result<Value>>;
    /// Called at every loop iteration and every call. An error stops the script.
    fn tick(&mut self) -> Result<()> {
        Ok(())
    }
}

/// Runs `source` with `vars` already set and `host` answering unknown functions.
/// Line numbers in errors are those of `source`.
pub fn run_hosted(source: &str, vars: HashMap<String, Value>, host: Box<dyn Host>) -> Result<()> {
    interpret(source, "", None, false, vars, Some(host)).map(|_| ())
}
