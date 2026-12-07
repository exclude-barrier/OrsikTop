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
    pub spec_batch_acceptance_pct: Option<f64>,
}

#[derive(Default)]
struct SchedulerRank {
    running: Option<f64>,
    throughput: Option<f64>,
    spec_configured: bool,
    spec_rate: Option<f64>,
}

fn active_decode_tps<'a>(ranks: impl Iterator<Item = &'a SchedulerRank>) -> Option<f64> {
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

fn batch_acceptance_pct<'a>(ranks: impl Iterator<Item = &'a SchedulerRank>) -> Option<f64> {
    let mut active = None;
    for rank in ranks {
        if rank.running? > 0.0 && active.replace(rank).is_some() {
            return None;
        }
    }
    let rank = active?;
    let rate = rank.spec_rate?;
    // The reporter initializes the gauge to zero, including when speculative
    // decoding is disabled. A zero needs evidence of a configured spec mode.
    (rank.spec_configured || rate > 0.0).then_some(rate * 100.0)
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
    let mut spec_valid = true;
    let mut ranks = BTreeMap::<_, SchedulerRank>::new();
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
            "sglang:num_running_reqs"
            | "sglang:gen_throughput"
            | "sglang:spec_accept_rate"
            | "sglang:spec_num_draft_tokens" => {
                let Some(mut series) = metric_series(sample) else {
                    if matches!(
                        sample.name.as_str(),
                        "sglang:num_running_reqs" | "sglang:gen_throughput"
                    ) {
                        decode_valid = false;
                    }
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
                let rank = ranks.entry(series).or_default();
                match sample.name.as_str() {
                    "sglang:num_running_reqs" => {
                        decode_valid &= rank.running.replace(sample.value).is_none();
                        "llamacpp:requests_processing"
                    }
                    "sglang:gen_throughput" => {
                        decode_valid &= rank.throughput.replace(sample.value).is_none();
                        continue;
                    }
                    "sglang:spec_accept_rate" => {
                        spec_valid &=
                            sample.value <= 1.0 && rank.spec_rate.replace(sample.value).is_none();
                        continue;
                    }
                    _ => {
                        rank.spec_configured |= sample.value > 0.0;
                        sglang.spec_enabled |= rank.spec_configured;
                        continue;
                    }
                }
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
            "sglang:spec_verify_calls_total" => {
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
        let reported = ranks
            .values()
            .filter(|rank| rank.running.is_some() || rank.throughput.is_some());
        sglang.decode_tps = active_decode_tps(reported.clone());
        if spec_valid {
            // A batch ratio has no common denominator across ranks.
            sglang.spec_batch_acceptance_pct = batch_acceptance_pct(reported);
            sglang.spec_enabled |= sglang.spec_batch_acceptance_pct.is_some();
        }
    }
    canonical.retain(|sample| sample.value.is_finite());
    *samples = canonical;
    Some(sglang)
}
