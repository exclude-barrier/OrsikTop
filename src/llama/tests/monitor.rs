//! `LlamaMonitor` state-machine tests against a mock HTTP backend.
use super::super::*;
use crate::testutil::{read_request_path, spawn_backend, write_response};
use serde_json::json;

#[test]
fn props_failure_retries_next_sample() {
    let mut monitor = LlamaMonitor::new("http://127.0.0.1:8080").unwrap();

    // A failed /props fetch must not extend the 30 s refresh window, so
    // the next sample retries while the cached props keep being shown.
    assert!(monitor.props_needs_refresh());
    monitor.apply_props_result(JsonOutcome::Unreachable("connect error".into()));
    assert!(monitor.props_dirty);
    assert!(monitor.props_needs_refresh());

    // A successful fetch clears the dirty flag and populates the cache.
    let props = json!({
        "model_name": "/models/Qwen3-4B-Q4_K_M.gguf",
        "total_slots": 2,
        "default_generation_settings": { "n_ctx": 4096 }
    });
    monitor.apply_props_result(JsonOutcome::Ok(props));
    assert!(!monitor.props_dirty);
    assert_eq!(monitor.props.model, "Qwen3-4B-Q4_K_M");
    assert_eq!(monitor.props.context_size, 4096);
    assert_eq!(monitor.props.total_slots, 2);
}

#[test]
fn local_mtp_is_shown_when_the_server_only_reports_types_none() {
    // Live shape on test-desktop: /props carries only
    // `speculative.types: "none"`, the CLI is launched with draft-mtp/8.
    // The server did not name a type, so the CLI fills it in.
    let mut monitor = LlamaMonitor::new("http://127.0.0.1:8081").unwrap();
    monitor.apply_props_result(JsonOutcome::Ok(json!({
        "default_generation_settings": {"params": {"speculative.types": "none"}}
    })));
    let mut stats = LlmStats {
        spec_enabled: monitor.props.spec_enabled,
        spec_is_mtp: monitor.props.spec_is_mtp,
        spec_n_max: monitor.props.spec_n_max,
        ..Default::default()
    };
    apply_local_spec_fallback(
        &monitor.props,
        &mut stats,
        LocalSpeculativeConfig {
            enabled: true,
            is_mtp: true,
            n_max: Some(8),
        },
    );
    assert!(stats.spec_enabled);
    assert!(stats.spec_is_mtp, "CLI draft-mtp must surface");
    assert_eq!(stats.spec_n_max, Some(8));
}

#[test]
fn named_mtp_type_implies_enabled_from_the_server_alone() {
    // A server that names draft-mtp but omits the `speculative` boolean
    // still means speculative decoding is on.
    let mut monitor = LlamaMonitor::new("http://127.0.0.1:8081").unwrap();
    monitor.apply_props_result(JsonOutcome::Ok(json!({
        "speculative.types": "draft-mtp"
    })));
    assert!(monitor.props.spec_enabled);
    assert!(monitor.props.spec_is_mtp);
}

#[test]
fn nested_type_none_takes_precedence_over_root_mtp() {
    // Documented precedence: the nested default_generation_settings wins
    // per field, so a nested `types: "none"` overrides a root draft-mtp.
    let mut monitor = LlamaMonitor::new("http://127.0.0.1:8081").unwrap();
    monitor.apply_props_result(JsonOutcome::Ok(json!({
        "speculative.types": "draft-mtp",
        "default_generation_settings": {"params": {"speculative.types": "none"}}
    })));
    assert!(!monitor.props.spec_is_mtp);
    assert!(!monitor.props.spec_named_type);
}

#[test]
fn standalone_n_max_zero_suppresses_local_mtp() {
    // An explicit server `speculative.n_max: 0` (no `speculative` boolean)
    // disables speculation: the CLI MTP must not override it.
    let mut monitor = LlamaMonitor::new("http://127.0.0.1:8081").unwrap();
    monitor.apply_props_result(JsonOutcome::Ok(json!({
        "params": {"speculative.n_max": 0}
    })));
    let mut stats = LlmStats {
        spec_enabled: monitor.props.spec_enabled,
        spec_is_mtp: monitor.props.spec_is_mtp,
        spec_n_max: monitor.props.spec_n_max,
        ..Default::default()
    };
    apply_local_spec_fallback(
        &monitor.props,
        &mut stats,
        LocalSpeculativeConfig {
            enabled: true,
            is_mtp: true,
            n_max: Some(8),
        },
    );
    assert!(!stats.spec_enabled);
    assert!(!stats.spec_is_mtp);
    assert_eq!(stats.spec_n_max, None);
}

#[test]
fn local_mtp_does_not_override_an_explicit_server_disable() {
    let mut monitor = LlamaMonitor::new("http://127.0.0.1:8081").unwrap();
    monitor.apply_props_result(JsonOutcome::Ok(json!({
        "speculative": false,
        "speculative.types": ""
    })));
    let mut stats = LlmStats {
        spec_enabled: monitor.props.spec_enabled,
        spec_is_mtp: monitor.props.spec_is_mtp,
        spec_n_max: monitor.props.spec_n_max,
        ..Default::default()
    };
    apply_local_spec_fallback(
        &monitor.props,
        &mut stats,
        LocalSpeculativeConfig {
            enabled: true,
            is_mtp: true,
            n_max: Some(8),
        },
    );
    assert!(!stats.spec_enabled);
    assert!(!stats.spec_is_mtp);
    assert_eq!(stats.spec_n_max, None);
}

#[test]
fn local_mtp_does_not_override_a_server_named_non_mtp_type() {
    let mut monitor = LlamaMonitor::new("http://127.0.0.1:8081").unwrap();
    monitor.apply_props_result(JsonOutcome::Ok(json!({
        "speculative": true,
        "speculative.types": "ngram"
    })));
    let mut stats = LlmStats {
        spec_enabled: monitor.props.spec_enabled,
        spec_is_mtp: monitor.props.spec_is_mtp,
        spec_n_max: monitor.props.spec_n_max,
        ..Default::default()
    };
    apply_local_spec_fallback(
        &monitor.props,
        &mut stats,
        LocalSpeculativeConfig {
            enabled: true,
            is_mtp: true,
            n_max: Some(8),
        },
    );
    assert!(stats.spec_enabled);
    assert!(!stats.spec_is_mtp, "server named a non-MTP type");
}

#[test]
fn successful_props_response_replaces_spec_state_instead_of_accumulating() {
    let mut monitor = LlamaMonitor::new("http://127.0.0.1:8080").unwrap();
    monitor.apply_props_result(JsonOutcome::Ok(json!({
        "model_name": "model-A",
        "speculative": true,
        "speculative.n_max": 3,
        "speculative.types": "draft-mtp"
    })));
    assert!(monitor.props.spec_enabled);
    assert!(monitor.props.spec_is_mtp);
    assert_eq!(monitor.props.spec_n_max, Some(3));

    // Explicit disable on the same endpoint (new model / restarted server):
    // the previous active state must be removed, not OR-ed into.
    monitor.apply_props_result(JsonOutcome::Ok(json!({
        "model_name": "model-B",
        "speculative": false,
        "speculative.n_max": 0,
        "speculative.types": ""
    })));
    assert!(!monitor.props.spec_enabled, "stale enabled flag");
    assert!(!monitor.props.spec_is_mtp, "stale mtp flag");
    assert_eq!(monitor.props.spec_n_max, None, "stale n_max");
    assert_eq!(monitor.props.model, "model-B");
}

#[test]
fn successful_props_response_adopts_a_changed_n_max() {
    let mut monitor = LlamaMonitor::new("http://127.0.0.1:8080").unwrap();
    monitor.apply_props_result(JsonOutcome::Ok(json!({
        "speculative": true,
        "params": {"speculative.n_max": 3}
    })));
    assert_eq!(monitor.props.spec_n_max, Some(3));
    monitor.apply_props_result(JsonOutcome::Ok(json!({
        "speculative": true,
        "params": {"speculative.n_max": 8}
    })));
    assert_eq!(monitor.props.spec_n_max, Some(8));
}

#[test]
fn props_without_spec_info_keeps_the_cached_state() {
    let mut monitor = LlamaMonitor::new("http://127.0.0.1:8080").unwrap();
    monitor.apply_props_result(JsonOutcome::Ok(json!({
        "speculative": true,
        "speculative.n_max": 4,
        "speculative.types": "draft-mtp"
    })));
    // An older response that says nothing about spec must not erase it...
    monitor.apply_props_result(JsonOutcome::Ok(json!({"model_name": "model-C"})));
    assert!(monitor.props.spec_enabled);
    assert!(monitor.props.spec_is_mtp);
    assert_eq!(monitor.props.spec_n_max, Some(4));

    // ...and neither must a failed refresh.
    monitor.apply_props_result(JsonOutcome::Unreachable("connect error".into()));
    assert!(monitor.props.spec_enabled);
    assert_eq!(monitor.props.spec_n_max, Some(4));
}

