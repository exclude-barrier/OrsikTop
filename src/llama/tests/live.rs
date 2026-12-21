//! Explicit opt-in checks against a real, local inference server.
use super::super::*;
use crate::domain::ServerBackend;
use serde_json::json;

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
    let body = json!({
        "model": model,
        "prompt": prompt,
        "max_tokens": 128,
        "temperature": 0.0,
        "stream": false
    });
    let request = client
        .post(endpoint_url(&endpoint, "v1/completions"))
        .json(&body);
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
        "backend={backend} version={version} window={window} prompt={tokens} generated={generated} prefill={prefill} request_mean={mean} decode={decode} context={context}"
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
