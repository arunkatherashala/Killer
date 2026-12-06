// JIT compilation module
// Week 3: Runtime compilation and caching infrastructure

pub mod cache;
pub mod compiler;
pub mod loader;
pub mod signature;

// Re-export main types
pub use cache::JITCache;
pub use compiler::{CompileResult, RustCompiler};
pub use loader::{JITLoader, JITLoopFn, JITLoopWithParamFn, LoadError};
pub use signature::LoopSignature;