#[test]
fn default_generation_settings_takes_precedence_over_root() {
    let mut monitor = LlamaMonitor::new("http://127.0.0.1:8080").unwrap();
    monitor.apply_props_result(JsonOutcome::Ok(json!({
        "speculative": true,
        "speculative.n_max": 3,
        "default_generation_settings": {
            "speculative": false,
            "speculative.n_max": 0
        }
    })));
    assert!(!monitor.props.spec_enabled, "nested disable must win");
    assert_eq!(monitor.props.spec_n_max, None);

    // Root fields fill what the nested variant does not mention.
    monitor.apply_props_result(JsonOutcome::Ok(json!({
        "speculative": true,
        "speculative.n_max": 6,
        "default_generation_settings": {"n_ctx": 4096}
    })));
    assert!(monitor.props.spec_enabled);
    assert_eq!(monitor.props.spec_n_max, Some(6));
}

#[test]
fn local_spec_config_is_cached_within_the_refresh_window() {
    // A non-loopback endpoint never triggers the /proc scan: the result
    // is None and the window starts on the first call. A second call
    // within the window returns the cached None without rescanning
    // (the timestamp is unchanged, proving no new scan ran).
    let mut monitor = LlamaMonitor::new("http://10.0.0.7:9090").unwrap();
    assert!(monitor.local_spec_config().is_none());
    let first = monitor.local_spec_scanned_at.expect("scan timestamp set");
    assert!(monitor.local_spec_config().is_none());
    assert_eq!(
        monitor.local_spec_scanned_at,
        Some(first),
        "cached value, no rescan"
    );
}

#[test]
fn slots_outcome_maps_to_error_or_counters() {
    let monitor = LlamaMonitor::new("http://127.0.0.1:8080").unwrap();

    // A failed /slots fetch degrades gracefully: it sets slots_error and
    // does not touch the previous-slot counters or mark the slot set
    // unavailable.
    let mut stats = LlmStats::default();
    let slots = monitor.apply_slots_outcome(&mut stats, JsonOutcome::Http(StatusCode::NOT_FOUND));
    assert!(slots.is_none());
    assert!(!stats.slots_available);
    assert_eq!(stats.slots_error, "/slots returned HTTP 404 Not Found");

    let mut stats = LlmStats::default();
    let slots = monitor.apply_slots_outcome(
        &mut stats,
        JsonOutcome::Unreachable("connection refused".into()),
    );
    assert!(slots.is_none());
    assert!(!stats.slots_available);
    assert_eq!(stats.slots_error, "cannot reach /slots: connection refused");

    // A valid /slots payload populates the counters and clears any error.
    let value = json!([{ "id": 0, "task_id": 1, "state": "busy" }]);
    let mut stats = LlmStats::default();
    let slots = monitor.apply_slots_outcome(&mut stats, JsonOutcome::Ok(value));
    assert!(slots.is_some());
    assert!(stats.slots_available);
    assert_eq!(stats.slot_count, 1);
    assert!(stats.slots_error.is_empty());
}

#[test]
fn sample_reads_strata_json_metrics_end_to_end() {
    use std::io::Write as _;
    use std::net::TcpListener;
    use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let addr = listener.local_addr().unwrap();
    let stop = Arc::new(AtomicBool::new(false));
    let flag = Arc::clone(&stop);
    let metrics_calls = Arc::new(AtomicU32::new(0));
    let calls = Arc::clone(&metrics_calls);
    std::thread::spawn(move || {
        let deadline = Instant::now() + Duration::from_secs(10);
        while !flag.load(Ordering::Relaxed) && Instant::now() < deadline {
            match listener.accept() {
                Ok((mut stream, _)) => {
                    let path = read_request_path(&mut stream).unwrap_or_default();
                    let body = if path.contains("/props") {
                        r#"{"default_generation_settings":{"n_ctx":4096},"total_slots":1,"model_alias":"strata-model"}"#.to_string()
                    } else if path.contains("/slots") {
                        r#"[{"id":0,"n_ctx":4096,"is_processing":false}]"#.to_string()
                    } else if path.contains("/metrics") {
                        let n = u64::from(calls.fetch_add(1, Ordering::SeqCst) + 1);
                        // First sample reports an active decode phase; the
                        // second is idle. The phase gates whether a live
                        // decode rate is surfaced at all.
                        let (state, tok_s) = if n == 1 {
                            ("generating", "42.0")
                        } else {
                            ("idle", "null")
                        };
                        format!(
                            r#"{{"engine":{{"model":"strata"}},"live":{{"state":"{state}","queued":0,"tok_s":{tok_s}}},"requests_kept":1,"totals":{{"since":1.0,"prompt_tokens":{},"output_tokens":{},"prompt_ms":1000.0,"decode_ms":500.0,"drafts_offered":40,"drafts_accepted":30}}}}"#,
                            1000 * n,
                            250 * n
                        )
                    } else {
                        "{}".to_string()
                    };
                    let response = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                            body.len(),
                            body
                        );
                    let _ = stream.write_all(response.as_bytes());
                    let _ = stream.flush();
                }
                Err(ref err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                    std::thread::sleep(Duration::from_millis(2));
                }
                Err(_) => break,
            }
        }
    });

    let mut monitor = LlamaMonitor::new(&format!("http://{addr}")).unwrap();
    let first = monitor.sample();
    assert!(first.connected, "strata server must be connected");
    assert!(
        first.metrics_available,
        "strata JSON /metrics must be available, error={:?}",
        first.error
    );
    assert_eq!(first.error, "", "no metrics-off error expected");
    assert_eq!(first.model, "strata-model");
    assert_eq!(
        first.backend,
        crate::domain::ServerBackend::Strata,
        "a recognised Strata body must be identified as Strata"
    );
    assert_eq!(first.prompt_total, Some(1000.0));
    assert_eq!(first.generated_total, Some(250.0));
    // Lifetime averages from totals + ms-derived seconds.
    assert_eq!(first.prompt_avg_tps, Some(1000.0));
    assert_eq!(first.generation_avg_tps, Some(500.0));
    // The live decode rate is Strata's authoritative windowed value, not a
    // counter delta; Strata has no instantaneous prefill rate.
    assert_eq!(first.generation_tps, Some(42.0));
    assert_eq!(first.generation_rate_source, Some(RateSource::StrataWindow));
    assert_eq!(first.prompt_tps, None);
    assert_eq!(first.prompt_rate_source, None);
    assert!(first.slots_available);
    assert_eq!(first.slot_count, 1);

    // Idle: no stale decode speed is carried over.
    let second = monitor.sample();
    assert!(second.metrics_available);
    assert_eq!(second.prompt_total, Some(2000.0));
    assert_eq!(second.generation_tps, None);
    assert_eq!(second.prompt_tps, None);

    stop.store(true, Ordering::Relaxed);
}

