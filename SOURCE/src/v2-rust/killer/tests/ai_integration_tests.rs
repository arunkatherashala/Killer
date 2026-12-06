//! AI module tests.
//!
//! `ai_integration_tests`: the AI optimizer and super-agent layer.
//! `providers` and below: the real LLM client code (src/llm.rs, src/llm_stream.rs, src/ai,
//! src/tool_calling.rs, the RAG/vector builtins) against a fake provider on 127.0.0.1
//! (tests/fake_llm). Every test asserts the exact request the fake received and the parsed
//! result, including malformed, truncated and hung replies. No network, no API keys.

#[cfg(test)]
mod ai_integration_tests {
    use killer_native::ai_optimizer::*;
    use killer_native::super_agent_layer::*;

    // ============================================================================
    // AI OPTIMIZER TESTS
    // ============================================================================

    #[test]
    fn test_ai_optimizer_pattern_tracking() {
        println!("\n🧠 TEST: AI Optimizer Pattern Tracking");

        let optimizer = SuperProcessorAIOptimizer::new();

        // Simulate operation patterns
        println!("  Recording operation patterns...");
        for i in 0..1000 {
            let latency = if i % 100 == 0 { 500 } else { 50 };
            optimizer.database.record_execution("arithmetic", latency, 256).unwrap();
        }

        for i in 0..500 {
            let memory = if i % 50 == 0 { 10000 } else { 256 };
            optimizer
                .database
                .record_execution("memory_intensive", 200, memory)
                .unwrap();
        }

        // Check patterns tracked
        let patterns = optimizer.database.all_patterns().unwrap();
        println!("  ✓ Tracked {} operation types", patterns.len());

        for pattern in &patterns {
            println!(
                "    - {}: frequency={}, avg_latency={}μs, gpu_suitable={}",
                pattern.op_type, pattern.frequency, pattern.avg_latency_us, pattern.gpu_suitable
            );
        }

        assert_eq!(patterns.len(), 2);
        assert!(patterns.iter().any(|p| p.op_type == "arithmetic" && p.frequency > 500));
        println!("  ✓ Pattern tracking validated");
    }

    #[test]
    fn test_ai_optimizer_recommendations() {
        println!("\n🎯 TEST: AI Optimizer Generates Recommendations");

        let optimizer = SuperProcessorAIOptimizer::new();

        // Hot path
        for _ in 0..2000 {
            optimizer.database.record_execution("hot_arithmetic", 30, 128).unwrap();
        }

        // Cold path
        for _ in 0..10 {
            optimizer
                .database
                .record_execution("rare_operation", 1000, 50000)
                .unwrap();
        }

        // Generate recommendations
        let recommendations = optimizer.analyze_and_recommend().unwrap();
        println!("  ✓ Generated {} recommendations", recommendations.len());

        for rec in &recommendations {
            println!(
                "    - {}: JIT_threshold={}, batch_size={}, use_gpu={}, confidence={:.2}",
                rec.operation_type, rec.jit_threshold, rec.batch_size, rec.use_gpu, rec.confidence.value
            );
        }

        // Verify hot path gets lower JIT threshold (compile sooner)
        let hot_rec = recommendations
            .iter()
            .find(|r| r.operation_type == "hot_arithmetic")
            .unwrap();
        assert!(hot_rec.jit_threshold < 500, "Hot path should compile sooner");
        assert!(
            hot_rec.expected_improvement > 1.0,
            "Should predict performance improvement"
        );

        println!("  ✓ Recommendations validated");
    }

    #[test]
    fn test_ai_optimizer_stats() {
        println!("\n📊 TEST: AI Optimizer Statistics");

        let optimizer = SuperProcessorAIOptimizer::new();

        for _ in 0..100 {
            optimizer.database.record_execution("test_op", 75, 512).unwrap();
        }

        optimizer.analyze_and_recommend().unwrap();
        let stats = optimizer.stats().unwrap();

        println!("  Patterns tracked: {}", stats.patterns_tracked);
        println!("  Total samples: {}", stats.total_samples);
        println!("  Confident recommendations: {}", stats.confident_recommendations);
        println!("  Avg improvement: {:.2}x", stats.avg_expected_improvement);

        assert!(stats.total_samples > 0);
        println!("  ✓ Statistics validated");
    }

    // ============================================================================
    // SUPER AGENT LAYER TESTS
    // ============================================================================

    #[test]
    fn test_tool_registry() {
        println!("\n🔧 TEST: Custom Tool Registry");

        let registry = ToolRegistry::new();

        let handler = std::sync::Arc::new(|params: std::collections::HashMap<String, String>| {
            let query = params.get("query").cloned().unwrap_or_else(|| "default".to_string());
            Ok(format!("Search results for: {}", query))
        });

        println!("  Registering custom tools...");
        registry
            .register_tool(
                "web_search",
                "Search the web for information",
                vec!["query".to_string()],
                handler,
            )
            .unwrap();

        let tools = registry.list_tools().unwrap();
        println!("  ✓ Registered tools: {:?}", tools);
        assert!(tools.contains(&"web_search".to_string()));
    }

    #[test]
    fn test_workflow_definition() {
        println!("\n📋 TEST: Workflow Definition & Execution Order");

        let workflow = Workflow::new("research_workflow");

        println!("  Defining steps...");
        workflow
            .add_step("fetch", SuperAgentType::Researcher, "Fetch data from sources", vec![])
            .unwrap();

        workflow
            .add_step(
                "analyze",
                SuperAgentType::Analyzer,
                "Analyze the data",
                vec!["fetch".to_string()],
            )
            .unwrap();

        workflow
            .add_step(
                "report",
                SuperAgentType::Planner,
                "Generate report",
                vec!["analyze".to_string()],
            )
            .unwrap();

        let order = workflow.get_execution_order().unwrap();
        println!("  ✓ Execution order: {:?}", order);
        assert_eq!(order, vec!["fetch", "analyze", "report"]);
    }

    #[test]
    fn test_knowledge_graph() {
        println!("\n📚 TEST: Knowledge Graph Construction");

        let kg = KnowledgeGraph::new();

        println!("  Adding entities...");
        kg.add_entity("killer_core", "Killer SuperProcessor", "system").unwrap();
        kg.add_entity("ai_layer", "AI Optimization", "subsystem").unwrap();
        kg.add_entity("agent_framework", "Agent Framework", "subsystem")
            .unwrap();

        println!("  Adding relations...");
        kg.add_relation("killer_core", "ai_layer", "contains", 0.9).unwrap();
        kg.add_relation("killer_core", "agent_framework", "contains", 0.8)
            .unwrap();

        println!("  ✓ Entities: {}", kg.entity_count().unwrap());
        println!("  ✓ Relations: {}", kg.relation_count().unwrap());

        let related = kg.find_related("killer_core", "contains").unwrap();
        println!("  ✓ Related to killer_core: {:?}", related);
        assert_eq!(related.len(), 2);
    }

