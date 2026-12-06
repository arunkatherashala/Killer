//! The AI disk cache (src/ai_cache.rs): embeddings cached by default, completions only on request,
//! keys never stored, errors never cached, corrupt entries recovered, size and age pruning.
//! Every test gets its own KILLER_CACHE_DIR, so the real ~/.killer/cache is never touched; the
//! providers are fake servers on 127.0.0.1 (tests/fake_llm) that count requests.
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

use killer_native::value::Value;

mod fake_llm;
use fake_llm::{Fake, Reply};

static NEXT: AtomicUsize = AtomicUsize::new(0);

fn fresh_dir(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!(
        "killer_aicache_{}_{}_{}",
        tag,
        std::process::id(),
        NEXT.fetch_add(1, Ordering::SeqCst)
    ));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn run_in(dir: &Path, src: &str, env: &[(&str, &str)]) -> String {
    let path = std::env::temp_dir().join(format!(
        "killer_aic_{}_{}.killer",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::SeqCst)
    ));
    std::fs::write(&path, src).unwrap();
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_killer_super"));
    cmd.arg(&path)
        .arg("--run")
        .env("KILLER_ALLOW_PRIVATE_NET", "1")
        .env("KILLER_CACHE_DIR", dir)
        .env_remove("KILLER_AI_CACHE")
        .env_remove("KILLER_CACHE_MAX_MB")
        .env_remove("KILLER_CACHE_MAX_AGE_DAYS");
    for (k, v) in env {
        cmd.env(k, v);
    }
    let out = cmd.output().unwrap();
    let _ = std::fs::remove_file(&path);
    format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    )
    .replace("\r\n", "\n")
    .trim()
    .to_string()
}

fn run(dir: &Path, src: &str) -> String {
    run_in(dir, src, &[])
}

/// Strings of a JSON array field of a request body.
fn inputs_of(body: &str) -> Vec<String> {
    match killer_native::json_lang::parse(body) {
        Ok(Value::Dict(d)) => match d.get("input") {
            Some(Value::Array(a)) => a
                .to_vec()
                .iter()
                .map(|v| match v {
                    Value::Str(s) => s.to_string(),
                    _ => String::new(),
                })
                .collect(),
            Some(Value::Str(s)) => vec![s.to_string()],
            _ => Vec::new(),
        },
        _ => Vec::new(),
    }
}

/// A deterministic, awkward-to-print embedding of `t` (many digits, tiny and negative values).
fn vector_for(t: &str) -> String {
    let n = t.len() as f64;
    let h = t.bytes().fold(7u64, |a, b| a.wrapping_mul(31).wrapping_add(b as u64)) % 1_000_003;
    format!(
        "[{:e},{:e},{:e},{:e}]",
        n / 3.0,
        -(h as f64) / 7.0e5,
        1.0e-300 * (n + 1.0),
        0.1 + 0.2
    )
}