#[test]
fn a_wire_format_switch_resets_the_counter_baseline() {
    use std::io::Write as _;
    use std::net::TcpListener;
    use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let addr = listener.local_addr().unwrap();
    let stop = Arc::new(AtomicBool::new(false));
    let flag = Arc::clone(&stop);
    let calls = Arc::new(AtomicU32::new(0));
    let calls_flag = Arc::clone(&calls);
    std::thread::spawn(move || {
        let deadline = Instant::now() + Duration::from_secs(10);
        while !flag.load(Ordering::Relaxed) && Instant::now() < deadline {
            match listener.accept() {
                Ok((mut stream, _)) => {
                    let path = read_request_path(&mut stream).unwrap_or_default();
                    // /slots uses the exact Strata shape (no counters), so
                    // the slot path must abstain and the counter baseline
                    // (not a fabricated slot zero) is the only live-rate
                    // source under test.
                    let response = if path.contains("/props") {
                        let body = r#"{"default_generation_settings":{"n_ctx":4096},"total_slots":1,"model_alias":"m"}"#;
                        format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}", body.len(), body)
                    } else if path.contains("/slots") {
                        let body = r#"[{"id":0,"n_ctx":4096,"is_processing":false}]"#;
                        format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}", body.len(), body)
                    } else if path.contains("/metrics") {
                        let n = calls_flag.fetch_add(1, Ordering::SeqCst);
                        let body = if n == 0 {
                            // First: a Strata sample with tiny counters.
                            r#"{"engine":{},"live":{"state":"idle"},"requests_kept":1,"totals":{"since":1.0,"prompt_tokens":5,"output_tokens":5,"prompt_ms":1000.0,"decode_ms":1000.0}}"#.to_string()
                        } else {
                            // Then: llama.cpp Prometheus with much larger counters.
                            "# fixture\nllamacpp:prompt_tokens_total 100000\nllamacpp:tokens_predicted_total 100000\nllamacpp:prompt_seconds_total 10\nllamacpp:tokens_predicted_seconds_total 10\n".to_string()
                        };
                        format!("HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}", body.len(), body)
                    } else {
                        "HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}"
                            .to_string()
                    };
                    let _ = stream.write_all(response.as_bytes());
                    let _ = stream.flush();
                }
                Err(ref err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                    std::thread::sleep(Duration::from_millis(2));
                }
                Err(_) => break,
            }
        }
    });

    let mut monitor = LlamaMonitor::new(&format!("http://{addr}")).unwrap();
    let strata = monitor.sample();
    assert!(strata.metrics_available);
    assert!(strata.slots_available);
    assert_eq!(strata.prompt_total, Some(5.0));
    assert_eq!(strata.prompt_tps, None);
    assert_eq!(strata.generation_tps, None);

    // Switching to Prometheus must not diff the llama counter against the
    // Strata baseline (which would read as a huge spike). The counter-less
    // /slots abstains, so a `None` proves the counter baseline was reset; a
    // leaked baseline would produce `Some(≈100000/seconds)`.
    let prometheus = monitor.sample();
    assert!(prometheus.metrics_available);
    assert_eq!(prometheus.prompt_total, Some(100000.0));
    assert_eq!(prometheus.generation_avg_tps, Some(10000.0));
    assert_eq!(
        prometheus.prompt_tps, None,
        "baseline must reset across a wire-format switch"
    );
    assert_eq!(
        prometheus.generation_tps, None,
        "baseline must reset across a wire-format switch"
    );

    stop.store(true, Ordering::Relaxed);
}

#[test]
fn sample_keeps_strata_context_occupancy_unknown_but_tracks_progress() {
    use std::io::Write as _;
    use std::net::TcpListener;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let addr = listener.local_addr().unwrap();
    let stop = Arc::new(AtomicBool::new(false));
    let flag = Arc::clone(&stop);
    std::thread::spawn(move || {
        let deadline = Instant::now() + Duration::from_secs(10);
        while !flag.load(Ordering::Relaxed) && Instant::now() < deadline {
            match listener.accept() {
                Ok((mut stream, _)) => {
                    let path = read_request_path(&mut stream).unwrap_or_default();
                    // /props has no n_ctx and /slots is Strata 0.1.40-shaped
                    // (no counters, no occupancy); /metrics carries the
                    // engine capacity and live active-request progress.
                    let body = if path.contains("/props") {
                        r#"{"total_slots":1,"model_alias":"strata-model"}"#.to_string()
                    } else if path.contains("/slots") {
                        r#"[{"id":0,"is_processing":true}]"#.to_string()
                    } else if path.contains("/metrics") {
                        r#"{"engine":{"max_context":196608},"live":{"state":"generating","prompt_tokens":500,"generated":20,"tok_s":42.0},"requests_kept":1,"totals":{"since":1.0,"prompt_tokens":5,"output_tokens":5,"prompt_ms":1000.0,"decode_ms":1000.0}}"#.to_string()
                    } else {
                        "{}".to_string()
                    };
                    let response = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                            body.len(),
                            body
                        );
                    let _ = stream.write_all(response.as_bytes());
                    let _ = stream.flush();
                }
                Err(ref err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                    std::thread::sleep(Duration::from_millis(2));
                }
                Err(_) => break,
            }
        }
    });

    let mut monitor = LlamaMonitor::new(&format!("http://{addr}")).unwrap();
    let stats = monitor.sample();
    assert!(stats.connected && stats.metrics_available);
    // Capacity comes from the Strata engine when /props omitted n_ctx.
    assert_eq!(stats.context_size, 196608);
    // Occupancy is not fabricated from the active request length.
    assert_eq!(stats.context_used, None);
    // Active request progress is surfaced from the already-fetched /metrics.
    assert_eq!(stats.request_prompt_tokens, Some(500));
    assert_eq!(stats.request_generated_tokens, Some(20));
    assert_eq!(stats.generation_tps, Some(42.0));

    stop.store(true, Ordering::Relaxed);
}

#[test]
fn metric_counter_absence_does_not_poison_the_baseline() {
    let mut monitor = LlamaMonitor::new("http://127.0.0.1:8080").unwrap();
    let mut stats = LlmStats {
        prompt_total: Some(1000.0),
        ..Default::default()
    };
    monitor.update_metric_counters(&mut stats, Instant::now());

    // Partial payload: the prompt counter is absent this sample.
    let mut stats = LlmStats {
        prompt_total: None,
        ..Default::default()
    };
    let live = monitor.update_metric_counters(&mut stats, Instant::now());
    assert_eq!(live.0, None, "absent counter -> unavailable rate");

    // It reappears: the absent sample must not be stored as a `0` baseline,
    // so this establishes a fresh baseline instead of a huge spike.
    std::thread::sleep(std::time::Duration::from_millis(2));
    let mut stats = LlmStats {
        prompt_total: Some(1100.0),
        ..Default::default()
    };
    let live = monitor.update_metric_counters(&mut stats, Instant::now());
    assert_eq!(live.0, None, "reappearance must re-baseline, never spike");
}

#[test]
fn sample_uses_strata_live_prompt_not_new_slots_occupancy_for_request() {
    // Newer Strata: /slots carries only the occupancy (`n_prompt_tokens`),
    // /metrics `live` carries the active request's prompt length. REQUEST
    // prompt must come from the request field, CTX from the occupancy —
    // the two must never collapse into the same figure.
    let backend = spawn_backend(|path, _n| {
        let body = if path.contains("/props") {
            r#"{"total_slots":1,"model_alias":"strata-model"}"#.to_string()
        } else if path.contains("/slots") {
            include_str!("../../../tests/fixtures/slots_strata_new.json").to_string()
        } else if path.contains("/metrics") {
            r#"{"engine":{"max_context":196608},"live":{"state":"reading","prompt_tokens":2048,"generated":0},"requests_kept":1,"totals":{"since":1.0,"prompt_tokens":5,"output_tokens":5,"prompt_ms":1000.0,"decode_ms":1000.0}}"#.to_string()
        } else {
            "{}".to_string()
        };
        (200, "application/json", body)
    });
    let mut monitor = LlamaMonitor::new(backend.base()).unwrap();
    let stats = monitor.sample();
    assert!(stats.connected && stats.metrics_available);
    assert_eq!(stats.context_used, Some(113274));
    assert_eq!(stats.request_prompt_tokens, Some(2048));
    assert_eq!(stats.request_generated_tokens, Some(0));
}

#[test]
fn spec_acceptance_computes_from_deltas_and_holds_after_quiet() {
    let mut monitor = LlamaMonitor::new("http://127.0.0.1:8080").unwrap();

    let mut stats = LlmStats {
        spec_draft_tokens: Some(200.0),
        spec_accepted_tokens: Some(140.0),
        ..Default::default()
    };
    monitor.update_metric_counters(&mut stats, Instant::now());

    // Second sample: 100 new draft tokens, 60 accepted -> 60%.
    let mut stats = LlmStats {
        spec_draft_tokens: Some(300.0),
        spec_accepted_tokens: Some(200.0),
        ..Default::default()
    };
    monitor.update_metric_counters(&mut stats, Instant::now());
    assert_eq!(stats.spec_acceptance_pct, Some(60.0));

    // Third sample with no new draft tokens: the last value is held for
    // SPEC_ACCEPTANCE_HOLD instead of dropping to None.
    let mut stats = LlmStats {
        spec_draft_tokens: Some(300.0),
        spec_accepted_tokens: Some(200.0),
        ..Default::default()
    };
    monitor.update_metric_counters(&mut stats, Instant::now());
    assert_eq!(stats.spec_acceptance_pct, Some(60.0));
}

