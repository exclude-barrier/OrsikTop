//! Maps SGLang Prometheus metrics to the monitor's shared telemetry fields.

use std::collections::BTreeMap;

use crate::llama::{metric_label, metric_series, MetricSample};

const PREFIX: &str = "sglang:";

pub(crate) type PrefillCounters = BTreeMap<Vec<(String, String)>, f64>;

#[derive(Default)]
pub(crate) struct SglangMetrics {
    pub model: Option<String>,
    pub context_capacity: Option<u64>,
    pub prefill_tokens: PrefillCounters,
    pub decode_tps: Option<f64>,
    pub spec_enabled: bool,
}

#[derive(Default)]
struct DecodeRank {
    running: Option<f64>,
    throughput: Option<f64>,
}

fn active_decode_tps(ranks: impl Iterator<Item = DecodeRank>) -> Option<f64> {
    let mut total = None;
    for rank in ranks {
        // An idle rank may still export its last rate. Rates for active ranks
        // need to be complete before they can represent the server total.
        if rank.running? > 0.0 {
            total = Some(total.unwrap_or(0.0) + rank.throughput?);
        }
    }
    total.filter(|value| value.is_finite())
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
    let mut prefill_valid = true;
    let mut decode_valid = true;
    let mut decode_ranks = BTreeMap::<_, DecodeRank>::new();
    let mut canonical: Vec<MetricSample> = Vec::new();
    for sample in samples
        .iter()
        .filter(|sample| sample.name.starts_with(PREFIX))
    {
        if let Some(name) = metric_label(sample, "model_name") {
            if !name.is_empty() {
                models.insert(name);
            }
        }
        if sample.value < 0.0 {
            continue;
        }
        let name = match sample.name.as_str() {
            "sglang:num_running_reqs" | "sglang:gen_throughput" => {
                let Some(mut series) = metric_series(sample) else {
                    decode_valid = false;
                    continue;
                };
                if series
                    .iter()
                    .any(|(label, value)| label == "priority" && !value.is_empty())
                {
                    continue;
                }
                // The aggregate may carry priority="" when scheduling by
                // priority is enabled. It still belongs to the same rank.
                series.retain(|(label, _)| label != "priority");
                let rank = decode_ranks.entry(series).or_default();
                if sample.name == "sglang:gen_throughput" {
                    decode_valid &= rank.throughput.replace(sample.value).is_none();
                    continue;
                }
                decode_valid &= rank.running.replace(sample.value).is_none();
                "llamacpp:requests_processing"
            }
            "sglang:num_queue_reqs" => {
                if metric_label(sample, "priority").is_some_and(|priority| !priority.is_empty()) {
                    continue;
                }
                "llamacpp:requests_deferred"
            }
            "sglang:prompt_tokens_total" => "llamacpp:prompt_tokens_total",
            "sglang:cached_tokens_total" => "llamacpp:prompt_tokens_cached_total",
            "sglang:generation_tokens_total" => "llamacpp:tokens_predicted_total",
            "sglang:prefill_effective_tokens_total" => {
                if metric_label(sample, "mode").as_deref() == Some("input") {
                    if let Some(series) = metric_series(sample) {
                        prefill_valid &=
                            sglang.prefill_tokens.insert(series, sample.value).is_none();
                    } else {
                        prefill_valid = false;
                    }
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
    if !prefill_valid {
        sglang.prefill_tokens.clear();
    }
    if decode_valid {
        sglang.decode_tps = active_decode_tps(decode_ranks.into_values());
    }
    canonical.retain(|sample| sample.value.is_finite());
    *samples = canonical;
    Some(sglang)
}
