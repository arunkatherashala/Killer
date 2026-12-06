//! `llm_complete(opts, prompt)`: one non-streaming chat completion through the options dict that
//! `llm_stream` uses (`provider`, `model`, `base_url`, `key` / `key_env` / `api_key`, `system`,
//! `max_tokens`, `temperature`, `timeout`, `retries`, `insecure`, `allow_http`), returning the reply
//! text. `prompt` is a string or an array of `{role, content}` dicts.
//!
//! `cache: true` stores the reply in the AI disk cache (src/ai_cache.rs) keyed by the exact
//! request body, so any change to the messages or a sampling parameter is a miss; without it a
//! completion is cached only under `KILLER_AI_CACHE=all`. Errors are never cached.
//! `provider: "mock"` answers `reply`, else "Mock reply to: <last message>", with no network.

use crate::ai_cache::{self, KeyBuilder, Kind};
use crate::error::VmError;
use crate::llm_stream::{build_plan_with, messages_of, Wire};
use crate::value::{SharedDict, Value};

fn opt_str(d: &SharedDict, k: &str) -> Option<String> {
    match d.get(k) {
        Some(Value::Str(s)) if !s.is_empty() => Some(s.into_string()),
        _ => None,
    }
}

fn get(v: &Value, k: &str) -> Option<Value> {
    match v {
        Value::Dict(d) => d.get(k),
        _ => None,
    }
}

fn provider_error(v: &Value) -> Option<String> {
    let e = get(v, "error")?;
    Some(match &e {
        Value::Str(s) => s.to_string(),
        other => match get(other, "message") {
            Some(Value::Str(m)) => m.to_string(),
            _ => "unknown provider error".to_string(),
        },
    })
}

/// The reply text of a non-streaming OpenAI-compatible, Anthropic or Ollama response.
pub fn parse_reply(wire: Wire, body: &str) -> Result<String, String> {
    let v = crate::json_lang::parse(body.trim()).map_err(|e| format!("invalid JSON response: {}", e))?;
    if let Some(e) = provider_error(&v) {
        return Err(format!("provider error: {}", e));
    }
    let text = match wire {
        Wire::OpenAi => match get(&v, "choices") {
            Some(Value::Array(a)) => a
                .get(0)
                .and_then(|c| get(&c, "message"))
                .and_then(|m| get(&m, "content")),
            _ => None,
        },
        Wire::Anthropic => match get(&v, "content") {
            Some(Value::Array(a)) => {
                let parts: Vec<String> = a
                    .to_vec()
                    .iter()
                    .filter(|b| matches!(get(b, "type"), Some(Value::Str(t)) if t.as_str() == "text"))
                    .filter_map(|b| match get(b, "text") {
                        Some(Value::Str(s)) => Some(s.to_string()),
                        _ => None,
                    })
                    .collect();
                (!parts.is_empty()).then(|| Value::Str(parts.concat().into()))
            }
            _ => None,
        },
        Wire::Ollama => get(&v, "message").and_then(|m| get(&m, "content")),
    };
    match text {
        Some(Value::Str(s)) => Ok(s.to_string()),
        _ => Err("response has no reply text".to_string()),
    }
}

fn complete(opts: &SharedDict, prompt: &Value) -> Result<String, String> {
    let messages = messages_of(prompt)?;
    let provider = opt_str(opts, "provider")
        .unwrap_or_else(|| "openai".to_string())
        .to_lowercase();
    if provider == "mock" {
        return Ok(opt_str(opts, "reply")
            .unwrap_or_else(|| format!("Mock reply to: {}", messages.last().map(|m| m.1.as_str()).unwrap_or(""))));
    }
    crate::security::require_network().map_err(|e| e.to_string())?;
    let mut plan = build_plan_with(opts, &messages, false)?;
    plan.spec.retries = match opts.get("retries") {
        Some(Value::Number(n)) => n.clamp(0.0, 10.0) as u32,
        Some(Value::Integer(i)) => i.clamp(0, 10) as u32,
        _ => 0,
    };
    let key = if ai_cache::complete_enabled(ai_cache::opt_cache(opts)) {
        let model = opt_str(opts, "model").unwrap_or_default();
        let body = plan.spec.body.clone().unwrap_or_default();
        let provider = if provider == "compat" {
            "openai_compatible"
        } else {
            provider.as_str()
        };
        Some(
            KeyBuilder::new(Kind::Complete, provider, &plan.spec.url, &model)
                .field("body", body.as_bytes())
                .finish(),
        )
    } else {
        None
    };
    if let Some(k) = &key {
        if let Some(text) = ai_cache::get(k).and_then(|p| String::from_utf8(p).ok()) {
            return Ok(text);
        }
    }
    let resp = crate::http_req::exec(&plan.spec)?;
    if !(200..300).contains(&resp.status) {
        let snippet: String = resp.body.chars().take(200).collect();
        return Err(format!("HTTP {}: {}", resp.status, snippet));
    }
    let text = parse_reply(plan.wire, &resp.body)?;
    if let Some(k) = &key {
        ai_cache::put(k, text.as_bytes());
    }
    Ok(text)
}

/// `llm_complete(opts, prompt)`; `None` for the legacy 4-argument form.
pub fn llm_complete_opts(args: &[Value]) -> Option<Result<Value, VmError>> {
    match args {
        [Value::Dict(opts), prompt @ (Value::Str(_) | Value::Array(_))] => Some((|| {
            crate::security::require_llm()?;
            complete(opts, prompt).map(|t| Value::Str(t.into())).map_err(|e| {
                VmError::runtime_error(format!("llm_complete: {}", e.trim_start_matches("llm_complete: ")))
            })
        })()),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_the_three_reply_shapes_and_errors() {
        let o = r#"{"choices":[{"message":{"role":"assistant","content":"hi"}}]}"#;
        assert_eq!(parse_reply(Wire::OpenAi, o).unwrap(), "hi");
        let a = r#"{"content":[{"type":"text","text":"a"},{"type":"tool_use"},{"type":"text","text":"b"}]}"#;
        assert_eq!(parse_reply(Wire::Anthropic, a).unwrap(), "ab");
        let l = r#"{"message":{"role":"assistant","content":"ol"},"done":true}"#;
        assert_eq!(parse_reply(Wire::Ollama, l).unwrap(), "ol");
        assert!(parse_reply(Wire::OpenAi, r#"{"error":{"message":"bad"}}"#)
            .unwrap_err()
            .contains("bad"));
        assert!(parse_reply(Wire::OpenAi, "{}").is_err());
        assert!(parse_reply(Wire::OpenAi, "nope").is_err());
    }
}