#[test]
fn spec_acceptance_expires_after_the_hold_window() {
    let mut monitor = LlamaMonitor::new("http://127.0.0.1:8080").unwrap();

    let mut stats = LlmStats {
        spec_draft_tokens: Some(100.0),
        spec_accepted_tokens: Some(50.0),
        ..Default::default()
    };
    monitor.update_metric_counters(&mut stats, Instant::now());
    let mut stats = LlmStats {
        spec_draft_tokens: Some(200.0),
        spec_accepted_tokens: Some(100.0),
        ..Default::default()
    };
    monitor.update_metric_counters(&mut stats, Instant::now());
    assert_eq!(stats.spec_acceptance_pct, Some(50.0));

    let mut stats = LlmStats {
        spec_draft_tokens: Some(200.0),
        spec_accepted_tokens: Some(100.0),
        ..Default::default()
    };
    let expired = Instant::now() - (SPEC_ACCEPTANCE_HOLD + Duration::from_secs(1));
    monitor.last_spec_acceptance_at = Some(expired);
    monitor.update_metric_counters(&mut stats, Instant::now());
    assert_eq!(stats.spec_acceptance_pct, None);
}

#[test]
fn spec_acceptance_clamps_to_hundred_percent() {
    let mut monitor = LlamaMonitor::new("http://127.0.0.1:8080").unwrap();

    let mut stats = LlmStats {
        spec_draft_tokens: Some(100.0),
        spec_accepted_tokens: Some(100.0),
        ..Default::default()
    };
    monitor.update_metric_counters(&mut stats, Instant::now());

    // Accepted delta larger than the draft delta must clamp, not exceed.
    let mut stats = LlmStats {
        spec_draft_tokens: Some(200.0),
        spec_accepted_tokens: Some(250.0),
        ..Default::default()
    };
    monitor.update_metric_counters(&mut stats, Instant::now());
    assert_eq!(stats.spec_acceptance_pct, Some(100.0));
}

#[test]
fn spec_counter_reset_does_not_create_fake_acceptance() {
    let mut monitor = LlamaMonitor::new("http://127.0.0.1:8080").unwrap();

    let mut stats = LlmStats {
        spec_draft_tokens: Some(1000.0),
        spec_accepted_tokens: Some(900.0),
        ..Default::default()
    };
    monitor.update_metric_counters(&mut stats, Instant::now());

    // Server restart: counters reset below the previous values. No draft
    // progress and no fresh hold -> no acceptance value, no NaN.
    let mut stats = LlmStats {
        spec_draft_tokens: Some(10.0),
        spec_accepted_tokens: Some(5.0),
        ..Default::default()
    };
    monitor.update_metric_counters(&mut stats, Instant::now());
    assert_eq!(stats.spec_acceptance_pct, None);
}

#[test]
fn missing_slots_and_activity_fields_leave_the_phase_unknown() {
    // CFA-88: /slots 404 and a /metrics body without
    // `requests_processing`: nothing proves the server is idle, so the
    // phase is UNKNOWN. Once the gauge reports a real 0 it is IDLE.
    use crate::domain::ActivityPhase;
    let backend = spawn_backend(|path, n| {
        if path.contains("/slots") {
            return (404, "text/plain", "not found".to_string());
        }
        if path.contains("/metrics") {
            let mut body = "llamacpp:prompt_tokens_total 10\n".to_string();
            if n > 0 {
                body.push_str("llamacpp:requests_processing 0\n");
            }
            return (200, "text/plain", body);
        }
        (200, "application/json", r#"{"total_slots":1}"#.to_string())
    });
    let mut monitor = LlamaMonitor::new(backend.base()).unwrap();
    let first = monitor.sample();
    assert!(first.connected && first.metrics_available && !first.slots_available);
    assert_eq!(activity_phase(&first), Some(ActivityPhase::Unknown));
    let second = monitor.sample();
    assert_eq!(second.active_requests, Some(0.0));
    assert_eq!(activity_phase(&second), Some(ActivityPhase::Idle));
}

#[test]
fn a_missing_props_endpoint_leaves_the_model_unknown_but_keeps_telemetry() {
    // /props 404 while /metrics and /slots answer: the server is still
    // reachable, so metric and slot telemetry must stay available and the
    // model stays unknown rather than guessed.
    let backend = spawn_backend(|path, _n| {
        if path.contains("/props") {
            (
                404,
                "application/json",
                "{\"error\":\"not found\"}".to_string(),
            )
        } else if path.contains("/metrics") {
            (
                200,
                "text/plain",
                include_str!("../../../tests/fixtures/metrics_current.prom").to_string(),
            )
        } else if path.contains("/slots") {
            (
                200,
                "application/json",
                include_str!("../../../tests/fixtures/slots_idle.json").to_string(),
            )
        } else {
            (404, "text/plain", String::new())
        }
    });
    let mut monitor = LlamaMonitor::new(backend.base()).unwrap();
    let stats = monitor.sample();

    assert!(stats.connected);
    assert!(stats.metrics_available);
    assert!(stats.slots_available);
    assert_eq!(stats.prompt_total, Some(12000.0));
    assert_eq!(stats.model, UNKNOWN_MODEL_LABEL, "no props -> no model");
    // Capacity still comes from the /slots payload, not from a guess.
    assert_eq!(stats.context_size, 196608);
    assert_eq!(stats.slot_count, 1);
}

#[test]
fn a_missing_slots_endpoint_keeps_metrics_visible() {
    // /slots 404 while /metrics answers: metric-derived values stay real,
    // the slot-derived values stay unavailable (never a fabricated zero).
    let backend = spawn_backend(|path, _n| {
        if path.contains("/props") {
            (
                200,
                "application/json",
                include_str!("../../../tests/fixtures/props.json").to_string(),
            )
        } else if path.contains("/metrics") {
            (
                200,
                "text/plain",
                include_str!("../../../tests/fixtures/metrics_current.prom").to_string(),
            )
        } else {
            (404, "application/json", "[]".to_string())
        }
    });
    let mut monitor = LlamaMonitor::new(backend.base()).unwrap();
    let stats = monitor.sample();

    assert!(stats.connected);
    assert!(stats.metrics_available);
    assert!(!stats.slots_available);
    assert_eq!(stats.prompt_total, Some(12000.0));
    assert!(
        stats.slots_error.contains("404"),
        "the /slots failure must be surfaced: {:?}",
        stats.slots_error
    );
    assert_eq!(stats.model, "Qwen3.8-27B-UD-Q4_K_M");
    // Context size is seeded by /props; occupancy stays unknown.
    assert_eq!(stats.context_size, 196608);
    assert_eq!(stats.context_used, None);
    assert_eq!(stats.slot_count, 0);
}

#[test]
fn unrecognized_metrics_json_goes_unavailable_and_recovers_without_a_spike() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    // Sequence: valid llama.cpp -> unrecognised JSON -> valid llama.cpp
    // with a larger counter. The invalid sample must clear availability and
    // drop the counter baseline so recovery cannot report a delta averaged
    // across the gap.
    let metrics_calls = Arc::new(AtomicUsize::new(0));
    let calls = Arc::clone(&metrics_calls);
    let backend = spawn_backend(move |path, _n| {
        if path.contains("/metrics") {
            let index = calls.fetch_add(1, Ordering::SeqCst);
            if index == 1 {
                (
                    200,
                    "application/json",
                    "{\"unexpected\": true}".to_string(),
                )
            } else {
                (
                    200,
                    "text/plain",
                    format!(
                        "llamacpp:prompt_tokens_total {}\n",
                        12000 + 50 * index as u64
                    ),
                )
            }
        } else if path.contains("/slots") {
            (
                200,
                "application/json",
                "[{\"id\":0,\"n_ctx\":4096,\"is_processing\":false}]".to_string(),
            )
        } else {
            (
                200,
                "application/json",
                "{\"model_name\":\"m\",\"total_slots\":1}".to_string(),
            )
        }
    });
    let mut monitor = LlamaMonitor::new(backend.base()).unwrap();

    let first = monitor.sample();
    assert!(first.metrics_available);
    assert_eq!(first.prompt_total, Some(12000.0));
    assert_eq!(
        first.prompt_tps, None,
        "first sample only sets the baseline"
    );

    thread::sleep(Duration::from_millis(2));

    let invalid = monitor.sample();
    assert!(!invalid.metrics_available);
    assert_eq!(invalid.prompt_total, None, "no fabricated zero");
    assert_eq!(invalid.prompt_tps, None);
    assert_eq!(invalid.backend, crate::domain::ServerBackend::Unknown);
    assert!(
        invalid.error.contains("unrecognized JSON"),
        "the reason must be format-specific: {:?}",
        invalid.error
    );

    thread::sleep(Duration::from_millis(2));

    let recovered = monitor.sample();
    assert!(recovered.metrics_available);
    assert_eq!(recovered.prompt_total, Some(12100.0));
    assert_eq!(
        recovered.prompt_tps, None,
        "the baseline was dropped during the invalid sample; recovery re-baselines"
    );
}

