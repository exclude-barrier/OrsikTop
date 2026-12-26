//! Explicit opt-in checks against a real, local inference server.
use super::super::*;
use crate::domain::{ActivityPhase, ServerBackend};
use serde_json::json;

fn vllm_model_context(metadata: &Value, model: &str) -> Option<u64> {
    let mut matching = metadata["data"]
        .as_array()?
        .iter()
        .filter(|entry| entry["id"].as_str() == Some(model));
    let context = matching.next()?["max_model_len"].as_u64()?;
    (context > 0 && matching.all(|entry| entry["max_model_len"].as_u64() == Some(context)))
        .then_some(context)
}

#[test]
fn vllm_model_context_uses_only_consistent_metadata_for_the_requested_model() {
    let metadata = json!({"data": [
        {"id": "other", "max_model_len": 4096},
        {"id": "served", "max_model_len": 131072},
        {"id": "unknown"},
        {"id": "conflict", "max_model_len": 131072},
        {"id": "conflict", "max_model_len": 262144},
        {"id": "invalid", "max_model_len": 0}
    ]});
    assert_eq!(vllm_model_context(&metadata, "served"), Some(131_072));
    for model in ["unknown", "conflict", "invalid", "unlisted"] {
        assert_eq!(vllm_model_context(&metadata, model), None);
    }
}

fn live_request(backend: ServerBackend, model: &str, prompt: &str) -> (&'static str, Value) {
    if backend == ServerBackend::Strata {
        // Strata exposes chat completions, not the legacy completions route.
        (
            "v1/chat/completions",
            json!({
                "model": model,
                "messages": [{"role": "user", "content": prompt}],
                "max_tokens": 128,
                "temperature": 0.0,
                "stream": false
            }),
        )
    } else {
        (
            "v1/completions",
            json!({
                "model": model,
                "prompt": prompt,
                "max_tokens": 128,
                "temperature": 0.0,
                "stream": false
            }),
        )
    }
}

#[test]
fn live_request_uses_backend_supported_route() {
    let (path, body) = live_request(ServerBackend::Strata, "model", "prompt");
    assert_eq!(path, "v1/chat/completions");
    assert_eq!(body["messages"][0]["role"], "user");
    assert_eq!(body["messages"][0]["content"], "prompt");
    assert!(body.get("prompt").is_none());
    for backend in [
        ServerBackend::LlamaCpp,
        ServerBackend::Sglang,
        ServerBackend::Vllm,
    ] {
        let (path, body) = live_request(backend, "model", "prompt");
        assert_eq!(path, "v1/completions");
        assert_eq!(body["prompt"], "prompt");
        assert!(body.get("messages").is_none());
    }
}