    #[test]
    fn test_agent_swarm() {
        println!("\n🐝 TEST: Agent Swarm Coordination");

        let swarm = AgentSwarm::new("optimization_team", 4);

        println!("  Setting up swarm...");

        // Register tools
        let tools = swarm.get_tool_registry();
        let handler = std::sync::Arc::new(|_params: std::collections::HashMap<String, String>| {
            Ok("Profiling complete".to_string())
        });

        tools
            .register_tool("profile_operations", "Profile operation execution", vec![], handler)
            .unwrap();

        // Build knowledge graph
        let kg = swarm.get_knowledge_graph();
        kg.add_entity("perf_metric", "Performance Metric", "data").unwrap();

        // Define workflow
        let workflow = swarm.get_workflow();
        workflow
            .add_step("profile", SuperAgentType::Analyzer, "Profile workload", vec![])
            .unwrap();

        println!("  ✓ Swarm created with {} agents", 4);
        println!("  ✓ Tools registered: {:?}", tools.list_tools().unwrap());
        println!("  ✓ Knowledge entities: {}", kg.entity_count().unwrap());
    }
}

// =================================================================================================
// Real LLM client code against a fake provider (replaces the 11 tests of the archived stub
// llm_client / agent_framework modules: messages, request building, response handling, usage
// accounting, agent memory, reasoning loop, actions/observations, pools, and the full stack).
// =================================================================================================

mod fake_llm;

mod providers {
    use super::fake_llm::{closed_port, Fake, Reply, Req};
    use killer_native::json_lang;
    use killer_native::llm::{self, Conversation, LlmConfig, LlmMessage};
    use killer_native::value::Value;
    use std::time::{Duration, Instant};

    // --- helpers ----------------------------------------------------------------------------

    fn body_json(r: &Req) -> Value {
        json_lang::parse(&r.body).unwrap_or_else(|e| panic!("request body is not valid JSON ({}): {}", e, r.body))
    }

    /// `at(&v, "messages.0.content")`: dict keys and array indexes; Null when absent.
    fn at(v: &Value, path: &str) -> Value {
        let mut cur = v.clone();
        for seg in path.split('.') {
            cur = match (&cur, seg.parse::<usize>()) {
                (Value::Array(a), Ok(i)) => a.get(i).unwrap_or(Value::Null),
                (Value::Dict(d), _) => d.get(seg).unwrap_or(Value::Null),
                _ => Value::Null,
            };
        }
        cur
    }

    fn text(v: &Value) -> String {
        match v {
            Value::Str(s) => s.to_string(),
            other => panic!("expected a string, got {:?}", other),
        }
    }

    fn num(v: &Value) -> f64 {
        match v {
            Value::Number(n) => *n,
            other => panic!("expected a number, got {:?}", other),
        }
    }

    fn len(v: &Value) -> usize {
        match v {
            Value::Array(a) => a.len(),
            other => panic!("expected an array, got {:?}", other),
        }
    }

    /// (role, content) of every message in an OpenAI/Ollama request body.
    fn roles_and_contents(body: &Value) -> Vec<(String, String)> {
        (0..len(&at(body, "messages")))
            .map(|i| {
                (
                    text(&at(body, &format!("messages.{}.role", i))),
                    text(&at(body, &format!("messages.{}.content", i))),
                )
            })
            .collect()
    }

    fn openai_reply(content: &str) -> String {
        format!(
            r#"{{"id":"c","object":"chat.completion","model":"fake-model","choices":[{{"index":0,"message":{{"role":"assistant","content":{}}},"finish_reason":"stop"}}],"usage":{{"prompt_tokens":3,"completion_tokens":2,"total_tokens":5}}}}"#,
            json_lang::stringify(&Value::Str(content.to_string().into()), 0).unwrap()
        )
    }

    /// Content that breaks naive JSON building: quotes, backslashes, control characters, a fake
    /// closing brace, non-ASCII and an astral-plane character.
    const NASTY: &str = "say \"hi\" \\ back\\slash\ttab\nnew line\r\u{1}\u{7}\u{1f} }]\"} caf\u{e9} \u{65e5}\u{672c} \u{1F600} </script>";

    // --- messages and request building (was test_llm_message_creation / _request_building) ------

    #[test]
    fn openai_request_carries_every_message_exactly_and_the_sampling_options() {
        let fake = Fake::start(|_| Reply::json(200, &openai_reply("ok")));
        // trailing slash on the base URL must not produce `//chat/completions`
        let cfg = LlmConfig::openai("sk-ait-openai", "gpt-ait")
            .with_base_url(&format!("{}/v1/", fake.base))
            .with_temperature(0.3)
            .with_max_tokens(321);
        let msgs = vec![
            LlmMessage::system("sys: be terse"),
            LlmMessage::user(&format!("ait openai exact {}", NASTY)),
            LlmMessage::assistant("previous answer"),
            LlmMessage::user("follow-up"),
        ];
        let resp = llm::complete(&cfg, &msgs).expect("complete");
        assert_eq!(resp.content, "ok");

        let r = fake.only_request();
        assert_eq!((r.method.as_str(), r.path.as_str()), ("POST", "/v1/chat/completions"));
        assert_eq!(r.header("authorization"), Some("Bearer sk-ait-openai"));
        assert_eq!(r.header("content-type"), Some("application/json"));
        let b = body_json(&r);
        assert_eq!(text(&at(&b, "model")), "gpt-ait");
        assert_eq!(num(&at(&b, "temperature")), 0.3);
        assert_eq!(num(&at(&b, "max_tokens")), 321.0);
        assert!(
            matches!(at(&b, "response_format"), Value::Null),
            "JSON mode is off: {}",
            r.body
        );
        assert!(matches!(at(&b, "stream"), Value::Null), "{}", r.body);
        let got = roles_and_contents(&b);
        let want: Vec<(String, String)> = msgs.iter().map(|m| (m.role.clone(), m.content.clone())).collect();
        assert_eq!(got, want);
    }