#[test]
fn a_prometheus_counter_reset_after_a_restart_is_unavailable_then_recovers() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    // A restarted llama.cpp restarts every cumulative counter at zero. That
    // is a reset, not a negative rate: the live value must be unavailable,
    // and the renewed climb establishes a fresh baseline.
    let metrics_calls = Arc::new(AtomicUsize::new(0));
    let calls = Arc::clone(&metrics_calls);
    let backend = spawn_backend(move |path, _n| {
        if path.contains("/metrics") {
            let index = calls.fetch_add(1, Ordering::SeqCst);
            let body = match index {
                    0 => "llamacpp:prompt_tokens_total 12000\nllamacpp:prompt_seconds_total 12\nllamacpp:tokens_predicted_total 800\nllamacpp:tokens_predicted_seconds_total 20\n".to_string(),
                    1 => "llamacpp:prompt_tokens_total 0\nllamacpp:tokens_predicted_total 0\n".to_string(),
                    _ => "llamacpp:prompt_tokens_total 200\nllamacpp:tokens_predicted_total 50\n".to_string(),
                };
            (200, "text/plain", body)
        } else if path.contains("/slots") {
            // Counter-less /slots: the aggregate /metrics delta is the only
            // live-rate source under test.
            (
                200,
                "application/json",
                "[{\"id\":0,\"n_ctx\":4096,\"is_processing\":false}]".to_string(),
            )
        } else {
            (
                200,
                "application/json",
                "{\"model_name\":\"m\",\"total_slots\":1}".to_string(),
            )
        }
    });
    let mut monitor = LlamaMonitor::new(backend.base()).unwrap();

    let first = monitor.sample();
    assert!(first.metrics_available);
    assert_eq!(first.prompt_total, Some(12000.0));
    // Lifetime averages are unaffected by the reset semantics.
    assert_eq!(first.prompt_avg_tps, Some(1000.0));
    assert_eq!(first.generation_avg_tps, Some(40.0));
    assert_eq!(first.prompt_tps, None);

    thread::sleep(Duration::from_millis(2));

    let restarted = monitor.sample();
    assert_eq!(restarted.prompt_total, Some(0.0));
    assert_eq!(restarted.prompt_tps, None, "a counter reset is not a rate");
    assert_eq!(restarted.generation_tps, None);

    thread::sleep(Duration::from_millis(2));

    let recovered = monitor.sample();
    assert_eq!(recovered.prompt_total, Some(200.0));
    assert!(
        recovered.prompt_tps.is_some_and(|rate| rate > 0.0),
        "a counter climbing from the new baseline is a real rate: {:?}",
        recovered.prompt_tps
    );
}

#[test]
fn legacy_llama_metric_names_are_accepted_as_fallbacks() {
    let backend = spawn_backend(|path, _n| {
        if path.contains("/metrics") {
            (
                200,
                "text/plain",
                include_str!("../../../tests/fixtures/metrics_legacy_names.prom").to_string(),
            )
        } else if path.contains("/slots") {
            (
                200,
                "application/json",
                "[{\"id\":0,\"n_ctx\":4096,\"is_processing\":false}]".to_string(),
            )
        } else {
            (
                200,
                "application/json",
                "{\"model_name\":\"legacy\",\"total_slots\":1}".to_string(),
            )
        }
    });
    let mut monitor = LlamaMonitor::new(backend.base()).unwrap();
    let stats = monitor.sample();

    assert!(stats.metrics_available);
    assert_eq!(
        stats.prompt_total,
        Some(1000.0),
        "llamacpp:tokens_evaluated_total is a legacy prompt name"
    );
    assert_eq!(
        stats.generated_total,
        Some(250.0),
        "predicted_tokens_total is a legacy generation name"
    );
    // The legacy gauges are only a fallback average source when no seconds
    // counter is present.
    assert_eq!(stats.prompt_avg_tps, Some(0.0));
    assert_eq!(stats.generation_avg_tps, Some(0.0));
}

#[test]
fn an_invalid_props_refresh_keeps_the_cached_model() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    let props_calls = Arc::new(AtomicUsize::new(0));
    let calls = Arc::clone(&props_calls);
    let backend = spawn_backend(move |path, _n| {
        if path.contains("/metrics") {
            (
                200,
                "text/plain",
                "llamacpp:prompt_tokens_total 10\n".to_string(),
            )
        } else if path.contains("/slots") {
            (200, "application/json", "[]".to_string())
        } else {
            let index = calls.fetch_add(1, Ordering::SeqCst);
            if index == 0 {
                (
                    200,
                    "application/json",
                    "{\"model_name\":\"model-A\",\"default_generation_settings\":{\"n_ctx\":4096}}"
                        .to_string(),
                )
            } else {
                (200, "application/json", "this is not json".to_string())
            }
        }
    });
    let mut monitor = LlamaMonitor::new(backend.base()).unwrap();

    let first = monitor.sample();
    assert_eq!(first.model, "model-A");
    assert_eq!(first.context_size, 4096);

    // Force a /props refresh; the server now returns a malformed body.
    monitor.props_dirty = true;
    thread::sleep(Duration::from_millis(2));
    let second = monitor.sample();

    assert_eq!(
        second.model, "model-A",
        "a malformed refresh must not erase the cache"
    );
    assert_eq!(second.context_size, 4096);
    // The refresh stays pending so the next sample retries.
    assert!(monitor.props_dirty);
}

#[test]
fn a_loopback_endpoint_reaches_the_server_despite_the_ambient_proxy() {
    // A proxy env var without a matching NO_PROXY must not intercept
    // loopback traffic: the monitor reaches the local mock directly. The
    // proxy points at a dead port, so honoring it would fail the request.
    // Parallel tests stay deterministic: their loopback monitors bypass the
    // proxy too, and the http.rs unit tests pin their client with no_proxy.
    let backend = spawn_backend(|path, _n| {
        if path.contains("/metrics") {
            return (
                200,
                "text/plain",
                "llamacpp:prompt_tokens_total 10\n".to_string(),
            );
        }
        if path.contains("/slots") {
            return (
                200,
                "application/json",
                "[{\"id\":0,\"n_ctx\":1024}]".to_string(),
            );
        }
        (200, "application/json", r#"{"total_slots":1}"#.to_string())
    });
    // Prove the mock's accept loop is live before sampling: a probe
    // connection (served like any other request) removes the server
    // thread's start-up race from the assertion below.
    std::net::TcpStream::connect(backend.base().trim_start_matches("http://"))
        .expect("mock backend accepts connections");
    std::env::set_var("HTTP_PROXY", "http://127.0.0.1:1");
    std::env::set_var("HTTPS_PROXY", "http://127.0.0.1:1");
    let sampled = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let mut monitor = LlamaMonitor::new(backend.base()).unwrap();
        monitor.sample()
    }));
    std::env::remove_var("HTTP_PROXY");
    std::env::remove_var("HTTPS_PROXY");
    let stats = sampled.expect("sample must not panic");
    assert!(
        stats.connected,
        "a loopback endpoint must reach the local server despite the proxy env var"
    );
}

#[test]
fn rate_baselines_record_each_http_response_before_slow_props() {
    use std::net::TcpListener;

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let mut monitor = LlamaMonitor::new(&base).unwrap();

    thread::scope(|scope| {
        let props_sent = scope.spawn(|| {
            let mut streams = std::collections::HashMap::new();
            for _ in 0..3 {
                let (mut stream, _) = listener.accept().unwrap();
                let path = read_request_path(&mut stream).unwrap();
                streams.insert(path, stream);
            }
            write_response(
                &mut streams.remove("/metrics").unwrap(),
                200,
                "text/plain",
                "llamacpp:prompt_tokens_total 50\n",
            );
            thread::sleep(Duration::from_millis(100));
            write_response(
                &mut streams.remove("/slots").unwrap(),
                200,
                "application/json",
                "[]",
            );
            thread::sleep(Duration::from_millis(300));
            let sent = Instant::now();
            write_response(
                &mut streams.remove("/props").unwrap(),
                200,
                "application/json",
                "{}",
            );
            sent
        });

        let sample = monitor.sample();
        assert!(sample.metrics_available && sample.slots_available);
        let props_sent = props_sent.join().unwrap();
        let metrics_at = monitor.previous_metrics.at.unwrap();
        let slots_at = monitor.previous_slots.at.unwrap();
        assert!(metrics_at < slots_at && slots_at < props_sent);
    });
}

