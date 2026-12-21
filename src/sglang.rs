//! Maps SGLang Prometheus metrics to the monitor's shared telemetry fields.

use std::collections::BTreeMap;

use crate::batch::BatchTelemetry;
use crate::llama::{metric_label, metric_series, MetricSample};

const PREFIX: &str = "sglang:";

pub(crate) type PrefillCounters = BTreeMap<Vec<(String, String)>, f64>;

#[derive(Default)]
pub(crate) struct SglangMetrics {
    pub model: Option<String>,
    pub context_capacity: Option<u64>,
    pub prefill_tokens: PrefillCounters,
    pub prefill_realtime: bool,
    pub decode_tps: Option<f64>,
    pub spec_enabled: bool,
    pub spec_batch_acceptance_pct: Option<f64>,
    pub batch: BatchTelemetry,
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
        // An idle rank may still export its last rate, so it counts as a
        // measured zero rather than that stale gauge: an idle server shows
        // 0.0 tok/s like llama.cpp, not `—`. Rates for active ranks need to be
        // complete before they can represent the server total.
        let rate = if rank.running? > 0.0 {
            rank.throughput?
        } else {
            0.0
        };
        total = Some(total.unwrap_or(0.0) + rate);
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
    let mut realtime_prefill_valid = true;
    let mut realtime_prefill = PrefillCounters::new();
    let mut decode_valid = true;
    let mut spec_valid = true;
    let mut ranks = BTreeMap::<_, SchedulerRank>::new();
    let mut canonical: Vec<MetricSample> = Vec::new();
    let mut batch = BatchAccumulator::default();
    for sample in samples
        .iter()
        .filter(|sample| sample.name.starts_with(PREFIX))
    {
        if let Some(name) = metric_label(sample, "model_name") {
            if !name.is_empty() {
                models.insert(name);
            }
        }
        // The same scheduler work can be reported by each tensor/pipeline
        // peer. Apply the existing primary-rank policy to all its counters,
        // gauges and timing histograms, not just KV and prefill.
        if sample.value < 0.0 || !is_primary_parallel_rank(sample) {
            continue;
        }
        // Some SGLang releases expose computed live prefill tokens only as
        // realtime_tokens_total. Keep the two sources separate; switching
        // source changes the series identity and resets the rate baseline.
        if sample.name == "sglang:realtime_tokens_total"
            && metric_label(sample, "mode").as_deref() == Some("prefill_compute")
        {
            if let Some(series) = metric_series(sample) {
                realtime_prefill_valid &= realtime_prefill.insert(series, sample.value).is_none();
            } else {
                realtime_prefill_valid = false;
            }
        }
        if batch.collect(sample) {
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
    } else if sglang.prefill_tokens.is_empty() && realtime_prefill_valid {
        sglang.prefill_realtime = !realtime_prefill.is_empty();
        sglang.prefill_tokens = realtime_prefill;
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
    sglang.batch = batch.finish();
    canonical.retain(|sample| sample.value.is_finite());
    *samples = canonical;
    Some(sglang)
}

/// Server-wide KV-pool and finished-request accumulators. KV gauges are
/// reported once per scheduler rank: tensor/pipeline-parallel peers share one
/// token pool, so only rank 0 of those groups counts, while data-parallel
/// ranks (separate pools) are summed.
#[derive(Default)]
struct BatchAccumulator {
    kv_used: BTreeMap<Vec<(String, String)>, f64>,
    kv_capacity: BTreeMap<Vec<(String, String)>, f64>,
    prefill_seconds: Option<f64>,
    prefill_tokens: Option<f64>,
    /// Summed inter-token gaps: the decode time of all requests so far,
    /// including the ones still running.
    itl_seconds: Option<f64>,
    /// `sglang:generation_tokens_total`, which also counts running requests.
    generation_total: Option<f64>,
    prompt_count: Option<f64>,
    prompt_tokens: Option<f64>,
    generated_tokens: Option<f64>,
    duplicate: bool,
}

fn add(total: &mut Option<f64>, value: f64) {
    *total = Some(total.unwrap_or(0.0) + value);
}

fn is_primary_parallel_rank(sample: &MetricSample) -> bool {
    ["tp_rank", "pp_rank", "attn_tp_rank"]
        .iter()
        .all(|label| metric_label(sample, label).is_none_or(|rank| rank == "0"))
}

impl BatchAccumulator {
    /// Take a sample this accumulator owns. Returns `false` for any other.
    fn collect(&mut self, sample: &MetricSample) -> bool {
        let value = sample.value;
        match sample.name.as_str() {
            "sglang:num_used_tokens" | "sglang:max_total_num_tokens" => {
                if is_primary_parallel_rank(sample) {
                    let map = if sample.name == "sglang:num_used_tokens" {
                        &mut self.kv_used
                    } else {
                        &mut self.kv_capacity
                    };
                    match metric_series(sample) {
                        Some(series) => self.duplicate |= map.insert(series, value).is_some(),
                        None => self.duplicate = true,
                    }
                }
            }
            "sglang:per_stage_req_latency_seconds_sum" => {
                if metric_label(sample, "stage").as_deref() == Some("prefill_forward")
                    && is_primary_parallel_rank(sample)
                {
                    add(&mut self.prefill_seconds, value);
                }
            }
            // Computed (non-cached) prefill tokens, counted as prefill runs,
            // like the per-request prefill-forward latency it is paired with.
            "sglang:realtime_tokens_total" => {
                if metric_label(sample, "mode").as_deref() == Some("prefill_compute")
                    && is_primary_parallel_rank(sample)
                {
                    add(&mut self.prefill_tokens, value);
                }
            }
            "sglang:inter_token_latency_seconds_sum" => add(&mut self.itl_seconds, value),
            "sglang:generation_tokens_total" => {
                // Shared with the canonical token totals: observe, don't consume.
                add(&mut self.generation_total, value);
                return false;
            }
            "sglang:prompt_tokens_histogram_count" => add(&mut self.prompt_count, value),
            "sglang:prompt_tokens_histogram_sum" => add(&mut self.prompt_tokens, value),
            "sglang:generation_tokens_histogram_sum" => add(&mut self.generated_tokens, value),
            _ => return false,
        }
        true
    }

    fn finish(self) -> BatchTelemetry {
        // Used and capacity must cover exactly the same rank identities.
        let paired = !self.duplicate
            && !self.kv_used.is_empty()
            && self.kv_used.keys().eq(self.kv_capacity.keys());
        let total = |map: &BTreeMap<_, f64>| paired.then(|| map.values().sum::<f64>());
        // Both the inter-token gaps and the generation counter advance while
        // requests run, so their ratio is a per-request decode speed that
        // stays consistent under load. (End-to-end minus first-token latency
        // is not: the first-token histogram counts requests still running.)
        let decode_seconds = self.itl_seconds.filter(|_| self.generation_total.is_some());
        BatchTelemetry {
            kv_used_tokens: total(&self.kv_used),
            kv_capacity_tokens: total(&self.kv_capacity),
            prefill_tokens: self.prefill_tokens,
            prefill_seconds: self.prefill_seconds,
            decode_tokens: self.generation_total.filter(|_| decode_seconds.is_some()),
            decode_seconds,
            finished_requests: self.prompt_count,
            finished_prompt_tokens: self.prompt_tokens,
            finished_generated_tokens: self.generated_tokens,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::llama::parse_prometheus;

    const RANK0: &str =
        "engine_type=\"unified\",model_name=\"m\",moe_ep_rank=\"0\",pp_rank=\"0\",tp_rank=\"0\"";
    const RANK1: &str =
        "engine_type=\"unified\",model_name=\"m\",moe_ep_rank=\"0\",pp_rank=\"0\",tp_rank=\"1\"";

    fn parse(text: &str) -> SglangMetrics {
        normalize(&mut parse_prometheus(text)).expect("SGLang detected")
    }

    #[test]
    fn kv_pool_counts_one_tensor_parallel_rank() {
        let text = format!(
            "sglang:num_used_tokens{{{RANK0}}} 70667.0\n\
             sglang:max_total_num_tokens{{{RANK0}}} 889856.0\n\
             sglang:num_used_tokens{{{RANK1}}} 70667.0\n\
             sglang:max_total_num_tokens{{{RANK1}}} 889856.0\n"
        );
        let batch = parse(&text).batch;
        assert_eq!(batch.kv_used_tokens, Some(70667.0));
        assert_eq!(batch.kv_capacity_tokens, Some(889856.0));
    }

    #[test]
    fn scheduler_totals_and_decode_count_each_data_parallel_worker_once() {
        let mut body = String::new();
        for (dp, rate) in [(0, 100), (1, 200)] {
            for rank in [RANK0, RANK1] {
                body.push_str(&format!(
                    "sglang:num_running_reqs{{{rank},dp_rank=\"{dp}\"}} 1\n\
                     sglang:gen_throughput{{{rank},dp_rank=\"{dp}\"}} {rate}\n\
                     sglang:generation_tokens_total{{{rank},dp_rank=\"{dp}\"}} 1000\n\
                     sglang:inter_token_latency_seconds_sum{{{rank},dp_rank=\"{dp}\"}} 5\n"
                ));
            }
        }
        let mut samples = parse_prometheus(&body);
        let metrics = normalize(&mut samples).unwrap();
        assert_eq!(metrics.decode_tps, Some(300.0));
        assert_eq!(metrics.batch.decode_tokens, Some(2000.0));
        assert_eq!(metrics.batch.decode_seconds, Some(10.0));
        assert!(samples.iter().any(|sample| {
            sample.name == "llamacpp:requests_processing" && sample.value == 2.0
        }));
        assert!(samples.iter().any(|sample| {
            sample.name == "llamacpp:tokens_predicted_total" && sample.value == 2000.0
        }));
    }

    #[test]
    fn kv_pool_abstains_when_capacity_and_usage_cover_different_ranks() {
        let text = "sglang:num_used_tokens{dp_rank=\"0\"} 100\n\
                    sglang:max_total_num_tokens{dp_rank=\"1\"} 1000\n";
        let batch = parse(text).batch;
        assert_eq!(batch.kv_used_tokens, None);
        assert_eq!(batch.kv_capacity_tokens, None);
    }

    #[test]
    fn live_prefill_uses_realtime_compute_only_when_the_primary_series_is_absent() {
        let fallback = format!(
            "sglang:realtime_tokens_total{{{RANK0},mode=\"prefill_compute\"}} 100\n\
             sglang:realtime_tokens_total{{{RANK0},mode=\"prefill_cache\"}} 900\n\
             sglang:realtime_tokens_total{{{RANK1},mode=\"prefill_compute\"}} 100\n"
        );
        let counters = parse(&fallback).prefill_tokens;
        assert_eq!(counters.values().copied().collect::<Vec<_>>(), vec![100.0]);
        let both = fallback + "sglang:prefill_effective_tokens_total{mode=\"input\"} 200\n";
        assert_eq!(
            parse(&both)
                .prefill_tokens
                .values()
                .copied()
                .collect::<Vec<_>>(),
            vec![200.0]
        );
    }

    #[test]
    fn live_counters_give_prefill_and_decode_time() {
        let text = format!(
            "sglang:per_stage_req_latency_seconds_sum{{{RANK0},stage=\"prefill_forward\"}} 2.0\n\
             sglang:per_stage_req_latency_seconds_sum{{{RANK0},stage=\"request_process\"}} 99.0\n\
             sglang:realtime_tokens_total{{{RANK0},mode=\"prefill_compute\"}} 9621.0\n\
             sglang:realtime_tokens_total{{{RANK0},mode=\"prefill_cache\"}} 433170.0\n\
             sglang:realtime_tokens_total{{{RANK0},mode=\"decode\"}} 357146.0\n\
             sglang:prompt_tokens_histogram_sum{{model_name=\"m\"}} 531342.0\n\
             sglang:prompt_tokens_histogram_count{{model_name=\"m\"}} 290.0\n\
             sglang:generation_tokens_histogram_sum{{model_name=\"m\"}} 432028.0\n\
             sglang:generation_tokens_total{{model_name=\"m\"}} 433000.0\n\
             sglang:inter_token_latency_seconds_sum{{model_name=\"m\"}} 1695.0\n"
        );
        let mut samples = parse_prometheus(&text);
        let batch = normalize(&mut samples).unwrap().batch;
        assert_eq!(batch.prefill_seconds, Some(2.0));
        assert_eq!(batch.prefill_tokens, Some(9621.0));
        assert_eq!(batch.decode_seconds, Some(1695.0));
        assert_eq!(batch.decode_tokens, Some(433000.0));
        assert_eq!(batch.finished_requests, Some(290.0));
        assert_eq!(batch.finished_prompt_tokens, Some(531342.0));
        assert_eq!(batch.finished_generated_tokens, Some(432028.0));
        // The generation counter still feeds the canonical token total.
        assert!(samples
            .iter()
            .any(|s| s.name == "llamacpp:tokens_predicted_total" && s.value == 433000.0));
    }

    #[test]
    fn decode_time_without_the_generation_counter_is_unavailable() {
        let text = "sglang:inter_token_latency_seconds_sum{model_name=\"m\"} 5.0\n";
        let batch = parse(text).batch;
        assert_eq!(batch.decode_seconds, None);
        assert_eq!(batch.decode_tokens, None);
    }
}