    #[test]
    fn ollama_and_anthropic_requests_carry_the_messages_exactly() {
        let ollama = Fake::start(|_| {
            Reply::json(
                200,
                r#"{"model":"llama-ait","message":{"role":"assistant","content":"o"},"done":true}"#,
            )
        });
        let cfg = LlmConfig::ollama("llama-ait")
            .with_base_url(&ollama.base)
            .with_temperature(0.0)
            .with_max_tokens(12);
        let msgs = vec![
            LlmMessage::system("rules"),
            LlmMessage::user(&format!("ait ollama exact {}", NASTY)),
        ];
        assert_eq!(llm::complete(&cfg, &msgs).unwrap().content, "o");
        let r = ollama.only_request();
        assert_eq!(r.path, "/api/chat");
        let b = body_json(&r);
        assert_eq!(text(&at(&b, "model")), "llama-ait");
        assert!(matches!(at(&b, "stream"), Value::Bool(false)));
        assert_eq!(num(&at(&b, "options.num_predict")), 12.0);
        assert_eq!(num(&at(&b, "options.temperature")), 0.0);
        assert!(matches!(at(&b, "format"), Value::Null));
        assert_eq!(
            roles_and_contents(&b),
            msgs.iter()
                .map(|m| (m.role.clone(), m.content.clone()))
                .collect::<Vec<_>>()
        );

        let ant = Fake::start(|_| {
            Reply::json(
                200,
                r#"{"type":"message","content":[{"type":"text","text":"a"}],"usage":{"input_tokens":1,"output_tokens":1}}"#,
            )
        });
        let cfg = LlmConfig::anthropic("sk-ant-ait", "claude-ait")
            .with_base_url(&format!("{}/", ant.base))
            .with_max_tokens(99);
        let user = format!("ait anthropic exact {}", NASTY);
        let msgs = vec![
            LlmMessage::system("rule one"),
            LlmMessage::user(&user),
            LlmMessage::assistant("prev"),
            LlmMessage::user("more"),
            LlmMessage::system("rule two"),
        ];
        assert_eq!(llm::complete(&cfg, &msgs).unwrap().content, "a");
        let r = ant.only_request();
        assert_eq!(r.path, "/messages");
        assert_eq!(r.header("x-api-key"), Some("sk-ant-ait"));
        assert_eq!(r.header("anthropic-version"), Some("2023-06-01"));
        assert!(r.header("authorization").is_none());
        let b = body_json(&r);
        assert_eq!(text(&at(&b, "system")), "rule one\nrule two");
        assert_eq!(num(&at(&b, "max_tokens")), 99.0);
        assert_eq!(
            roles_and_contents(&b),
            vec![
                ("user".to_string(), user),
                ("assistant".to_string(), "prev".to_string()),
                ("user".to_string(), "more".to_string())
            ]
        );
    }

    #[test]
    fn groq_uses_the_openai_wire_format_with_its_own_key() {
        let fake = Fake::start(|_| Reply::json(200, &openai_reply("groq says hi")));
        let cfg = LlmConfig::groq("gsk-ait-key", "llama-groq").with_base_url(&fake.base);
        let resp = llm::complete(&cfg, &[LlmMessage::user("ait groq")]).unwrap();
        assert_eq!(resp.content, "groq says hi");
        let r = fake.only_request();
        assert_eq!(r.path, "/chat/completions");
        assert_eq!(r.header("authorization"), Some("Bearer gsk-ait-key"));
        assert_eq!(text(&at(&body_json(&r), "model")), "llama-groq");
    }

