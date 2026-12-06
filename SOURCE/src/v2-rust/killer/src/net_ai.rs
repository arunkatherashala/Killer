//! Network and AI building blocks: HTTP server (`http_serve`), HTTP client extras, dense vector
//! store, chunking/tokens, embeddings helpers and logging. This file only dispatches; the
//! implementations live in their own modules. Hooked like `lang_builtins`: `call` returns `None`
//! for names it does not own, and `is_builtin` lets the compiler emit `CallBuiltin` for them.

use crate::error::VmError;
use crate::value::Value;

pub fn is_builtin(name: &str) -> bool {
    crate::http_serve::NAMES.contains(&name)
        || crate::http_metrics::NAMES.contains(&name)
        || crate::llm_stream::NAMES.contains(&name)
        || crate::vm_profile::NAMES.contains(&name)
        || name == "http_request"
        || name == "csv_columns"
        || crate::iter_builtins::NAMES.contains(&name)
        || crate::fs_builtins::NAMES.contains(&name)
        || crate::vec_builtins::NAMES.contains(&name)
        || crate::rag_builtins::NAMES.contains(&name)
        || crate::embed_builtins::NAMES.contains(&name)
        || crate::ai_cache::NAMES.contains(&name)
        || crate::log_builtins::NAMES.contains(&name)
        || crate::stdio_builtins::NAMES.contains(&name)
}

pub fn call(name: &str, args: &[Value]) -> Option<Result<Value, VmError>> {
    if let Some(r) = crate::iter_builtins::call(name, args) {
        return Some(r);
    }
    if let Some(r) = crate::fs_builtins::call(name, args) {
        return Some(r);
    }
    if name == "csv_columns" {
        return Some(crate::csv_builtins::csv_columns(args));
    }
    if name == "http_request" {
        return Some(crate::http_req::builtin_http_request(args));
    }
    crate::http_serve::call(name, args)
        .or_else(|| crate::http_metrics::call(name, args))
        .or_else(|| crate::vec_builtins::call(name, args))
        .or_else(|| crate::rag_builtins::call(name, args))
        .or_else(|| crate::embed_builtins::call(name, args))
        .or_else(|| crate::ai_cache::call(name, args))
        .or_else(|| crate::log_builtins::call(name, args))
        .or_else(|| crate::stdio_builtins::call(name, args))
}
