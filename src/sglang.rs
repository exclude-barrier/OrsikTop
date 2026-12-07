//! Maps SGLang Prometheus metrics to the monitor's shared telemetry fields.

use crate::llama::MetricSample;

const PREFIX: &str = "sglang:";

#[derive(Default)]
pub(crate) struct SglangMetrics {
    pub model: Option<String>,
    pub context_capacity: Option<u64>,
    pub prefill_tokens: Option<f64>,
    pub decode_tps: Option<f64>,
    pub spec_enabled: bool,
}

/// Decode one Prometheus label by its exact key.
fn label(sample: &MetricSample, key: &str) -> Option<String> {
    let mut labels = sample.labels.as_deref()?;
    while !labels.is_empty() {
        let (name, value) = labels.split_once('=')?;
        let mut chars = value.trim_start().strip_prefix('"')?.chars();
        let mut decoded = String::new();
        loop {
            match chars.next()? {
                '"' => break,
                '\\' => match chars.next()? {
                    'n' => decoded.push('\n'),
                    c @ ('"' | '\\') => decoded.push(c),
                    _ => return None,
                },
                c => decoded.push(c),
            }
        }
        if name.trim() == key {
            return Some(decoded);
        }
        labels = chars.as_str().trim_start().strip_prefix(',')?;
    }
    None
}

fn add(total: &mut Option<f64>, value: f64) {
    *total = Some(total.unwrap_or_default() + value);
}

/// Detect SGLang using parsed samples and keep only its own telemetry. Request
/// gauges can include priority breakdowns alongside the totals.
pub(crate) fn normalize(samples: &mut Vec<MetricSample>) -> Option<SglangMetrics> {
    if !samples.iter().any(|sample| sample.name.starts_with(PREFIX)) {
        return None;
    }

    let mut sglang = SglangMetrics::default();
    let mut models = std::collections::BTreeSet::new();
    let mut capacities = std::collections::BTreeSet::new();
    let mut canonical: Vec<MetricSample> = Vec::new();
    for sample in samples
        .iter()
        .filter(|sample| sample.name.starts_with(PREFIX))
    {
        if let Some(name) = label(sample, "model_name") {
            if !name.is_empty() {
                models.insert(name);
            }
        }
        if sample.value < 0.0 {
            continue;
        }
        let name = match sample.name.as_str() {
            "sglang:num_running_reqs" | "sglang:num_queue_reqs" => {
                if label(sample, "priority").is_some_and(|priority| !priority.is_empty()) {
                    continue;
                }
                if sample.name == "sglang:num_running_reqs" {
                    "llamacpp:requests_processing"
                } else {
                    "llamacpp:requests_deferred"
                }
            }
            "sglang:prompt_tokens_total" => "llamacpp:prompt_tokens_total",
            "sglang:cached_tokens_total" => "llamacpp:prompt_tokens_cached_total",
            "sglang:generation_tokens_total" => "llamacpp:tokens_predicted_total",
            "sglang:gen_throughput" => {
                add(&mut sglang.decode_tps, sample.value);
                continue;
            }
            "sglang:prefill_effective_tokens_total" => {
                if label(sample, "mode").as_deref() == Some("input") {
                    add(&mut sglang.prefill_tokens, sample.value);
                }
                continue;
            }
            "sglang:context_len" => {
                if sample.value >= 1.0
                    && sample.value.fract() == 0.0
                    && sample.value < u64::MAX as f64
                {
                    capacities.insert(sample.value as u64);
                }
                continue;
            }
            "sglang:spec_num_draft_tokens" | "sglang:spec_verify_calls_total" => {
                sglang.spec_enabled |= sample.value > 0.0;
                continue;
            }
            _ => continue,
        };
        if let Some(existing) = canonical.iter_mut().find(|existing| existing.name == name) {
            existing.value += sample.value;
        } else {
            canonical.push(MetricSample {
                name: name.to_string(),
                labels: None,
                value: sample.value,
            });
        }
    }
    sglang.model = if models.len() == 1 {
        models.pop_first()
    } else {
        None
    };
    sglang.context_capacity = if capacities.len() == 1 {
        capacities.pop_first()
    } else {
        None
    };
    sglang.prefill_tokens = sglang.prefill_tokens.filter(|value| value.is_finite());
    sglang.decode_tps = sglang.decode_tps.filter(|value| value.is_finite());
    canonical.retain(|sample| sample.value.is_finite());
    *samples = canonical;
    Some(sglang)
}