#[test]
fn unsupported_props_uses_the_refresh_window() {
    let mut monitor = LlamaMonitor::new("http://127.0.0.1:8080").unwrap();
    monitor.apply_props_result(JsonOutcome::Http(reqwest::StatusCode::NOT_FOUND));
    assert!(!monitor.props_needs_refresh());
    monitor.props.last_refresh = Some(Instant::now() - PROPS_REFRESH);
    assert!(monitor.props_needs_refresh());
}

#[test]
fn sglang_separates_live_rates_totals_and_context_capacity() {
    let backend = spawn_backend(|path, n| {
        if path != "/metrics" {
            return (404, "text/plain", String::new());
        }
        let running = if n == 0 { 3 } else { 0 };
        let generated = if n == 0 { 100 } else { 160 };
        let body = format!(
            r#"sglang:num_running_reqs{{priority="",model_name="Model \"A\""}} {running}
sglang:num_running_reqs{{priority="1",model_name="Model \"A\""}} {running}
sglang:num_queue_reqs{{priority=""}} 2
sglang:num_queue_reqs{{priority="1"}} 2
sglang:gen_throughput{{model_name="Model \"A\"",priority=""}} 24
sglang:prompt_tokens_total{{is_streaming="true"}} 20
sglang:prompt_tokens_total{{is_streaming="false"}} 40
sglang:cached_tokens_total{{cache_source="host"}} 10
sglang:cached_tokens_total{{cache_source="device"}} 15
sglang:generation_tokens_total {generated}
sglang:prefill_effective_tokens_total{{mode="input"}} 30
sglang:prefill_effective_tokens_total{{other_mode="input",mode="device_hit"}} 900
sglang:context_len{{engine_type="unified"}} 524288 1700000000000
sglang:max_total_num_tokens 529984
sglang:spec_verify_calls_total 50
sglang:spec_accept_length 3
sglang:spec_num_draft_tokens{{model_name="Model \"A\"",priority=""}} 4
sglang:spec_accept_rate{{priority="",model_name="Model \"A\""}} 0.519
llamacpp:spec_decode_num_drafts_total 7
"#
        );
        (200, "text/plain", body)
    });
    let mut monitor = LlamaMonitor::new(backend.base()).unwrap();

    let active = monitor.sample();
    assert!(active.connected && active.metrics_available);
    assert_eq!(active.backend, crate::domain::ServerBackend::Sglang);
    assert_eq!(active.model, "Model \"A\"");
    assert_eq!(active.active_requests, Some(3.0));
    assert_eq!(active.deferred_requests, Some(2.0));
    assert_eq!(active.generation_tps, Some(24.0));
    assert_eq!(active.generation_rate_source, Some(RateSource::SglangGauge));
    assert_eq!(active.generation_avg_tps, None);
    assert_eq!(active.generated_total, Some(100.0));
    assert_eq!(active.prompt_total, Some(60.0));
    assert_eq!(active.prompt_cached_total, Some(25.0));
    assert_eq!(active.prompt_tps, None);
    assert_eq!(
        monitor
            .sglang_prefill
            .back()
            .and_then(|(_, counters)| counters.values().next().copied()),
        Some(30.0)
    );
    assert_eq!(active.context_size, 524_288);
    assert_eq!(active.context_used, None);
    assert_eq!(active.context_high_watermark, None);
    assert!(active.spec_enabled);
    assert_eq!(active.spec_batch_acceptance_pct, Some(51.9));
    assert_eq!(active.spec_acceptance_pct, None);
    assert_eq!(active.spec_drafts_total, None);
    assert_eq!(active.spec_accepted_tokens, None);
    assert_eq!(active.spec_draft_tokens, None);

    let idle = monitor.sample();
    assert_eq!(idle.generated_total, Some(160.0));
    // Every rank reports zero running requests: a measured idle, not `—`.
    assert_eq!(idle.generation_tps, Some(0.0));
    assert_eq!(idle.spec_acceptance_pct, None);
    assert_eq!(idle.spec_batch_acceptance_pct, None);
}

#[test]
fn sglang_decode_uses_only_complete_rates_for_active_ranks() {
    let backend = spawn_backend(|path, n| {
        if path != "/metrics" {
            return (404, "text/plain", String::new());
        }

        let (rank_zero_rate, rank_one_running, rank_one_rate) = [
            (25, Some(1), Some(80)),
            (25, Some(0), Some(80)),
            (25, None, Some(80)),
            (25, Some(1), None),
            (0, Some(0), None),
        ][n];
        let mut body = format!(
            r#"sglang:num_running_reqs{{model_name="model",dp_rank="0",priority=""}} 1
sglang:num_running_reqs{{dp_rank="0",priority="1",model_name="model"}} 1
sglang:gen_throughput{{dp_rank="0",model_name="model"}} {rank_zero_rate}
"#
        );
        if let Some(running) = rank_one_running {
            body.push_str(&format!(
                "sglang:num_running_reqs{{dp_rank=\"1\",model_name=\"model\"}} {running}\n"
            ));
        }
        if let Some(rate) = rank_one_rate {
            body.push_str(&format!(
                "sglang:gen_throughput{{model_name=\"model\",dp_rank=\"1\"}} {rate}\n"
            ));
        }
        (200, "text/plain", body)
    });
    let mut monitor = LlamaMonitor::new(backend.base()).unwrap();

    for (running, decode_tps) in [
        (2.0, Some(105.0)),
        (1.0, Some(25.0)),
        (1.0, None),
        (2.0, None),
        (1.0, Some(0.0)),
    ] {
        let sample = monitor.sample();
        assert_eq!(sample.active_requests, Some(running));
        assert_eq!(sample.generation_tps, decode_tps);
    }
}

#[test]
fn sglang_prefill_window_handles_slow_polls_resets_and_missing_counters() {
    let mut monitor = LlamaMonitor::new("http://127.0.0.1:8080").unwrap();
    let start = Instant::now();
    let at = |seconds| start + Duration::from_secs(seconds);

    let series = |value| [(Vec::new(), value)].into_iter().collect();
    assert_eq!(monitor.sglang_prefill_rate(series(100.0), at(0)), None);
    assert_eq!(
        monitor.sglang_prefill_rate(series(180.0), at(8)),
        Some(10.0)
    );
    assert_eq!(
        monitor.sglang_prefill_rate(series(200.0), at(10)),
        Some(10.0)
    );
    assert_eq!(monitor.sglang_prefill_rate(series(5.0), at(11)), None);
    assert_eq!(
        monitor.sglang_prefill_rate(series(30.0), at(12)),
        Some(25.0)
    );
    assert_eq!(
        monitor.sglang_prefill_rate(Default::default(), at(13)),
        None
    );
    assert_eq!(monitor.sglang_prefill_rate(series(300.0), at(14)), None);
}