#[test]
#[ignore = "requires a running local backend and a tokenizer-sized prompt file"]
fn live_long_context_backend() {
    let required = |key| std::env::var(key).expect(key);
    let endpoint = required("ORSIKTOP_LIVE_SERVER");
    assert!(
        endpoint_is_loopback(&endpoint),
        "use a local inference server"
    );
    let backend = required("ORSIKTOP_LIVE_BACKEND");
    let expected = match backend.as_str() {
        "llama.cpp" => ServerBackend::LlamaCpp,
        "strata" => ServerBackend::Strata,
        "sglang" => ServerBackend::Sglang,
        "vllm" => ServerBackend::Vllm,
        _ => panic!("unsupported backend"),
    };
    let version = required("ORSIKTOP_LIVE_VERSION");
    let window: u64 = required("ORSIKTOP_LIVE_CONTEXT").parse().unwrap();
    assert!(matches!(window, 131_072 | 262_144));
    let model = required("ORSIKTOP_LIVE_MODEL");
    let prompt = std::fs::read_to_string(required("ORSIKTOP_LIVE_PROMPT")).unwrap();
    let mut monitor = LlamaMonitor::new(&endpoint).unwrap();
    let before = monitor.sample();
    assert_eq!(before.backend, expected, "enable backend metrics first");

    let client = Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(1800))
        .build()
        .unwrap();
    let version_source = if expected == ServerBackend::Strata {
        let metrics = client
            .get(endpoint_url(&endpoint, "metrics"))
            .send()
            .expect("Strata metrics request failed")
            .error_for_status()
            .expect("Strata metrics endpoint unavailable")
            .json::<Value>()
            .expect("Strata metrics are not JSON");
        assert_eq!(
            metrics["engine"]["version"].as_str(),
            Some(version.as_str()),
            "Strata server version does not match the requested test version"
        );
        assert_eq!(
            metrics["engine"]["context"].as_u64(),
            Some(window),
            "Strata configured context does not match the requested test window"
        );
        "metrics.engine.version"
    } else if matches!(expected, ServerBackend::Vllm | ServerBackend::Sglang) {
        let (route, source) = if expected == ServerBackend::Vllm {
            ("version", "version.version")
        } else {
            ("server_info", "server_info.version")
        };
        let request = client
            .get(endpoint_url(&endpoint, route))
            .timeout(Duration::from_secs(5));
        let request = match std::env::var("ORSIKTOP_LIVE_API_KEY") {
            Ok(key) => request.bearer_auth(key),
            Err(_) => request,
        };
        let response = request.send().expect("backend version request failed");
        if response.status() == reqwest::StatusCode::NOT_FOUND {
            "operator"
        } else {
            let metadata = response
                .error_for_status()
                .expect("backend version endpoint failed")
                .json::<Value>()
                .expect("backend version metadata are not JSON");
            assert_eq!(
                metadata["version"].as_str(),
                Some(version.as_str()),
                "backend version does not match the requested test version"
            );
            source
        }
    } else {
        "operator"
    };
    let mut context_source = "operator";
    if expected == ServerBackend::Strata {
        context_source = "metrics.engine.context";
    } else if expected == ServerBackend::Vllm {
        let request = client
            .get(endpoint_url(&endpoint, "v1/models"))
            .timeout(Duration::from_secs(5));
        let request = match std::env::var("ORSIKTOP_LIVE_API_KEY") {
            Ok(key) => request.bearer_auth(key),
            Err(_) => request,
        };
        let response = request.send().expect("vLLM model metadata request failed");
        if response.status() != reqwest::StatusCode::NOT_FOUND {
            let metadata = response
                .error_for_status()
                .expect("vLLM model metadata endpoint failed")
                .json::<Value>()
                .expect("vLLM model metadata are not JSON");
            if let Some(context) = vllm_model_context(&metadata, &model) {
                assert_eq!(
                    context, window,
                    "vLLM configured context does not match the requested test window"
                );
                context_source = "models.max_model_len";
            }
        }
    }
    let (path, body) = live_request(expected, &model, &prompt);
    let request = client.post(endpoint_url(&endpoint, path)).json(&body);
    let request = match std::env::var("ORSIKTOP_LIVE_API_KEY") {
        Ok(key) => request.bearer_auth(key),
        Err(_) => request,
    };
    let mut prefill = false;
    let mut mean = false;
    let mut decode = false;
    let mut context = false;
    let start = Instant::now();
    let handle = thread::spawn(move || request.send()?.error_for_status()?.json::<Value>());
    while !handle.is_finished() {
        let sample = monitor.sample();
        if sample.metrics_available {
            assert_eq!(sample.backend, expected);
        }
        for (rate, source) in [
            (sample.prompt_tps, sample.prompt_rate_source),
            (sample.generation_tps, sample.generation_rate_source),
        ] {
            assert_eq!(rate.is_some(), source.is_some());
            assert!(rate.is_none_or(|value| value.is_finite() && value >= 0.0));
        }
        prefill |= sample.prompt_tps.is_some_and(|rate| rate > 0.0);
        mean |= sample
            .request_prefill_mean_tps
            .is_some_and(|rate| rate > 0.0);
        decode |= sample.generation_tps.is_some_and(|rate| rate > 0.0);
        context |= sample.context_used.is_some() && sample.context_size > 0;
        println!(
            "{:.1}s phase={:?} pp={:?} pp_source={:?} pp_mean={:?} tg={:?} tg_source={:?} ctx={:?}/{} kv_pool={}",
            start.elapsed().as_secs_f64(),
            classify_phase(&sample),
            sample.prompt_tps,
            sample.prompt_rate_source,
            sample.request_prefill_mean_tps,
            sample.generation_tps,
            sample.generation_rate_source,
            sample.context_used,
            sample.context_size,
            sample.context_is_kv_pool
        );
        thread::sleep(Duration::from_millis(250));
    }
    let response = handle.join().unwrap().expect("completion failed");
    let usage = &response["usage"];
    let tokens = usage["prompt_tokens"]
        .as_u64()
        .expect("backend did not report actual prompt token count");
    let generated = usage["completion_tokens"].as_u64().unwrap_or_default();
    println!(
        "backend={backend} version={version} version_source={version_source} window={window} context_source={context_source} prompt={tokens} generated={generated} prefill={prefill} request_mean={mean} decode={decode} context={context}"
    );
    assert!(
        (window * 95 / 100..=window - 128).contains(&tokens),
        "prompt must use 95% or more of the window, with room for generation"
    );
    assert!(generated > 0, "no generated tokens");
    assert!(prefill || (expected == ServerBackend::Strata && mean));
    assert!(
        decode,
        "no live decode observed; repeat with a longer response"
    );
}