/// An OpenAI-compatible embedding server. Each request is counted by `Fake::requests`.
fn embed_server() -> Fake {
    Fake::start(|req| {
        let items: Vec<String> = inputs_of(&req.body)
            .iter()
            .enumerate()
            .map(|(i, t)| format!(r#"{{"index":{},"embedding":{}}}"#, i, vector_for(t)))
            .collect();
        Reply::json(200, &format!(r#"{{"data":[{}]}}"#, items.join(",")))
    })
}

fn opts(base: &str, model: &str, key: &str) -> String {
    format!(
        r#"{{"provider": "openai_compatible", "base_url": "{}/v1", "model": "{}", "key": "{}"}}"#,
        base, model, key
    )
}

/// Every cache entry file under `dir`.
fn entries(dir: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        for e in std::fs::read_dir(&d).into_iter().flatten().flatten() {
            let p = e.path();
            if p.is_dir() {
                stack.push(p);
            } else if p.extension().is_some_and(|x| x == "kac") {
                out.push(p);
            }
        }
    }
    out
}

fn all_bytes(dir: &Path) -> Vec<u8> {
    let mut v = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        for e in std::fs::read_dir(&d).into_iter().flatten().flatten() {
            let p = e.path();
            if p.is_dir() {
                stack.push(p);
            } else {
                v.extend(std::fs::read(&p).unwrap_or_default());
            }
        }
    }
    v
}

fn contains(hay: &[u8], needle: &str) -> bool {
    hay.windows(needle.len()).any(|w| w == needle.as_bytes())
}

// ---------------------------------------------------------------- embeddings

#[test]
fn a_second_identical_embed_makes_no_request_and_is_bit_identical() {
    let dir = fresh_dir("same");
    let fake = embed_server();
    let src = format!(
        "o = {}\na = llm_embed(o, \"hello cache\")\nb = llm_embed(o, \"hello cache\")\nprintln(a == b)\nprintln(a)\ns = ai_cache_stats()\nprintln(s[\"hits\"], s[\"misses\"], s[\"writes\"], s[\"entries\"])\n",
        opts(&fake.base, "m1", "sk-one")
    );
    let first = run(&dir, &src);
    assert_eq!(fake.requests().len(), 1, "{}", first);
    let lines: Vec<&str> = first.lines().collect();
    assert_eq!(lines[0], "true", "{}", first);
    assert_eq!(lines[2], "1 1 1 1", "{}", first);
    // a new process reads the entry from disk: no request, the same numbers
    let second = run(&dir, &src);
    assert_eq!(fake.requests().len(), 1, "{}", second);
    assert_eq!(second.lines().nth(1), lines.get(1).copied(), "{}", second);
    assert_eq!(second.lines().nth(2), Some("2 0 0 1"), "{}", second);
    // bit-identical: the cached row equals the uncached one exactly, also in a batch
    let cmp = format!(
        "o = {}\nc = {}\nc[\"cache\"] = false\nx = llm_embed(o, \"hello cache\")\ny = llm_embed(c, \"hello cache\")\nprintln(x == y)\nprintln(llm_embed_batch(o, [\"hello cache\"])[0] == y)\n",
        opts(&fake.base, "m1", "sk-one"),
        opts(&fake.base, "m1", "sk-one")
    );
    assert_eq!(run(&dir, &cmp), "true\ntrue");
    assert_eq!(fake.requests().len(), 2, "cache: false must send a request");
}

#[test]
fn model_url_and_text_changes_miss_but_a_key_change_hits_and_keys_are_never_stored() {
    let dir = fresh_dir("keys");
    let a = embed_server();
    let b = embed_server();
    let src = format!(
        "llm_embed({}, \"text one\")\nllm_embed({}, \"text one\")\nllm_embed({}, \"text one\")\nllm_embed({}, \"text two\")\nllm_embed({}, \"text one\")\nprintln(\"ok\")\n",
        opts(&a.base, "m1", "sk-secret-one-123"),
        opts(&a.base, "m2", "sk-secret-one-123"),
        opts(&b.base, "m1", "sk-secret-one-123"),
        opts(&a.base, "m1", "sk-secret-one-123"),
        opts(&a.base, "m1", "sk-secret-two-456"),
    );
    assert_eq!(run(&dir, &src), "ok");
    assert_eq!(a.requests().len(), 3, "m1, m2 and text two on server A");
    assert_eq!(b.requests().len(), 1, "server B is a different base URL");
    let bytes = all_bytes(&dir);
    assert!(!bytes.is_empty());
    assert!(!contains(&bytes, "sk-secret-one-123") && !contains(&bytes, "sk-secret-two-456"));
    assert!(!contains(&bytes, "sk-secret"));
    assert_eq!(entries(&dir).len(), 4);
}

#[test]
fn embedding_errors_are_not_cached() {
    let dir = fresh_dir("err");
    let n = std::sync::Arc::new(AtomicUsize::new(0));
    let n2 = n.clone();
    let fake = Fake::start(move |req| {
        if n2.fetch_add(1, Ordering::SeqCst) == 0 {
            Reply::json(500, r#"{"error":{"message":"overloaded"}}"#)
        } else {
            let items: Vec<String> = inputs_of(&req.body)
                .iter()
                .enumerate()
                .map(|(i, t)| format!(r#"{{"index":{},"embedding":{}}}"#, i, vector_for(t)))
                .collect();
            Reply::json(200, &format!(r#"{{"data":[{}]}}"#, items.join(",")))
        }
    });
    let src = format!(
        "o = {}\ntry {{\n  llm_embed(o, \"flaky\")\n}} catch e {{\n  println(\"error\")\n}}\nv = llm_embed(o, \"flaky\")\nw = llm_embed(o, \"flaky\")\nprintln(v == w)\n",
        opts(&fake.base, "m", "k")
    );
    assert_eq!(run(&dir, &src), "error\ntrue");
    assert_eq!(fake.requests().len(), 2, "the failure was not cached, the success was");
}

#[test]
fn a_corrupt_or_truncated_entry_is_a_miss_and_is_repaired() {
    let dir = fresh_dir("corrupt");
    let fake = embed_server();
    let src = format!("println(llm_embed({}, \"fragile\"))\n", opts(&fake.base, "m", "k"));
    let good = run(&dir, &src);
    let files = entries(&dir);
    assert_eq!(files.len(), 1);
    let bytes = std::fs::read(&files[0]).unwrap();
    std::fs::write(&files[0], &bytes[..bytes.len() / 2]).unwrap();
    assert_eq!(run(&dir, &src), good, "a truncated entry must not be an error");
    assert_eq!(fake.requests().len(), 2);
    let mut flipped = std::fs::read(&files[0]).unwrap();
    let mid = flipped.len() / 2;
    flipped[mid] ^= 0x40;
    std::fs::write(&files[0], &flipped).unwrap();
    assert_eq!(run(&dir, &src), good);
    assert_eq!(fake.requests().len(), 3);
    std::fs::write(&files[0], b"garbage").unwrap();
    assert_eq!(run(&dir, &src), good);
    assert_eq!(fake.requests().len(), 4);
    // repaired: the next run is a hit again
    assert_eq!(run(&dir, &src), good);
    assert_eq!(fake.requests().len(), 4);
}

#[test]
fn killer_ai_cache_0_and_cache_false_write_nothing() {
    let dir = fresh_dir("off");
    let fake = embed_server();
    let src = format!(
        "o = {}\nllm_embed(o, \"x\")\nllm_embed(o, \"x\")\nllm_embed_batch(o, [\"x\", \"y\"])\nprintln(ai_cache_stats()[\"mode\"])\n",
        opts(&fake.base, "m", "k")
    );
    assert_eq!(run_in(&dir, &src, &[("KILLER_AI_CACHE", "0")]), "off");
    assert_eq!(fake.requests().len(), 3);
    assert!(all_bytes(&dir).is_empty(), "no file may be written");
    let src = format!(
        "o = {}\no[\"cache\"] = false\nllm_embed(o, \"x\")\nllm_embed(o, \"x\")\nprintln(\"done\")\n",
        opts(&fake.base, "m", "k")
    );
    assert_eq!(run(&dir, &src), "done");
    assert_eq!(fake.requests().len(), 5);
    assert!(entries(&dir).is_empty());
}

// ---------------------------------------------------------------- completions

/// A chat server whose reply names the request number, so a cached reply is visible.
fn chat_server(fail_first: bool) -> Fake {
    let n = std::sync::Arc::new(AtomicUsize::new(0));
    Fake::start(move |_| {
        let i = n.fetch_add(1, Ordering::SeqCst) + 1;
        if fail_first && i == 1 {
            return Reply::json(429, r#"{"error":{"message":"slow down"}}"#);
        }
        Reply::json(
            200,
            &format!(
                r#"{{"choices":[{{"message":{{"role":"assistant","content":"reply {}"}}}}]}}"#,
                i
            ),
        )
    })
}

#[test]
fn completions_are_not_cached_by_default() {
    let dir = fresh_dir("cdef");
    let fake = chat_server(false);
    let src = format!(
        "o = {}\nprintln(llm_complete(o, \"hi\"))\nprintln(llm_complete(o, \"hi\"))\n",
        opts(&fake.base, "chat", "k")
    );
    assert_eq!(run(&dir, &src), "reply 1\nreply 2");
    assert_eq!(fake.requests().len(), 2);
    assert!(entries(&dir).is_empty());
    let r = &fake.requests()[0];
    assert_eq!(r.path, "/v1/chat/completions");
    assert!(r.body.contains(r#""stream":false"#), "{}", r.body);
}

#[test]
fn completions_cache_with_cache_true_and_any_parameter_change_misses() {
    let dir = fresh_dir("con");
    let fake = chat_server(false);
    let src = format!(
        "o = {}\no[\"cache\"] = true\no[\"temperature\"] = 0\nprintln(llm_complete(o, \"hi\"))\nprintln(llm_complete(o, \"hi\"))\no[\"temperature\"] = 0.5\nprintln(llm_complete(o, \"hi\"))\no[\"system\"] = \"be brief\"\nprintln(llm_complete(o, \"hi\"))\nprintln(llm_complete(o, [{{\"role\": \"user\", \"content\": \"hi\"}}, {{\"role\": \"assistant\", \"content\": \"a\"}}, {{\"role\": \"user\", \"content\": \"more\"}}]))\no[\"max_tokens\"] = 7\nprintln(llm_complete(o, \"hi\"))\no[\"key\"] = \"another-key\"\nprintln(llm_complete(o, \"hi\"))\n",
        opts(&fake.base, "chat", "sk-chat-secret")
    );
    assert_eq!(
        run(&dir, &src),
        "reply 1\nreply 1\nreply 2\nreply 3\nreply 4\nreply 5\nreply 5"
    );
    assert_eq!(fake.requests().len(), 5);
    // a new process hits too, and the prompt is not stored (only its hash), the reply is
    let again = format!(
        "o = {}\no[\"cache\"] = true\no[\"temperature\"] = 0\nprintln(llm_complete(o, \"hi\"))\n",
        opts(&fake.base, "chat", "sk-chat-secret")
    );
    assert_eq!(run(&dir, &again), "reply 1");
    assert_eq!(fake.requests().len(), 5);
    let bytes = all_bytes(&dir);
    assert!(contains(&bytes, "reply 1"));
    assert!(!contains(&bytes, "sk-chat-secret") && !contains(&bytes, "another-key"));
    // KILLER_AI_CACHE=all caches without the option; cache: false still opts out
    let all = format!(
        "o = {}\nprintln(llm_complete(o, \"env\"))\nprintln(llm_complete(o, \"env\"))\no[\"cache\"] = false\nprintln(llm_complete(o, \"env\"))\n",
        opts(&fake.base, "chat", "k")
    );
    assert_eq!(
        run_in(&dir, &all, &[("KILLER_AI_CACHE", "all")]),
        "reply 6\nreply 6\nreply 7"
    );
}

#[test]
fn completion_errors_are_not_cached() {
    let dir = fresh_dir("cerr");
    let fake = chat_server(true);
    let src = format!(
        "o = {}\no[\"cache\"] = true\ntry {{\n  llm_complete(o, \"q\")\n}} catch e {{\n  println(e)\n}}\nprintln(llm_complete(o, \"q\"))\nprintln(llm_complete(o, \"q\"))\n",
        opts(&fake.base, "chat", "sk-hidden")
    );
    let out = run(&dir, &src);
    let lines: Vec<&str> = out.lines().collect();
    assert!(lines[0].contains("429") && !lines[0].contains("sk-hidden"), "{}", out);
    assert_eq!(&lines[1..], &["reply 2", "reply 2"], "{}", out);
    assert_eq!(fake.requests().len(), 2);
}

#[test]
fn mock_completion_and_stream_are_never_cached() {
    let dir = fresh_dir("mock");
    let src = "fn keep(c) {\n  return true\n}\no = {\"provider\": \"mock\", \"cache\": true}\nprintln(llm_complete(o, \"ping\"))\no[\"reply\"] = \"pong\"\nprintln(llm_complete(o, \"ping\"))\nprintln(llm_stream_cb(o, \"ping\", keep))\nv = llm_embed({\"provider\": \"mock\", \"dim\": 4}, \"z\")\nprintln(len(v))\n";
    assert_eq!(run(&dir, src), "Mock reply to: ping\npong\npong\n4");
    assert!(entries(&dir).is_empty());
}

// ---------------------------------------------------------------- bounds

#[test]
fn a_tiny_budget_prunes_the_oldest_entries_first() {
    let dir = fresh_dir("budget");
    let fake = embed_server();
    // one entry with model "m" and a 4-number vector is 100 bytes: the budget holds 3
    let env = [("KILLER_CACHE_MAX_MB", "0.00034")];
    let mut src = format!("o = {}\n", opts(&fake.base, "m", "k"));
    for i in 1..=6 {
        src.push_str(&format!("llm_embed(o, \"t{}\")\nsleep_ms(40)\n", i));
    }
    src.push_str("println(ai_cache_stats()[\"entries\"])\n");
    assert_eq!(run_in(&dir, &src, &env), "3");
    assert_eq!(fake.requests().len(), 6);
    let probe = |t: &str| {
        format!(
            "llm_embed({}, \"{}\")\nprintln(\"ok\")\n",
            opts(&fake.base, "m", "k"),
            t
        )
    };
    for t in ["t4", "t5", "t6"] {
        assert_eq!(run_in(&dir, &probe(t), &env), "ok");
    }
    assert_eq!(fake.requests().len(), 6, "the newest three survived");
    assert_eq!(run_in(&dir, &probe("t1"), &env), "ok");
    assert_eq!(fake.requests().len(), 7, "the oldest was pruned");
}

#[test]
fn entries_older_than_the_age_limit_are_pruned() {
    let dir = fresh_dir("age");
    let fake = embed_server();
    let one = |t: &str| {
        format!(
            "llm_embed({}, \"{}\")\nprintln(\"ok\")\n",
            opts(&fake.base, "m", "k"),
            t
        )
    };
    assert_eq!(run(&dir, &one("old text")), "ok");
    let old = entries(&dir);
    assert_eq!(old.len(), 1);
    assert_eq!(run(&dir, &one("new text")), "ok");
    let eight_days = std::time::Duration::from_secs(8 * 86_400);
    std::fs::File::options()
        .write(true)
        .open(&old[0])
        .unwrap()
        .set_modified(std::time::SystemTime::now() - eight_days)
        .unwrap();
    assert_eq!(run(&dir, "println(ai_cache_prune())\n"), "1");
    assert_eq!(entries(&dir).len(), 1);
    assert_eq!(run(&dir, &one("new text")), "ok");
    assert_eq!(fake.requests().len(), 2);
    assert_eq!(run(&dir, &one("old text")), "ok");
    assert_eq!(fake.requests().len(), 3);
    // a fractional KILLER_CACHE_MAX_AGE_DAYS expires entries on read as well
    std::thread::sleep(std::time::Duration::from_millis(1500));
    assert_eq!(
        run_in(&dir, &one("new text"), &[("KILLER_CACHE_MAX_AGE_DAYS", "0.00001")]),
        "ok"
    );
    assert_eq!(fake.requests().len(), 4);
}

#[test]
fn ai_cache_clear_and_stats() {
    let dir = fresh_dir("clear");
    let fake = embed_server();
    let src = format!(
        "llm_embed_batch({}, [\"a\", \"b\", \"c\", \"a\"])\ns = ai_cache_stats()\nprintln(s[\"entries\"], s[\"bytes\"] > 0, s[\"misses\"], s[\"writes\"])\nprintln(ai_cache_clear())\nprintln(ai_cache_stats()[\"entries\"])\n",
        opts(&fake.base, "m", "k")
    );
    assert_eq!(run(&dir, &src), "3 true 3 3\n3\n0");
    let r = fake.only_request();
    assert_eq!(inputs_of(&r.body), vec!["a", "b", "c"], "a repeated text is sent once");
}

// ---------------------------------------------------------------- incremental and concurrent

fn chunks_src(o: &str, changed: bool, batch: bool) -> String {
    let mut s = format!(
        "o = {}\nchunks = []\ni = 0\nwhile i < 100 {{\n  push(chunks, \"chunk number \" + str(i))\n  i = i + 1\n}}\n",
        o
    );
    if changed {
        s.push_str("chunks[5] = \"edited five\"\nchunks[50] = \"edited fifty\"\nchunks[99] = \"edited last\"\n");
    }
    if batch {
        s.push_str("o[\"batch_size\"] = 64\nvs = llm_embed_batch(o, chunks)\n");
    } else {
        s.push_str("vs = []\nfor c in chunks {\n  push(vs, llm_embed(o, c))\n}\n");
    }
    s.push_str("println(len(vs))\n");
    s
}

#[test]
fn re_embedding_100_chunks_with_3_changed_sends_exactly_3_requests() {
    let dir = fresh_dir("incr");
    let fake = embed_server();
    let o = opts(&fake.base, "m", "k");
    assert_eq!(run(&dir, &chunks_src(&o, false, false)), "100");
    assert_eq!(fake.requests().len(), 100);
    assert_eq!(run(&dir, &chunks_src(&o, true, false)), "100");
    assert_eq!(fake.requests().len(), 103);
    let sent: Vec<String> = fake.requests()[100..].iter().flat_map(|r| inputs_of(&r.body)).collect();
    assert_eq!(sent, vec!["edited five", "edited fifty", "edited last"]);
}

#[test]
fn a_batch_re_embed_sends_only_the_changed_texts() {
    let dir = fresh_dir("incrb");
    let fake = embed_server();
    let o = opts(&fake.base, "m", "k");
    assert_eq!(run(&dir, &chunks_src(&o, false, true)), "100");
    assert_eq!(fake.requests().len(), 2, "100 texts in batches of 64");
    assert_eq!(run(&dir, &chunks_src(&o, true, true)), "100");
    let reqs = fake.requests();
    assert_eq!(reqs.len(), 3);
    assert_eq!(
        inputs_of(&reqs[2].body),
        vec!["edited five", "edited fifty", "edited last"]
    );
}

#[test]
fn concurrent_tasks_share_the_cache_without_corrupting_it() {
    let dir = fresh_dir("conc");
    let fake = embed_server();
    let o = opts(&fake.base, "m", "k");
    let src = format!(
        "fn work(n) {{\n  o = {}\n  out = []\n  i = 0\n  while i < 30 {{\n    push(out, llm_embed(o, \"shared text \" + str(i)))\n    i = i + 1\n  }}\n  return out\n}}\nhs = []\nk = 0\nwhile k < 4 {{\n  push(hs, async_spawn(work, k))\n  k = k + 1\n}}\nrs = []\nfor h in hs {{\n  push(rs, async_await(h))\n}}\nprintln(rs[0] == rs[1], rs[1] == rs[2], rs[2] == rs[3], len(rs[0]))\n",
        o
    );
    assert_eq!(run(&dir, &src), "true true true 30");
    let first = fake.requests().len();
    assert!((30..=120).contains(&first), "{}", first);
    assert_eq!(entries(&dir).len(), 30);
    let check = format!(
        "o = {}\nts = []\ni = 0\nwhile i < 30 {{\n  push(ts, \"shared text \" + str(i))\n  i = i + 1\n}}\nllm_embed_batch(o, ts)\nprintln(ai_cache_stats()[\"hits\"])\n",
        o
    );
    assert_eq!(run(&dir, &check), "30");
    assert_eq!(fake.requests().len(), first, "every entry was intact");
}

#[test]
fn the_legacy_positional_llm_embed_is_cached_too() {
    let dir = fresh_dir("legacy");
    let fake = Fake::start(|_| Reply::json(200, r#"{"embedding":[0.25,-0.5,0.3333333333333333]}"#));
    let host = format!("127.0.0.1:{}", fake.port);
    let src = "println(llm_embed(\"ollama\", \"nomic-embed-text\", \"\", \"legacy text\"))\n";
    let env = [("OLLAMA_HOST", host.as_str())];
    let a = run_in(&dir, src, &env);
    let b = run_in(&dir, src, &env);
    assert_eq!(a, b);
    assert!(a.contains("0.25"), "{}", a);
    assert_eq!(fake.requests().len(), 1);
    assert_eq!(fake.requests()[0].path, "/api/embeddings");
}