#[test]
fn vllm_uses_per_engine_deltas_and_keeps_cache_tokens_out_of_live_prefill() {
    let backend = spawn_backend(|path, sample| {
        if path != "/metrics" {
            return (404, "text/plain", String::new());
        }

        let (generated_a, generated_b) = [(50, 100), (55, 110), (1, 200), (2, 201)][sample];
        let mut body = String::new();
        for (engine, generated) in [generated_a, generated_b].into_iter().enumerate() {
            let labels = format!(r#"model_name="vLLM Test",engine="{engine}""#);
            body.push_str(&format!(
                r#"vllm:num_requests_running{{{labels}}} 1
vllm:num_requests_waiting{{{labels}}} 2
vllm:num_requests_waiting_by_reason{{{labels},reason="capacity"}} 2
vllm:prompt_tokens_total{{{labels}}} {}
vllm:prompt_tokens_cached_total{{{labels}}} {}
vllm:prompt_tokens_by_source_total{{{labels},source="local_compute"}} {}
vllm:generation_tokens_total{{{labels}}} {generated}
"#,
                100 + 100 * sample,
                50 + 90 * sample,
                50 + 10 * sample
            ));
        }
        (200, "text/plain", body)
    });

    let mut monitor = LlamaMonitor::new(backend.base()).unwrap();
    let first = monitor.sample();
    assert_eq!(first.backend, crate::domain::ServerBackend::Vllm);
    assert_eq!(first.model, "vLLM Test");
    assert_eq!(first.active_requests, Some(2.0));
    assert_eq!(first.deferred_requests, Some(4.0));
    assert_eq!(first.prompt_total, Some(200.0));
    assert_eq!(first.prompt_cached_total, Some(100.0));
    assert_eq!(first.generation_tps, None);

    let second = monitor.sample();
    let computed = second.prompt_tps.unwrap();
    let generated = second.generation_tps.unwrap();
    assert_eq!(second.prompt_rate_source, Some(RateSource::VllmCompute));
    assert_eq!(
        second.generation_rate_source,
        Some(RateSource::VllmGenerated)
    );
    // Two engines computed 20 prompt tokens and generated 15 tokens over
    // the same interval. The other 180 prompt tokens came from cache.
    assert!((computed / generated - 20.0 / 15.0).abs() < 1e-10);
    assert_eq!(second.generation_avg_tps, None);

    let reset = monitor.sample();
    assert_eq!(reset.generated_total, Some(201.0));
    assert_eq!(reset.generation_tps, None);
    assert!(reset.prompt_tps.is_some());
    assert!(monitor.sample().generation_tps.is_some());
}

#[test]
fn sglang_prefill_detects_a_rank_reset_hidden_by_the_total() {
    fn parse(body: &str) -> crate::sglang::PrefillCounters {
        parse_metrics_body(body).sglang.unwrap().prefill_tokens
    }
    let mut monitor = LlamaMonitor::new("http://127.0.0.1:8080").unwrap();
    let start = Instant::now();
    for (second, rank0, rank1, want) in [
        (0, 100, 200, None),
        (1, 120, 230, Some(50.0)),
        (2, 1, 500, None),
        (3, 10, 510, Some(19.0)),
    ] {
        let counters = parse(&format!(
            "sglang:prefill_effective_tokens_total{{mode=\"input\",dp_rank=\"0\"}} {rank0}\n\
             sglang:prefill_effective_tokens_total{{dp_rank=\"1\",mode=\"input\"}} {rank1}"
        ));
        assert_eq!(
            monitor.sglang_prefill_rate(counters, start + Duration::from_secs(second)),
            want
        );
    }
    let single_rank =
        parse("sglang:prefill_effective_tokens_total{dp_rank=\"0\",mode=\"input\"} 11");
    assert_eq!(
        monitor.sglang_prefill_rate(single_rank, start + Duration::from_secs(4)),
        None
    );
}

#[test]
fn busy_slot_between_decode_chunks_keeps_the_chunk_rate() {
    let mut monitor = LlamaMonitor::new("http://127.0.0.1:8080").unwrap();
    let slot = |prompt: u64| {
        vec![SlotCounter {
            slot_id: Some(0),
            task_id: Some(7),
            processing: Some(true),
            prompt_processed: Some(prompt),
            decoded: Some(0),
        }]
    };
    let start = Instant::now();
    let at = |ms: u64| start + Duration::from_millis(ms);

    assert_eq!(
        monitor.update_live_slot_throughput(slot(0), at(0)),
        (None, None)
    );
    // One 2048-token chunk finished after 1 s.
    assert_eq!(
        monitor.update_live_slot_throughput(slot(2048), at(1000)),
        (Some(2048.0), Some(0.0))
    );
    // Samples inside the next chunk see no movement: the chunk rate holds
    // instead of a fabricated 0 tok/s.
    assert_eq!(
        monitor.update_live_slot_throughput(slot(2048), at(1250)),
        (Some(2048.0), Some(0.0))
    );
    assert_eq!(
        monitor.update_live_slot_throughput(slot(2048), at(1500)),
        (Some(2048.0), Some(0.0))
    );
    // The next chunk lands after 2 s: averaged over the whole chunk.
    assert_eq!(
        monitor.update_live_slot_throughput(slot(4096), at(3000)),
        (Some(1024.0), Some(0.0))
    );
    // A slot stuck longer than the hold window reports zero again.
    assert_eq!(
        monitor.update_live_slot_throughput(slot(4096), at(9000)),
        (Some(0.0), Some(0.0))
    );
}

fn decode_slot(task: Option<i64>, processing: bool, decoded: Option<u64>) -> SlotCounter {
    SlotCounter {
        slot_id: Some(0),
        task_id: task,
        processing: Some(processing),
        prompt_processed: Some(0),
        decoded,
    }
}

#[test]
fn completion_split_separates_finished_and_continuing_decode() {
    use super::super::slots::{completion_split, CompletionSplit};
    let busy = |id, task, decoded| SlotCounter {
        slot_id: Some(id),
        ..decode_slot(Some(task), true, Some(decoded))
    };
    let idle = |id| SlotCounter {
        slot_id: Some(id),
        ..decode_slot(None, false, None)
    };

    // llama.cpp resets n_decoded when the request ends (same task id).
    assert_eq!(
        completion_split(
            &[decode_slot(Some(7), true, Some(520))],
            &[decode_slot(Some(7), false, Some(0))]
        ),
        Some(CompletionSplit {
            finished_before: 520,
            continuing: 0
        })
    );
    // A restarted idle slot reports no counters at all.
    assert_eq!(
        completion_split(&[busy(0, 7, 520)], &[idle(0)]),
        Some(CompletionSplit {
            finished_before: 520,
            continuing: 0
        })
    );
    // One slot finishes, one keeps decoding, one starts a new request.
    assert_eq!(
        completion_split(
            &[busy(0, 7, 520), busy(1, 8, 100), idle(2)],
            &[idle(0), busy(1, 8, 160), busy(2, 9, 12)]
        ),
        Some(CompletionSplit {
            finished_before: 520,
            continuing: 72
        })
    );
    // A task switch on the same slot: old request finished, new one counts from 0.
    assert_eq!(
        completion_split(&[busy(0, 7, 520)], &[busy(0, 8, 5)]),
        Some(CompletionSplit {
            finished_before: 520,
            continuing: 5
        })
    );
    // Unpairable slots leave the plain aggregate fallback in place.
    let anonymous = SlotCounter {
        slot_id: None,
        ..busy(0, 7, 1)
    };
    assert_eq!(completion_split(&[anonymous], &[idle(0)]), None);
    assert_eq!(
        completion_split(&[busy(0, 7, 1)], &[decode_slot(Some(7), true, None)]),
        None
    );
}

#[test]
fn finished_request_is_not_reported_as_a_one_second_decode_burst() {
    use super::super::slots::CompletionSplit;
    let mut monitor = LlamaMonitor::new("http://127.0.0.1:8080").unwrap();
    let start = Instant::now();
    let at = |ms: u64| start + Duration::from_millis(ms);
    let finished = |before, continuing| {
        Some((
            CompletionSplit {
                finished_before: before,
                continuing,
            },
            1.0,
        ))
    };

    // A 600-token request finished; the slots had already shown 520 of
    // them live. Only the 80-token tail remains, not 600 tok/s.
    monitor.generated_delta = Some((600.0, 1.0));
    assert_eq!(
        monitor.reconcile_finished_decode(Some(600.0), finished(520, 0), at(0)),
        Some(80.0)
    );
    assert_eq!(monitor.finished_decode, None);

    // Still-busy slots add their own progress to the tail.
    monitor.generated_delta = Some((600.0, 1.0));
    assert_eq!(
        monitor.reconcile_finished_decode(Some(600.0), finished(520, 40), at(1000)),
        Some(120.0)
    );

    // /slots saw the completion before /metrics did: nothing yet, and the
    // late aggregate jump is absorbed on the next sample.
    monitor.generated_delta = Some((0.0, 1.0));
    assert_eq!(
        monitor.reconcile_finished_decode(Some(0.0), finished(520, 0), at(2000)),
        Some(0.0)
    );
    monitor.generated_delta = Some((600.0, 1.0));
    assert_eq!(
        monitor.reconcile_finished_decode(Some(600.0), None, at(3000)),
        Some(80.0)
    );
    assert_eq!(monitor.finished_decode, None);

    // A balance the counter never absorbs expires instead of hiding later
    // completions of requests the slots never saw.
    monitor.generated_delta = Some((0.0, 1.0));
    monitor.reconcile_finished_decode(Some(0.0), finished(300, 0), at(4000));
    monitor.generated_delta = Some((50.0, 1.0));
    assert_eq!(
        monitor.reconcile_finished_decode(Some(50.0), None, at(10_000)),
        Some(50.0)
    );

    // Without a finished request the aggregate rate passes through.
    monitor.generated_delta = Some((90.0, 1.0));
    assert_eq!(
        monitor.reconcile_finished_decode(Some(90.0), finished(0, 0), at(11_000)),
        Some(90.0)
    );
}

#[test]
fn a_request_finishing_during_a_metrics_outage_reports_no_decode_rate() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    // Sample 0 and 1: /metrics answers and the generated-token counter
    // moves. Sample 2: /metrics fails while /slots shows the request
    // finished. The delta from sample 1 must not be reused to derive a
    // decode rate for sample 2.
    let metrics_calls = Arc::new(AtomicUsize::new(0));
    let slots_calls = Arc::new(AtomicUsize::new(0));
    let (metrics, slots) = (Arc::clone(&metrics_calls), Arc::clone(&slots_calls));
    let backend = spawn_backend(move |path, _n| {
        if path.contains("/metrics") {
            let index = metrics.fetch_add(1, Ordering::SeqCst);
            if index >= 2 {
                (500, "text/plain", "down".to_string())
            } else {
                (
                    200,
                    "text/plain",
                    format!(
                        "llamacpp:prompt_tokens_total 100\nllamacpp:tokens_predicted_total {}\n",
                        600 * index
                    ),
                )
            }
        } else if path.contains("/slots") {
            let index = slots.fetch_add(1, Ordering::SeqCst);
            let body = match index {
                0 => "[{\"id\":0,\"id_task\":7,\"n_ctx\":4096,\"is_processing\":true,\"next_token\":{\"n_decoded\":100}}]",
                1 => "[{\"id\":0,\"id_task\":7,\"n_ctx\":4096,\"is_processing\":true,\"next_token\":{\"n_decoded\":400}}]",
                _ => "[{\"id\":0,\"n_ctx\":4096,\"is_processing\":false}]",
            };
            (200, "application/json", body.to_string())
        } else {
            (
                200,
                "application/json",
                "{\"model_name\":\"m\",\"total_slots\":1}".to_string(),
            )
        }
    });
    let mut monitor = LlamaMonitor::new(backend.base()).unwrap();

    monitor.sample();
    thread::sleep(Duration::from_millis(5));
    let second = monitor.sample();
    assert!(second.metrics_available);
    thread::sleep(Duration::from_millis(5));

    let outage = monitor.sample();
    assert!(!outage.metrics_available);
    assert!(outage.slots_available);
    assert_eq!(
        outage.generation_tps, None,
        "no /metrics this sample: the finished request must not be reconciled \
         against the previous sample's delta"
    );
}