/// Bounded, read-only sampling of a real backend. No inference request is
/// submitted: this can run while a server is idle or serving other clients.
#[test]
#[ignore = "requires a running local backend; 60 seconds of read-only sampling"]
fn live_monitor_read_only_soak() {
    let endpoint = std::env::var("ORSIKTOP_LIVE_SERVER").expect("ORSIKTOP_LIVE_SERVER");
    assert!(
        endpoint_is_loopback(&endpoint),
        "use a local inference server"
    );
    let mut monitor = LlamaMonitor::new(&endpoint).unwrap();
    let first = monitor.sample();
    assert!(first.connected && first.metrics_available);
    let backend = first.backend;
    assert_ne!(backend, ServerBackend::Unknown);

    let duration = Duration::from_secs(60);
    let cadence = Duration::from_millis(500);
    let start = Instant::now();
    let mut latencies = Vec::new();
    let mut good = 0;
    let mut invalid_rates = 0;
    let mut active = 0;
    let mut reading = 0;
    let mut active_prefill_rate = 0;
    let mut active_prefill_mean = 0;
    let mut active_context = 0;
    while start.elapsed() < duration {
        let began = Instant::now();
        let sample = monitor.sample();
        latencies.push(began.elapsed());
        if sample.connected && sample.metrics_available && sample.backend == backend {
            good += 1;
            let phase = classify_phase(&sample);
            if matches!(
                phase,
                ActivityPhase::Prefill | ActivityPhase::Generating | ActivityPhase::Processing
            ) && !sample.reconnecting
            {
                active += 1;
                reading += usize::from(phase == ActivityPhase::Prefill);
                active_prefill_rate += usize::from(sample.prompt_tps.is_some());
                active_prefill_mean += usize::from(sample.request_prefill_mean_tps.is_some());
                active_context += usize::from(
                    !sample.context_is_kv_pool
                        && sample.context_size > 0
                        && sample.context_used.is_some(),
                );
            }
        }
        for (rate, source) in [
            (sample.prompt_tps, sample.prompt_rate_source),
            (sample.generation_tps, sample.generation_rate_source),
        ] {
            if rate.is_some() != source.is_some()
                || rate.is_some_and(|value| !value.is_finite() || value < 0.0)
            {
                invalid_rates += 1;
            }
        }
        thread::sleep(cadence.saturating_sub(began.elapsed()));
    }

    assert!(!latencies.is_empty());
    latencies.sort_unstable();
    let count = latencies.len();
    let average_ms =
        latencies.iter().map(Duration::as_secs_f64).sum::<f64>() * 1000.0 / count as f64;
    let p95 = latencies[(count * 95).div_ceil(100) - 1];
    let max = latencies[count - 1];
    println!(
        "backend={backend:?} seconds={:.2} samples={count} good={good} active={active} reading={reading} active_prefill_rate={active_prefill_rate} active_prefill_mean={active_prefill_mean} active_context={active_context} invalid_rates={invalid_rates} latency_ms(avg/p95/max)={average_ms:.2}/{:.2}/{:.2}",
        start.elapsed().as_secs_f64(),
        p95.as_secs_f64() * 1000.0,
        max.as_secs_f64() * 1000.0
    );
    assert_eq!(good, count, "backend or metrics lost during soak");
    assert_eq!(invalid_rates, 0, "invalid telemetry rate/provenance");
}
