//! examples/rag_demo.killer end to end, offline: chunk, embed, store, retrieve top-k, prompt, answer.
//!
//! The embedding and chat server is a small Killer script on 127.0.0.1 (OpenAI-compatible
//! `/embeddings` built on the offline `mock_embed`, and a stub `/chat/completions` that answers with
//! the first context passage), so the demo runs its real remote path: `llm_embed_batch`, `llm_embed`
//! and `llm_complete` with `cache: true`, all through the AI cache. The demo runs twice on one fresh
//! cache directory: both runs must retrieve the right chunks, and the second must be served entirely
//! from the cache (no miss, so no request). The fully offline mode (no server) is checked too.
use std::net::TcpStream;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

const SERVER: &str = r#"
fn last_context(prompt) {
  for line in split(prompt, "\n") {
    if starts_with(line, "[1] ") {
      return substring(line, 4, len(line))
    }
  }
  return "I do not know."
}
fn handle(req) {
  body = json_parse(req["body"])
  if ends_with(req["path"], "/embeddings") {
    data = []
    i = 0
    for t in body["input"] {
      push(data, {"index": i, "embedding": mock_embed(t, 256)})
      i = i + 1
    }
    return {"object": "list", "data": data, "model": body["model"]}
  }
  if ends_with(req["path"], "/chat/completions") {
    msgs = body["messages"]
    text = "Mock answer: " + last_context(msgs[len(msgs) - 1]["content"])
    return {"object": "chat.completion", "choices": [{"index": 0, "finish_reason": "stop", "message": {"role": "assistant", "content": text}}]}
  }
  return {"status": 404, "body": {"error": {"message": "not found"}}}
}
serve(int(env_get("MOCK_PORT")), handle)
"#;

const QUESTIONS: &str =
    "How do I reset my password?|When does express delivery arrive?|What does the Team plan include?";

fn demo() -> std::path::PathBuf {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("examples")
        .join("rag_demo.killer")
}

fn run_demo(env: &[(&str, &str)]) -> String {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_killer_super"));
    cmd.arg(demo())
        .arg("--run")
        .env("RAG_ASK", QUESTIONS)
        .env_remove("OPENAI_API_KEY")
        .env_remove("EMBED_BASE")
        .env_remove("KILLER_AI_CACHE");
    for (k, v) in env {
        cmd.env(k, v);
    }
    let out = cmd.output().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8_lossy(&out.stdout)
        .replace("\r\n", "\n")
        .trim()
        .to_string()
}

fn tops(out: &str) -> Vec<&str> {
    out.lines().filter_map(|l| l.strip_prefix("top: ")).collect()
}

#[test]
fn offline_mode_retrieves_the_right_chunks() {
    let out = run_demo(&[]);
    assert!(out.starts_with("chunks: 16\n"), "{out}");
    let t = tops(&out);
    assert_eq!(t.len(), 3, "{out}");
    assert!(t[0].starts_with("accounts#"), "{out}");
    assert!(t[1].starts_with("shipping#"), "{out}");
    assert!(t[2].starts_with("plans#"), "{out}");
    assert!(
        out.contains("A: (stub, no OPENAI_API_KEY) To reset your password"),
        "{out}"
    );
}

#[test]
fn remote_path_through_the_ai_cache_cold_then_warm() {
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let tag = format!("{}_{}", std::process::id(), port);
    let script = std::env::temp_dir().join(format!("killer_rag_mock_{tag}.killer"));
    std::fs::write(&script, SERVER).unwrap();
    let cache = std::env::temp_dir().join(format!("killer_rag_cache_{tag}"));
    let _ = std::fs::remove_dir_all(&cache);
    let mut server = Command::new(env!("CARGO_BIN_EXE_killer_super"))
        .arg(&script)
        .arg("--run")
        .env("MOCK_PORT", port.to_string())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let start = Instant::now();
    while TcpStream::connect(("127.0.0.1", port)).is_err() {
        assert!(start.elapsed() < Duration::from_secs(60), "mock server never started");
        std::thread::sleep(Duration::from_millis(100));
    }
    let base = format!("http://127.0.0.1:{port}/v1");
    let cache_s = cache.to_string_lossy().to_string();
    let env = [
        ("EMBED_BASE", base.as_str()),
        ("KILLER_CACHE_DIR", cache_s.as_str()),
        ("KILLER_ALLOW_PRIVATE_NET", "1"),
    ];
    let cold = run_demo(&env);
    let warm = run_demo(&env);
    let _ = server.kill();
    let _ = server.wait();
    let _ = std::fs::remove_file(&script);
    let _ = std::fs::remove_dir_all(&cache);

    let t = tops(&cold);
    assert_eq!(t.len(), 3, "{cold}");
    assert!(t[0].starts_with("accounts#0"), "{cold}");
    assert!(t[1].starts_with("shipping#"), "{cold}");
    assert!(t[2].starts_with("plans#"), "{cold}");
    assert!(cold.contains("A: Mock answer: To reset your password"), "{cold}");
    // 16 chunks + 3 questions embedded, 3 answers: all misses, then all hits
    assert!(cold.ends_with("ai cache: hits 0, misses 22"), "{cold}");
    assert!(warm.ends_with("ai cache: hits 22, misses 0"), "{warm}");
    let strip = |s: &str| {
        s.lines()
            .filter(|l| !l.starts_with("ai cache:"))
            .collect::<Vec<_>>()
            .join("\n")
    };
    assert_eq!(strip(&cold), strip(&warm));
}