    /// `json_mode` used to be stored and never sent: no provider asked for JSON.
    #[test]
    fn json_mode_reaches_every_provider() {
        let oa = Fake::start(|_| Reply::json(200, &openai_reply("{\"a\":1}")));
        let cfg = LlmConfig::openai("k", "m").with_base_url(&oa.base).with_json_mode(true);
        assert_eq!(
            llm::complete(&cfg, &[LlmMessage::user("ait json openai")])
                .unwrap()
                .content,
            "{\"a\":1}"
        );
        let b = body_json(&oa.only_request());
        assert_eq!(text(&at(&b, "response_format.type")), "json_object");
        // OpenAI rejects JSON mode unless a message mentions JSON
        let first = roles_and_contents(&b)[0].clone();
        assert_eq!(first.0, "system");
        assert!(first.1.contains("JSON"), "{:?}", first);

        let ol = Fake::start(|_| Reply::json(200, r#"{"message":{"role":"assistant","content":"{}"},"done":true}"#));
        let cfg = LlmConfig::ollama("m").with_base_url(&ol.base).with_json_mode(true);
        llm::complete(&cfg, &[LlmMessage::user("ait json ollama")]).unwrap();
        assert_eq!(text(&at(&body_json(&ol.only_request()), "format")), "json");

        let an = Fake::start(|_| Reply::json(200, r#"{"content":[{"type":"text","text":"{}"}]}"#));
        let cfg = LlmConfig::anthropic("k", "m")
            .with_base_url(&an.base)
            .with_json_mode(true);
        llm::complete(
            &cfg,
            &[LlmMessage::system("own rule"), LlmMessage::user("ait json anthropic")],
        )
        .unwrap();
        let sys = text(&at(&body_json(&an.only_request()), "system"));
        assert!(sys.contains("JSON") && sys.ends_with("own rule"), "{}", sys);
    }

    // --- response handling and usage (was test_llm_response_handling / _cost_tracking) -----------

    #[test]
    fn usage_counts_and_model_come_from_each_provider_reply() {
        let oa = Fake::start(|_| {
            Reply::json(
                200,
                r#"{"model":"gpt-served-1","choices":[{"message":{"role":"assistant","content":"x"}}],"usage":{"prompt_tokens":120,"completion_tokens":30,"total_tokens":150}}"#,
            )
        });
        let r = llm::complete(
            &LlmConfig::openai("k", "gpt-asked").with_base_url(&oa.base),
            &[LlmMessage::user("ait usage openai")],
        )
        .unwrap();
        assert_eq!(
            (r.model.as_str(), r.prompt_tokens, r.completion_tokens, r.total_tokens()),
            ("gpt-served-1", 120, 30, 150)
        );

        let an = Fake::start(|_| {
            Reply::json(
                200,
                r#"{"model":"claude-served","content":[{"type":"text","text":"y"}],"usage":{"input_tokens":7,"output_tokens":4}}"#,
            )
        });
        let r = llm::complete(
            &LlmConfig::anthropic("k", "claude-asked").with_base_url(&an.base),
            &[LlmMessage::user("ait usage anthropic")],
        )
        .unwrap();
        assert_eq!(
            (r.model.as_str(), r.prompt_tokens, r.completion_tokens),
            ("claude-served", 7, 4)
        );

        let ol = Fake::start(|_| {
            Reply::json(
                200,
                r#"{"model":"llama-served","message":{"content":"z"},"prompt_eval_count":11,"eval_count":5,"done":true}"#,
            )
        });
        let r = llm::complete(
            &LlmConfig::ollama("llama-asked").with_base_url(&ol.base),
            &[LlmMessage::user("ait usage ollama")],
        )
        .unwrap();
        assert_eq!(
            (r.model.as_str(), r.prompt_tokens, r.completion_tokens),
            ("llama-served", 11, 5)
        );

        // no usage block: zero, not an error; no model: the configured one
        let bare = Fake::start(|_| Reply::json(200, r#"{"choices":[{"message":{"content":"bare"}}]}"#));
        let cfg = LlmConfig::openai("k", "gpt-asked").with_base_url(&bare.base);
        let r = llm::complete(&cfg, &[LlmMessage::user("ait usage bare")]).unwrap();
        assert_eq!(
            (r.content.as_str(), r.model.as_str(), r.total_tokens()),
            ("bare", "gpt-asked", 0)
        );
        // the same request again is served from the cache: no second request, no tokens spent
        let again = llm::complete(&cfg, &[LlmMessage::user("ait usage bare")]).unwrap();
        assert_eq!((again.content.as_str(), again.total_tokens()), ("bare", 0));
        assert_eq!(bare.requests().len(), 1);
    }

    #[test]
    fn tool_calls_content_parts_and_multi_block_replies() {
        // a tool-call reply has content null: a clear error that says why, not "cannot parse"
        let tc = Fake::start(|_| {
            Reply::json(
                200,
                r#"{"choices":[{"message":{"role":"assistant","content":null,"tool_calls":[{"id":"call_1","type":"function","function":{"name":"get_weather","arguments":"{\"content\":\"decoy\"}"}}]},"finish_reason":"tool_calls"}]}"#,
            )
        });
        let err = llm::complete(
            &LlmConfig::openai("k", "m").with_base_url(&tc.base),
            &[LlmMessage::user("ait tool calls")],
        )
        .unwrap_err();
        assert!(err.contains("1 tool call") && err.contains("tool_calls"), "{}", err);
        assert!(
            !err.contains("decoy"),
            "the argument text was taken for the answer: {}",
            err
        );

        // content as a list of parts (some OpenAI-compatible servers); "error": null is not an error
        let parts = Fake::start(|_| {
            Reply::json(
                200,
                r#"{"error":null,"choices":[{"message":{"content":[{"type":"text","text":"part one, "},{"type":"text","text":"part two"}]}}]}"#,
            )
        });
        let r = llm::complete(
            &LlmConfig::openai("k", "m").with_base_url(&parts.base),
            &[LlmMessage::user("ait parts")],
        )
        .unwrap();
        assert_eq!(r.content, "part one, part two");

        // Anthropic: a thinking block, then two text blocks: both texts, in order, and nothing else
        let multi = Fake::start(|_| {
            Reply::json(
                200,
                r#"{"content":[{"type":"thinking","thinking":"secret plan","signature":"s"},{"type":"text","text":"First. "},{"type":"tool_use","id":"t","name":"lookup","input":{"text":"decoy"}},{"type":"text","text":"Second."}],"stop_reason":"end_turn"}"#,
            )
        });
        let r = llm::complete(
            &LlmConfig::anthropic("k", "m").with_base_url(&multi.base),
            &[LlmMessage::user("ait multi block")],
        )
        .unwrap();
        assert_eq!(r.content, "First. Second.");

        // only a tool_use block: an error naming the block types and the stop reason
        let tool_only = Fake::start(|_| {
            Reply::json(
                200,
                r#"{"content":[{"type":"tool_use","id":"t","name":"lookup","input":{"text":"q"}}],"stop_reason":"tool_use"}"#,
            )
        });
        let err = llm::complete(
            &LlmConfig::anthropic("k", "m").with_base_url(&tool_only.base),
            &[LlmMessage::user("ait tool only")],
        )
        .unwrap_err();
        assert!(err.contains("no text block") && err.contains("tool_use"), "{}", err);
    }

    #[test]
    fn rate_limits_and_server_errors_are_clear_errors_without_the_key() {
        let rl = Fake::start(|_| {
            Reply::json(
                429,
                r#"{"error":{"message":"Rate limit reached for requests","type":"requests","code":"rate_limit_exceeded"}}"#,
            )
        });
        let err = llm::complete(
            &LlmConfig::openai("sk-ait-SECRET-1", "m").with_base_url(&rl.base),
            &[LlmMessage::user("ait 429")],
        )
        .unwrap_err();
        assert!(err.contains("OpenAI API error: Rate limit reached"), "{}", err);
        assert!(!err.contains("sk-ait-SECRET-1"));

        let overloaded = Fake::start(|_| {
            Reply::json(
                529,
                r#"{"type":"error","error":{"type":"overloaded_error","message":"Overloaded"}}"#,
            )
        });
        let err = llm::complete(
            &LlmConfig::anthropic("sk-ait-SECRET-2", "m").with_base_url(&overloaded.base),
            &[LlmMessage::user("ait 529")],
        )
        .unwrap_err();
        assert_eq!(err, "Anthropic API error: Overloaded");

        // a gateway's HTML error page: the error names the HTTP status
        for (cfg, tag) in [
            (LlmConfig::openai("sk-ait-SECRET-3", "m"), "openai"),
            (LlmConfig::anthropic("sk-ait-SECRET-3", "m"), "anthropic"),
            (LlmConfig::ollama("m"), "ollama"),
        ] {
            let gw = Fake::start(|_| Reply::text(502, "text/html", "<html><body>502 Bad Gateway</body></html>"));
            let err = llm::complete(
                &cfg.with_base_url(&gw.base),
                &[LlmMessage::user(&format!("ait 502 {}", tag))],
            )
            .unwrap_err();
            assert!(
                err.starts_with("HTTP 502: ") && err.contains("Bad Gateway"),
                "{}: {}",
                tag,
                err
            );
            assert!(!err.contains("sk-ait-SECRET-3"), "{}", err);
        }
        // a plain-text 404 from a wrong Ollama URL
        let nf = Fake::start(|_| Reply::text(404, "text/plain", "404 page not found"));
        let err = llm::complete(
            &LlmConfig::ollama("m").with_base_url(&nf.base),
            &[LlmMessage::user("ait ollama 404")],
        )
        .unwrap_err();
        assert!(
            err.starts_with("HTTP 404: ") && err.contains("404 page not found"),
            "{}",
            err
        );
    }

    // --- malformed, truncated and hung replies --------------------------------------------------

    fn malformed_bodies() -> Vec<(&'static str, Reply)> {
        let deep = format!("{}{}", "[".repeat(100_000), "]".repeat(100_000));
        vec![
            ("empty body", Reply::json(200, "")),
            ("whitespace", Reply::json(200, " \r\n ")),
            ("json null", Reply::json(200, "null")),
            ("json number", Reply::json(200, "42")),
            ("json string", Reply::json(200, "\"just text\"")),
            ("cut mid-string", Reply::json(200, r#"{"choices":[{"message":{"content":"half an ans"#)),
            ("cut mid-object", Reply::json(200, r#"{"content":[{"type":"text","text":"x"}"#)),
            ("no choices", Reply::json(200, r#"{"choices":[]}"#)),
            ("number content", Reply::json(200, r#"{"choices":[{"message":{"content":12}}],"content":7,"message":{"content":3}}"#)),
            ("deeply nested", Reply::json(200, &deep)),
            ("binary", Reply::raw(b"\x00\xff\xfe\x01garbage without any http framing")),
            ("short body", Reply::raw(b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 400\r\nConnection: close\r\n\r\n{\"choices\":[{\"message\":{\"content\":\"cut")),
            ("headers only", Reply::raw(b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\n")),
            ("bad chunking", Reply::raw(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\nzz\r\n{\"message\":\r\n")),
            ("closed at once", Reply::raw(b"")),
        ]
    }

    #[test]
    fn malformed_and_truncated_replies_are_errors_not_panics() {
        for i in 0..malformed_bodies().len() {
            let name = malformed_bodies()[i].0;
            for provider in ["openai", "anthropic", "ollama"] {
                let fake = Fake::start(move |_| malformed_bodies().swap_remove(i).1);
                let cfg = match provider {
                    "openai" => LlmConfig::openai("k", "m"),
                    "anthropic" => LlmConfig::anthropic("k", "m"),
                    _ => LlmConfig::ollama("m"),
                }
                .with_base_url(&fake.base);
                let mut cfg = cfg;
                cfg.timeout_s = 10;
                let prompt = format!("ait malformed {} {}", provider, name);
                let out = std::panic::catch_unwind(|| llm::complete(&cfg, &[LlmMessage::user(&prompt)]));
                let res = out.unwrap_or_else(|_| panic!("{} panicked on {:?}", provider, name));
                assert!(res.is_err(), "{} accepted {:?}: {:?}", provider, name, res);
                // embeddings too (Anthropic has none)
                if provider != "anthropic" {
                    let e = std::panic::catch_unwind(|| llm::embed(&cfg, &prompt))
                        .unwrap_or_else(|_| panic!("{} embed panicked on {:?}", provider, name));
                    assert!(e.is_err(), "{} embed accepted {:?}: {:?}", provider, name, e);
                }
            }
        }
    }

    #[test]
    fn an_unresponsive_provider_times_out() {
        for provider in ["openai", "ollama"] {
            let fake = Fake::start(|_| Reply::hang(8_000));
            let mut cfg = if provider == "openai" {
                LlmConfig::openai("k", "m")
            } else {
                LlmConfig::ollama("m")
            }
            .with_base_url(&fake.base);
            cfg.timeout_s = 1;
            let t = Instant::now();
            let err = llm::complete(&cfg, &[LlmMessage::user(&format!("ait hang {}", provider))]).unwrap_err();
            let took = t.elapsed();
            assert!(
                took < Duration::from_secs(6),
                "{} waited {:?} with timeout_s = 1 ({})",
                provider,
                took,
                err
            );
            assert_eq!(fake.requests().len(), 1, "{}: no retry on a timeout", provider);
        }
    }

    #[test]
    fn connection_refused_errors_do_not_leak_the_key() {
        let base = format!("http://127.0.0.1:{}", closed_port());
        for cfg in [
            LlmConfig::openai("sk-ait-REFUSED", "m"),
            LlmConfig::anthropic("sk-ait-REFUSED", "m"),
            LlmConfig::groq("sk-ait-REFUSED", "m"),
        ] {
            let err = llm::complete(&cfg.with_base_url(&base), &[LlmMessage::user("ait refused")]).unwrap_err();
            assert!(!err.contains("sk-ait-REFUSED"), "{}", err);
        }
    }

    // --- embeddings --------------------------------------------------------------------------

    #[test]
    fn embedding_replies_are_parsed_as_json() {
        // pretty-printed, as some gateways send it (`"embedding": [` used to be "not found")
        let fake = Fake::start(|_| {
            Reply::json(200, "{\n  \"data\": [\n    {\n      \"index\": 0,\n      \"embedding\": [ 0.25, -1.5e-1, 3 ]\n    }\n  ]\n}")
        });
        // a model name with a quote is escaped into valid JSON
        let cfg = LlmConfig::openai("sk-emb", "my\"embed-model").with_base_url(&fake.base);
        assert_eq!(
            llm::embed(&cfg, &format!("ait embed {}", NASTY)).unwrap(),
            vec![0.25, -0.15, 3.0]
        );
        let b = body_json(&fake.only_request());
        assert_eq!(text(&at(&b, "model")), "my\"embed-model");
        assert_eq!(text(&at(&b, "input")), format!("ait embed {}", NASTY));

        for (bad, why) in [
            (r#"{"data":[{"embedding":[]}]}"#, "empty"),
            (r#"{"data":[{"embedding":[0.1,"x"]}]}"#, "non-number"),
            (r#"{"data":[{"embedding":[0.1,null]}]}"#, "non-number"),
            (r#"{"data":[{"vector":[0.1]}]}"#, "not found"),
            (r#"{"error":{"message":"model not found"}}"#, "model not found"),
        ] {
            let f = Fake::start(move |_| Reply::json(200, bad));
            let err = llm::embed(
                &LlmConfig::openai("k", "text-embedding-3-small").with_base_url(&f.base),
                "ait embed bad",
            )
            .unwrap_err();
            assert!(err.contains(why), "{}: {}", bad, err);
        }
        // Ollama: same parser, its own reply shape and errors
        let ol = Fake::start(|_| Reply::json(200, r#"{"embedding": [1, 2.5]}"#));
        assert_eq!(
            llm::embed(&LlmConfig::ollama("nomic").with_base_url(&ol.base), "ait ollama emb").unwrap(),
            vec![1.0, 2.5]
        );
        let b = body_json(&ol.only_request());
        assert_eq!(
            (text(&at(&b, "model")), text(&at(&b, "prompt"))),
            ("nomic".to_string(), "ait ollama emb".to_string())
        );
        // embeddings are not offered for Anthropic
        assert!(llm::embed(&LlmConfig::anthropic("k", "m"), "x")
            .unwrap_err()
            .contains("only supported"));
    }

    // --- agent memory: multi-turn conversation (was test_agent_memory / _creation) -------------

    #[test]
    fn conversation_sends_the_whole_history_in_order_and_rolls_back_a_failed_turn() {
        let fake = Fake::start(|req| {
            let b = json_lang::parse(&req.body).unwrap();
            let n = len(&at(&b, "messages"));
            let last = text(&at(&b, &format!("messages.{}.content", n - 1)));
            if last.contains("explode") {
                return Reply::json(500, r#"{"error":{"message":"internal failure"}}"#);
            }
            Reply::json(200, &openai_reply(&format!("reply #{} to {}", n, last)))
        });
        let cfg = LlmConfig::openai("k", "m").with_base_url(&fake.base);
        let mut conv = Conversation::new(cfg, Some("You remember facts."));
        assert_eq!(conv.len(), 1);
        assert_eq!(
            conv.say("ait conv: Killer is fast").unwrap(),
            "reply #2 to ait conv: Killer is fast"
        );
        assert_eq!(
            conv.say("ait conv: what did I say?").unwrap(),
            "reply #4 to ait conv: what did I say?"
        );
        assert_eq!(conv.len(), 5);
        let reqs = fake.requests();
        let second = roles_and_contents(&body_json(&reqs[1]));
        assert_eq!(
            second,
            vec![
                ("system".to_string(), "You remember facts.".to_string()),
                ("user".to_string(), "ait conv: Killer is fast".to_string()),
                (
                    "assistant".to_string(),
                    "reply #2 to ait conv: Killer is fast".to_string()
                ),
                ("user".to_string(), "ait conv: what did I say?".to_string()),
            ]
        );

        // a failed turn: error out, history unchanged, the next turn does not resend the failed message
        let err = conv.say("ait conv: explode").unwrap_err();
        assert!(err.contains("internal failure"), "{}", err);
        assert_eq!(conv.len(), 5);
        conv.say("ait conv: still there?").unwrap();
        let last = roles_and_contents(&body_json(fake.requests().last().unwrap()));
        assert_eq!(last.len(), 6);
        assert!(last.iter().all(|(_, c)| !c.contains("explode")), "{:?}", last);
        assert_eq!(last.iter().filter(|(r, _)| r == "user").count(), 3);

        conv.reset();
        assert_eq!(conv.len(), 1);
        assert_eq!(conv.messages[0].role, "system");
    }

    #[test]
    fn say_json_asks_for_json_and_extracts_it_from_a_fenced_reply() {
        let fake = Fake::start(|_| {
            Reply::json(
                200,
                &openai_reply("Sure:\n```json\n{\"city\": \"Paris\", \"n\": 2}\n```"),
            )
        });
        let mut conv = Conversation::new(LlmConfig::openai("k", "m").with_base_url(&fake.base), None);
        assert_eq!(
            conv.say_json("ait say_json city").unwrap(),
            "{\"city\": \"Paris\", \"n\": 2}"
        );
        let b = body_json(&fake.only_request());
        assert_eq!(text(&at(&b, "response_format.type")), "json_object");
        // the instruction is per request, not stored in the history
        assert_eq!(conv.len(), 2);
        assert_eq!(conv.messages[0].role, "user");

        let prose = Fake::start(|_| Reply::json(200, &openai_reply("I cannot do that.")));
        let mut conv = Conversation::new(LlmConfig::openai("k", "m").with_base_url(&prose.base), None);
        assert_eq!(
            conv.say_json("ait say_json prose").unwrap_err(),
            "LLM response was not valid JSON"
        );
    }

    // --- agent pool: concurrent clients (was test_agent_pool) ---------------------------------

    #[test]
    fn concurrent_requests_each_get_their_own_reply() {
        let fake = Fake::start(|req| {
            let b = json_lang::parse(&req.body).unwrap();
            let q = text(&at(&b, "messages.0.content"));
            std::thread::sleep(Duration::from_millis(30));
            Reply::json(200, &openai_reply(&format!("echo: {}", q)))
        });
        let base = fake.base.clone();
        let handles: Vec<_> = (0..8)
            .map(|i| {
                let base = base.clone();
                std::thread::spawn(move || {
                    let cfg = LlmConfig::openai(&format!("key-{}", i), "m").with_base_url(&base);
                    (i, llm::ask(&cfg, &format!("ait pool question {}", i)))
                })
            })
            .collect();
        for h in handles {
            let (i, r) = h.join().unwrap();
            assert_eq!(r.unwrap(), format!("echo: ait pool question {}", i));
        }
        let reqs = fake.requests();
        assert_eq!(reqs.len(), 8);
        // every request carried its own key
        for r in &reqs {
            let b = body_json(r);
            let q = text(&at(&b, "messages.0.content"));
            let i = q.rsplit(' ').next().unwrap();
            assert_eq!(r.header("authorization"), Some(format!("Bearer key-{}", i).as_str()));
        }
    }

    // --- streaming: partial and malformed events --------------------------------------------

    #[test]
    fn stream_keys_stay_off_the_command_line() {
        use killer_native::llm_stream::{build_plan, stream_argv};
        use killer_native::value::SharedDict;
        let o = SharedDict::from_pairs(vec![
            (
                "provider".to_string(),
                Value::Str("openai_compatible".to_string().into()),
            ),
            (
                "base_url".to_string(),
                Value::Str("http://127.0.0.1:9/v1".to_string().into()),
            ),
            ("key".to_string(), Value::Str("sk-ait-ARGV".to_string().into())),
        ]);
        let plan = build_plan(&o, &[("user".to_string(), "hi".to_string())]).unwrap();
        let argv = stream_argv(&plan.spec).join(" ");
        assert!(!argv.contains("sk-ait-ARGV") && !argv.contains("127.0.0.1"), "{}", argv);
        assert!(argv.contains("-K -"), "{}", argv);
        let cfg = killer_native::http_req::build_config(&plan.spec).unwrap();
        assert!(
            cfg.contains("Authorization: Bearer sk-ait-ARGV"),
            "the key goes in the stdin config"
        );
        // non-streaming calls use the same argv builder
        let argv = killer_native::http_req::build_argv(&plan.spec).join(" ");
        assert!(!argv.contains("sk-ait-ARGV"), "{}", argv);
    }

    #[test]
    fn stream_event_parsers_skip_or_reject_garbage_without_panicking() {
        use killer_native::llm_stream::{anthropic_delta, ollama_delta, openai_delta, Delta};
        let garbage = [
            "",
            " ",
            "{",
            "{\"choices\":",
            "[]",
            "null",
            "\u{0}\u{ff}",
            "{\"choices\":[{\"delta\":{\"content\":5}}]}",
            "{\"choices\":\"x\"}",
        ];
        for g in garbage {
            assert!(matches!(openai_delta(g), Delta::Skip), "openai {:?}", g);
            assert!(
                matches!(anthropic_delta(Some("content_block_delta"), g), Delta::Skip),
                "anthropic {:?}",
                g
            );
            assert!(matches!(anthropic_delta(None, g), Delta::Skip), "anthropic {:?}", g);
            // an Ollama line that is not JSON is the server talking about something else: an error
            let _ = ollama_delta(g);
        }
        assert!(matches!(ollama_delta("not json"), Delta::Err(_)));
        assert!(matches!(openai_delta(" [DONE] "), Delta::Done));
        assert!(matches!(openai_delta(r#"{"error":{"message":"boom"}}"#), Delta::Err(e) if e.contains("boom")));
        assert!(
            matches!(anthropic_delta(Some("error"), r#"{"type":"error","error":{"message":"overloaded"}}"#), Delta::Err(e) if e.contains("overloaded"))
        );
        assert!(matches!(ollama_delta(r#"{"error":"no model"}"#), Delta::Err(e) if e.contains("no model")));
        assert!(matches!(
            ollama_delta(r#"{"message":{"content":""},"done":true}"#),
            Delta::Done
        ));
    }

    fn drain(pairs: Vec<(&str, &str)>, prompt: &str) -> (Vec<String>, Option<String>) {
        use killer_native::llm_stream::{build_plan, StreamSource};
        use killer_native::value::SharedDict;
        let o = SharedDict::from_pairs(
            pairs
                .into_iter()
                .map(|(k, v)| (k.to_string(), Value::Str(v.to_string().into())))
                .collect(),
        );
        let plan = build_plan(&o, &[("user".to_string(), prompt.to_string())]).expect("build_plan");
        let mut src = StreamSource::start(plan).expect("start stream (is curl installed?)");
        let mut chunks = Vec::new();
        loop {
            match src.next_chunk() {
                Ok(Some(c)) => chunks.push(c),
                Ok(None) => return (chunks, None),
                Err(e) => return (chunks, Some(e)),
            }
        }
    }

    #[test]
    fn truncated_streams_deliver_what_arrived_and_never_panic() {
        // OpenAI: the connection drops in the middle of the second event
        let oa = Fake::start(|_| {
            Reply::sse(vec![
                "data: {\"choices\":[{\"delta\":{\"content\":\"Hel\"}}]}\n\n".to_string(),
                "data: {\"choices\":[{\"delta\":{\"content\":\"lo wo".to_string(),
            ])
        });
        let (chunks, _) = drain(
            vec![("provider", "openai_compatible"), ("base_url", &oa.base), ("key", "k")],
            "ait stream cut openai",
        );
        assert_eq!(chunks, vec!["Hel".to_string()]);
        assert!(oa.only_request().body.contains("ait stream cut openai"));

        // Anthropic: cut before message_stop
        let an = Fake::start(|_| {
            Reply::sse(vec![
                "event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"delta\":{\"type\":\"text_delta\",\"text\":\"Par\"}}\n\n".to_string(),
                "event: content_block_delta\ndata: {\"type\":\"content_bl".to_string(),
            ])
        });
        let (chunks, _) = drain(
            vec![("provider", "anthropic"), ("base_url", &an.base), ("key", "k")],
            "ait stream cut anthropic",
        );
        assert_eq!(chunks, vec!["Par".to_string()]);

        // Ollama: a half NDJSON line at the end is reported, after the text that did arrive
        let ol = Fake::start(|_| {
            Reply::sse(vec![
                "{\"message\":{\"content\":\"Ok\"},\"done\":false}\n".to_string(),
                "{\"message\":{\"cont".to_string(),
            ])
        });
        let (chunks, err) = drain(
            vec![("provider", "ollama"), ("base_url", &ol.base), ("model", "m")],
            "ait stream cut ollama",
        );
        assert_eq!(chunks, vec!["Ok".to_string()]);
        assert!(err
            .expect("a cut NDJSON line is an error")
            .contains("unexpected response"));

        // a non-stream error page instead of events
        let html = Fake::start(|_| Reply::text(503, "text/html", "<html>Service Unavailable</html>"));
        let (chunks, err) = drain(
            vec![
                ("provider", "openai_compatible"),
                ("base_url", &html.base),
                ("key", "k"),
            ],
            "ait stream html",
        );
        assert!(chunks.is_empty());
        assert!(err.expect("an HTML page is an error").contains("Service Unavailable"));
    }

    // --- tools (was test_agent_action_and_observation) ----------------------------------------

    #[test]
    fn tool_registry_register_list_call_and_refuse() {
        use killer_native::tool_calling::{builtin_tool_call, builtin_tool_list, builtin_tool_register, registry};
        let s = |x: &str| Value::Str(x.to_string().into());
        let out = builtin_tool_register(&[s("ait_lookup"), s("Look a word up in the AIT glossary")]).unwrap();
        assert_eq!(text(&out), "Tool registered: 'ait_lookup'");
        let list = text(&builtin_tool_list(&[]).unwrap());
        assert!(
            list.contains("ait_lookup  calls=0  Look a word up in the AIT glossary"),
            "{}",
            list
        );
        assert!(list.contains("parse_json") && list.contains("vmem_store"), "{}", list);
        // the tools prompt shown to a model lists the new tool and the call protocol
        let prompt = registry().lock().unwrap().tools_prompt();
        assert!(
            prompt.contains("TOOL_CALL: {\"name\":\"tool_name\",\"args\":[\"arg1\",\"arg2\"]}"),
            "{}",
            prompt
        );
        assert!(
            prompt.contains("ait_lookup — Look a word up in the AIT glossary (no args)"),
            "{}",
            prompt
        );

        // an action and its observation: parse_json runs for real
        let before = registry().lock().unwrap().tools["parse_json"].call_count;
        let obs = text(&builtin_tool_call(&[s("parse_json"), s(r#"{"city":"Paris","pop":2.1}"#)]).unwrap());
        assert!(obs.contains("Paris") && obs.contains("2.1"), "{}", obs);
        assert_eq!(registry().lock().unwrap().tools["parse_json"].call_count, before + 1);

        // a registered tool with no implementation, an unknown tool, a sensitive tool: refusals
        assert_eq!(
            text(&builtin_tool_call(&[s("ait_lookup"), s("x")]).unwrap()),
            "Error: unknown tool 'ait_lookup'"
        );
        assert_eq!(
            text(&builtin_tool_call(&[s("ait_no_such_tool")]).unwrap()),
            "Error: unknown tool 'ait_no_such_tool'"
        );
        let refused = text(&builtin_tool_call(&[s("readFile"), s("Cargo.toml")]).unwrap());
        assert!(refused.contains("not enabled"), "{}", refused);
        assert!(text(&builtin_tool_call(&[]).unwrap()).starts_with("Error: tool_call(name, args...)"));
    }

    // --- AIRuntime (ai_generate / ai_embed builtins) ------------------------------------------

    #[test]
    fn ai_runtime_reports_unknown_providers_and_empty_input() {
        use std::collections::HashMap;
        let mut rt = killer_native::ai::AIRuntime::new();
        let mut o = HashMap::new();
        o.insert("provider".to_string(), Value::Str("ait-nope".to_string().into()));
        let err = rt.ai_generate("ait runtime hello", o).unwrap_err();
        assert!(err.contains("Provider 'ait-nope' not found"), "{}", err);
        assert!(rt.ai_generate("", HashMap::new()).is_err());
        assert!(rt.ai_embed("", "m").is_err());
        assert!(rt.ai_classify("t", vec![], "m").is_err());
        assert!(rt.ai_extract("t", HashMap::new(), "m").is_err());
    }
}

// --- the whole stack from a Killer script (was test_full_ai_stack_integration / _ai_flow_scenario)

mod scripts {
    use super::fake_llm::{Fake, Reply};
    use killer_native::json_lang;
    use killer_native::value::Value;
    use std::sync::atomic::{AtomicUsize, Ordering};

    static NEXT: AtomicUsize = AtomicUsize::new(0);

    /// Run a script with `killer_super`, Ollama pointed at the fake server through OLLAMA_HOST.
    fn run(src: &str, ollama: &Fake) -> String {
        let path = std::env::temp_dir().join(format!(
            "killer_ait_{}_{}.killer",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::SeqCst)
        ));
        std::fs::write(&path, src).unwrap();
        let out = std::process::Command::new(env!("CARGO_BIN_EXE_killer_super"))
            .arg(&path)
            .arg("--run")
            .env("OLLAMA_HOST", format!("127.0.0.1:{}", ollama.port))
            .env_remove("OPENAI_API_KEY")
            .output()
            .unwrap();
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

    fn last_user_message(body: &str) -> String {
        let v = json_lang::parse(body).unwrap();
        let Value::Dict(d) = v else { panic!("{}", body) };
        let Some(Value::Array(msgs)) = d.get("messages") else {
            panic!("{}", body)
        };
        let Some(Value::Dict(m)) = msgs.get(msgs.len() - 1) else {
            panic!("{}", body)
        };
        match m.get("content") {
            Some(Value::Str(s)) => s.to_string(),
            _ => panic!("{}", body),
        }
    }

    #[test]
    fn rag_pipeline_retrieves_builds_the_prompt_and_asks_the_model() {
        let fake = Fake::start(|req| {
            let prompt = last_user_message(&req.body);
            // the "model" answers from the context it was given
            let answer = if prompt.contains("Reset password button") {
                "Open Settings, then Security, then Reset password."
            } else {
                "I do not know."
            };
            Reply::json(
                200,
                &format!(
                    r#"{{"model":"rag-fake","message":{{"role":"assistant","content":"{}"}},"done":true,"prompt_eval_count":40,"eval_count":9}}"#,
                    answer
                ),
            )
        });
        let src = r##"
DIM = 128
docs = [
  {"id": "accounts", "text": "To reset your password open the Settings page, choose Security and press the Reset password button. A link is emailed to you."},
  {"id": "shipping", "text": "Orders ship within two business days. Express delivery takes two days and standard delivery a week."}
]
store = vec_new(DIM)
for d in docs {
  i = 0
  for c in chunk_text(d["text"], 200, 20) {
    vec_add(store, d["id"] + "#" + str(i), mock_embed(c, DIM), {"text": c})
    i = i + 1
  }
}
q = "how do I reset my password?"
hits = vec_search(store, mock_embed(q, DIM), 2)
println(hits[0]["id"])
prompt = build_rag_prompt(q, hits)
println(count_tokens(prompt) > 20)
println(llm_complete("ollama", "rag-fake", "", prompt))
"##;
        let out = run(src, &fake);
        assert_eq!(
            out, "accounts#0\ntrue\nOpen Settings, then Security, then Reset password.",
            "{}",
            out
        );
        let r = fake.only_request();
        assert_eq!(r.path, "/api/chat");
        let sent = last_user_message(&r.body);
        assert!(
            sent.starts_with("Answer the question using only the context below."),
            "{}",
            sent
        );
        assert!(
            sent.contains("[1] To reset your password")
                && sent.ends_with("Question: how do I reset my password?\nAnswer:"),
            "{}",
            sent
        );
        assert!(r.header("authorization").is_none());
    }

    #[test]
    fn agent_loop_runs_a_tool_the_model_asked_for_and_returns_the_final_answer() {
        // round 1: the model asks for a tool; round 2 (it sees TOOL_RESULT): the final answer
        let fake = Fake::start(|req| {
            let prompt = last_user_message(&req.body);
            let content = if let Some(i) = prompt.find("TOOL_RESULT: ") {
                if prompt[i..].contains("Paris") {
                    "FINAL: the capital is Paris"
                } else {
                    "FINAL: tool failed"
                }
            } else {
                // an argument holding JSON text with quotes and a `]`
                r#"TOOL_CALL: {"name":"parse_json","args":["{\"capital\":\"Paris\",\"tags\":[\"a]\",\"b\"]}"]}"#
            };
            let content = json_lang::stringify(&Value::Str(content.to_string().into()), 0).unwrap();
            Reply::json(
                200,
                &format!(
                    r#"{{"message":{{"role":"assistant","content":{}}},"done":true}}"#,
                    content
                ),
            )
        });
        let src = r#"
fn ask(p) {
  return llm_complete("ollama", "agent-fake", "", p)
}
task = "What is the capital in the record? Tools: " + tool_list()
reply = ask(task)
rounds = 1
while starts_with(reply, "TOOL_CALL:") and rounds < 4 {
  call = json_parse(trim(replace(reply, "TOOL_CALL:", "")))
  result = tool_call(call["name"], call["args"][0])
  reply = ask(task + "\nTOOL_RESULT: " + str(result))
  rounds = rounds + 1
}
println(rounds)
println(reply)
"#;
        let out = run(src, &fake);
        assert_eq!(out, "2\nFINAL: the capital is Paris", "{}", out);
        let reqs = fake.requests();
        assert_eq!(reqs.len(), 2);
        assert!(
            last_user_message(&reqs[0].body).contains("parse_json"),
            "the tool list reached the model"
        );
        let second = last_user_message(&reqs[1].body);
        assert!(
            second.contains("TOOL_RESULT: ") && second.contains("Paris") && second.contains("a]"),
            "{}",
            second
        );
    }
}