#[test]
fn a_negative_context_watermark_stays_unknown() {
    let backend = spawn_backend(|path, _n| {
        if path.contains("/metrics") {
            (
                200,
                "text/plain",
                "llamacpp:prompt_tokens_total 1\nllamacpp:n_tokens_max -5\n".to_string(),
            )
        } else if path.contains("/slots") {
            (
                200,
                "application/json",
                "[{\"id\":0,\"n_ctx\":4096,\"is_processing\":false}]".to_string(),
            )
        } else {
            (
                200,
                "application/json",
                "{\"model_name\":\"m\",\"total_slots\":1}".to_string(),
            )
        }
    });
    let mut monitor = LlamaMonitor::new(backend.base()).unwrap();
    let stats = monitor.sample();
    assert!(stats.metrics_available);
    assert_eq!(stats.context_high_watermark, None, "never a saturated 0");
}

#[test]
fn strata_keeps_verified_slot_prefill_separate_from_request_mean() {
    let backend = spawn_backend(|path, n| match path {
        "/metrics" => (
            200,
            "application/json",
            json!({
                "totals": {"since": 1.0, "prompt_tokens": 0},
                "live": {"state": "reading", "prefill_tok_s_mean": 123.0}
            })
            .to_string(),
        ),
        "/slots" => (
            200,
            "application/json",
            json!([{
                "id": 0, "id_task": 1, "is_processing": true,
                "n_prompt_tokens_processed": n * 100
            }])
            .to_string(),
        ),
        _ => (404, "text/plain", String::new()),
    });
    let mut monitor = LlamaMonitor::new(backend.base()).unwrap();
    let first = monitor.sample();
    assert_eq!(first.prompt_tps, None);
    assert_eq!(first.request_prefill_mean_tps, Some(123.0));
    let second = monitor.sample();
    assert!(second.prompt_tps.is_some_and(|rate| rate > 0.0));
    assert_eq!(second.request_prefill_mean_tps, Some(123.0));
    assert_eq!(second.prompt_rate_source, Some(RateSource::SlotDelta));
    assert_eq!(second.generation_rate_source, None);
}

#[test]
fn strata_session_change_survives_a_missing_since_sample() {
    let backend = spawn_backend(|path, n| match path {
        "/metrics" => {
            let totals = match n {
                0 => json!({"since": 1.0, "prompt_tokens": 0}),
                1 => json!({"prompt_tokens": 0}),
                _ => json!({"since": 2.0, "prompt_tokens": 0}),
            };
            (
                200,
                "application/json",
                json!({"totals": totals, "live": {"state": "reading"}}).to_string(),
            )
        }
        "/slots" => (
            200,
            "application/json",
            json!([{
                "id": 0, "id_task": 1, "is_processing": true,
                "n_prompt_tokens_processed": n * 100
            }])
            .to_string(),
        ),
        _ => (404, "text/plain", String::new()),
    });
    let mut monitor = LlamaMonitor::new(backend.base()).unwrap();
    assert_eq!(monitor.sample().prompt_tps, None);
    assert!(monitor.sample().prompt_tps.is_some_and(|rate| rate > 0.0));
    assert_eq!(monitor.sample().prompt_tps, None);
    assert!(monitor.sample().prompt_tps.is_some_and(|rate| rate > 0.0));
}

#[test]
fn llama_prefill_holds_chunk_rate_when_decode_counter_is_absent() {
    let mut monitor = LlamaMonitor::new("http://127.0.0.1:8080").unwrap();
    let slot = |prompt| {
        vec![SlotCounter {
            slot_id: Some(0),
            task_id: Some(7),
            processing: Some(true),
            prompt_processed: Some(prompt),
            decoded: None,
        }]
    };
    let start = Instant::now();
    let at = |ms| start + Duration::from_millis(ms);
    assert_eq!(
        monitor.update_live_slot_throughput(slot(0), at(0)),
        (None, None)
    );
    assert_eq!(
        monitor.update_live_slot_throughput(slot(1000), at(1000)),
        (Some(1000.0), None)
    );
    assert_eq!(
        monitor.update_live_slot_throughput(slot(1000), at(1250)),
        (Some(1000.0), None)
    );
    assert_eq!(
        monitor.update_live_slot_throughput(slot(2000), at(3000)),
        (Some(500.0), None)
    );
}

#[test]
fn long_context_slot_deltas_do_not_confuse_occupancy_with_progress() {
    for capacity in [131_072, 262_144] {
        let mut monitor = LlamaMonitor::new("http://127.0.0.1:8080").unwrap();
        let start = Instant::now();
        let mut stats = LlmStats::default();
        for (n, progress) in [capacity - 4096, capacity - 2048].into_iter().enumerate() {
            let payload = json!([{
                "id": 0, "id_task": 111, "is_processing": true,
                "n_ctx": capacity, "n_prompt_tokens": capacity - 1024,
                "n_prompt_tokens_processed": progress
            }]);
            let slots = apply_slots_json(&mut stats, &payload).unwrap();
            let at = start + Duration::from_secs(n as u64);
            let rate = monitor.update_live_slot_throughput(slots, at);
            assert_eq!(stats.context_used, Some(capacity - 1024));
            assert_eq!(stats.context_size, capacity);
            assert_eq!(rate.0, (n != 0).then_some(2048.0));
        }
    }
}

#[test]
fn sglang_source_switch_does_not_difference_unrelated_counters() {
    let backend = spawn_backend(|path, n| {
        if path != "/metrics" {
            return (404, "text/plain", String::new());
        }
        let (name, mode) = if n < 2 {
            ("prefill_effective_tokens_total", "input")
        } else {
            ("realtime_tokens_total", "prefill_compute")
        };
        let body = format!("sglang:{name}{{mode=\"{mode}\"}} {}", 100 * (n + 1));
        (200, "text/plain", body)
    });
    let mut monitor = LlamaMonitor::new(backend.base()).unwrap();
    assert_eq!(monitor.sample().prompt_rate_source, None);
    assert_eq!(
        monitor.sample().prompt_rate_source,
        Some(RateSource::SglangEffective)
    );
    assert_eq!(monitor.sample().prompt_rate_source, None);
    assert_eq!(
        monitor.sample().prompt_rate_source,
        Some(RateSource::SglangRealtime)
    );
}
