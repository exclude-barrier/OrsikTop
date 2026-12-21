//! vLLM V1 Prometheus telemetry. Rates use consecutive samples per engine.

use std::{
    collections::{BTreeMap, BTreeSet},
    time::Instant,
};

use crate::batch::BatchTelemetry;
use crate::llama::{metric_label, MetricSample};

#[derive(Default)]
struct Engine {
    running: Option<f64>,
    waiting: Option<f64>,
    prompt: Option<f64>,
    cached: Option<f64>,
    generated: Option<f64>,
    computed: Option<f64>,
    /// `vllm:kv_cache_usage_perc`: KV-pool occupancy as a fraction
    /// (`1.0` = full), despite the metric name.
    kv_usage: Option<f64>,
    /// Finished-request histogram sums and count.
    finished: Option<f64>,
    finished_prompt: Option<f64>,
    finished_generated: Option<f64>,
    prefill_computed: Option<f64>,
    prefill_seconds: Option<f64>,
    decode_seconds: Option<f64>,
}

type EngineKey = (Option<String>, Option<String>);

#[derive(Default)]
pub(crate) struct VllmMetrics {
    pub model: Option<String>,
    engines: BTreeMap<EngineKey, Engine>,
    /// KV-pool capacity in tokens per `engine` label, from the
    /// `kv_cache_size_tokens` label of `vllm:cache_config_info`. The info
    /// series carries no `model_name`, so it is joined by engine afterwards.
    kv_capacity: BTreeMap<Option<String>, f64>,
}

impl VllmMetrics {
    pub(crate) fn normalize(samples: &mut Vec<MetricSample>) -> Option<Self> {
        let mut metrics = Self::default();
        let mut conflicts = BTreeSet::new();
        let mut capacity_conflicts = BTreeSet::new();
        for sample in samples.iter() {
            if sample.name == "vllm:cache_config_info" {
                if sample.value < 0.0 {
                    let key = metric_label(sample, "engine");
                    metrics.kv_capacity.remove(&key);
                    capacity_conflicts.insert(key);
                    continue;
                }
                if let Some(capacity) = metric_label(sample, "kv_cache_size_tokens")
                    .and_then(|raw| raw.parse::<f64>().ok())
                    .filter(|value| value.is_finite() && *value >= 1.0)
                {
                    let key = metric_label(sample, "engine");
                    if !capacity_conflicts.contains(&key) {
                        if metrics
                            .kv_capacity
                            .get(&key)
                            .is_some_and(|old| *old != capacity)
                        {
                            metrics.kv_capacity.remove(&key);
                            capacity_conflicts.insert(key);
                        } else {
                            metrics.kv_capacity.insert(key, capacity);
                        }
                    }
                }
                continue;
            }
            let field: fn(&mut Engine) -> &mut Option<f64> = match sample.name.as_str() {
                "vllm:num_requests_running" => |engine| &mut engine.running,
                "vllm:num_requests_waiting" => |engine| &mut engine.waiting,
                "vllm:prompt_tokens_total" => |engine| &mut engine.prompt,
                "vllm:prompt_tokens_cached_total" => |engine| &mut engine.cached,
                "vllm:generation_tokens_total" => |engine| &mut engine.generated,
                "vllm:prompt_tokens_by_source_total"
                    if metric_label(sample, "source").as_deref() == Some("local_compute") =>
                {
                    |engine| &mut engine.computed
                }
                "vllm:kv_cache_usage_perc" => |engine| &mut engine.kv_usage,
                "vllm:request_prompt_tokens_count" => |engine| &mut engine.finished,
                "vllm:request_prompt_tokens_sum" => |engine| &mut engine.finished_prompt,
                "vllm:request_generation_tokens_sum" => |engine| &mut engine.finished_generated,
                "vllm:request_prefill_kv_computed_tokens_sum" => {
                    |engine| &mut engine.prefill_computed
                }
                "vllm:request_prefill_time_seconds_sum" => |engine| &mut engine.prefill_seconds,
                "vllm:request_decode_time_seconds_sum" => |engine| &mut engine.decode_seconds,
                _ => continue,
            };
            let key = (
                metric_label(sample, "model_name"),
                metric_label(sample, "engine"),
            );
            let series = (key.clone(), sample.name.clone());
            let observed = field(metrics.engines.entry(key).or_default());
            // Identical duplicates are harmless, but conflicting observations
            // cannot prove a single counter baseline. Do not select the max.
            if !conflicts.contains(&series) {
                // Register the engine even if its only exposed field is
                // invalid, so other engines cannot form a partial total.
                if sample.value < 0.0
                    || (sample.name == "vllm:kv_cache_usage_perc" && sample.value > 1.0)
                    || observed.is_some_and(|old| old != sample.value)
                {
                    *observed = None;
                    conflicts.insert(series);
                } else {
                    *observed = Some(sample.value);
                }
            }
        }
        let first = metrics.engines.keys().next()?;
        metrics.model = first
            .0
            .as_ref()
            .filter(|model| {
                metrics
                    .engines
                    .keys()
                    .all(|(name, _)| name.as_ref() == Some(model))
            })
            .cloned();

        type ReadMetric = fn(&Engine) -> Option<f64>;
        let canonical: [(&str, ReadMetric); 5] = [
            ("llamacpp:requests_processing", |engine| engine.running),
            ("llamacpp:requests_deferred", |engine| engine.waiting),
            ("llamacpp:prompt_tokens_total", |engine| engine.prompt),
            ("llamacpp:prompt_tokens_cached_total", |engine| {
                engine.cached
            }),
            ("llamacpp:tokens_predicted_total", |engine| engine.generated),
        ];
        *samples = canonical
            .into_iter()
            .filter_map(|(name, read)| {
                let value = metrics.engines.values().map(read).sum::<Option<f64>>()?;
                value.is_finite().then(|| MetricSample {
                    name: name.to_string(),
                    labels: None,
                    value,
                })
            })
            .collect();
        Some(metrics)
    }

    /// Server-wide totals across engines. A field is available only when every
    /// engine reports it, so a partial sum is never shown as the server total.
    pub(crate) fn batch(&self) -> BatchTelemetry {
        let sum = |read: fn(&Engine) -> Option<f64>| {
            if self.engines.is_empty() {
                return None;
            }
            self.engines
                .values()
                .map(read)
                .sum::<Option<f64>>()
                .filter(|value| value.is_finite())
        };
        let kv_capacity = |engine: &Option<String>| self.kv_capacity.get(engine).copied();
        let unique_pool_ids: BTreeSet<_> = self.engines.keys().map(|(_, engine)| engine).collect();
        let (kv_used_tokens, kv_capacity_tokens) = if self.engines.is_empty()
            || unique_pool_ids.len() != self.engines.len()
        {
            (None, None)
        } else {
            (
                self.engines
                    .iter()
                    .map(|((_, engine), metrics)| Some(metrics.kv_usage? * kv_capacity(engine)?))
                    .sum::<Option<f64>>(),
                self.engines
                    .keys()
                    .map(|(_, engine)| kv_capacity(engine))
                    .sum::<Option<f64>>(),
            )
        };
        BatchTelemetry {
            kv_used_tokens,
            kv_capacity_tokens,
            prefill_tokens: sum(|engine| engine.prefill_computed),
            prefill_seconds: sum(|engine| engine.prefill_seconds),
            decode_tokens: sum(|engine| engine.finished_generated),
            decode_seconds: sum(|engine| engine.decode_seconds),
            finished_requests: sum(|engine| engine.finished),
            finished_prompt_tokens: sum(|engine| engine.finished_prompt),
            finished_generated_tokens: sum(|engine| engine.finished_generated),
        }
    }

    pub(crate) fn live_rates(
        &self,
        received_at: Instant,
        previous: Option<&(Instant, Self)>,
    ) -> (Option<f64>, Option<f64>) {
        let Some((previous_at, previous)) = previous else {
            return (None, None);
        };
        let elapsed = received_at
            .saturating_duration_since(*previous_at)
            .as_secs_f64();
        if elapsed == 0.0 || self.engines.len() != previous.engines.len() {
            return (None, None);
        }

        let rate = |counter: fn(&Engine) -> Option<f64>| {
            let tokens = self
                .engines
                .iter()
                .map(|(key, current)| {
                    let current = counter(current)?;
                    let previous = counter(previous.engines.get(key)?)?;
                    (current >= previous).then_some(current - previous)
                })
                .sum::<Option<f64>>()?;
            let rate = tokens / elapsed;
            rate.is_finite().then_some(rate)
        };
        // Use the explicitly computed prompt-token series. The total prompt
        // counter also includes cache hits.
        (
            rate(|engine| engine.computed),
            rate(|engine| engine.generated),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::llama::parse_prometheus;

    fn engine_lines(engine: &str, kv: f64, scale: f64) -> String {
        let l = format!("engine=\"{engine}\",model_name=\"m\"");
        format!(
            "vllm:cache_config_info{{block_size=\"64\",engine=\"{engine}\",kv_cache_size_tokens=\"1000\"}} 1.0\n\
             vllm:num_requests_running{{{l}}} 2.0\n\
             vllm:kv_cache_usage_perc{{{l}}} {kv}\n\
             vllm:request_prompt_tokens_count{{{l}}} {c}\n\
             vllm:request_prompt_tokens_sum{{{l}}} {p}\n\
             vllm:request_generation_tokens_sum{{{l}}} {g}\n\
             vllm:request_prefill_kv_computed_tokens_sum{{{l}}} {pc}\n\
             vllm:request_prefill_time_seconds_sum{{{l}}} {ps}\n\
             vllm:request_decode_time_seconds_sum{{{l}}} {ds}\n",
            c = 4.0 * scale,
            p = 400.0 * scale,
            g = 800.0 * scale,
            pc = 300.0 * scale,
            ps = 0.5 * scale,
            ds = 8.0 * scale,
        )
    }

    #[test]
    fn batch_totals_sum_engines_and_join_kv_capacity_by_engine() {
        let text = engine_lines("0", 0.25, 1.0) + &engine_lines("1", 0.5, 2.0);
        let mut samples = parse_prometheus(&text);
        let metrics = VllmMetrics::normalize(&mut samples).expect("vLLM detected");
        // The info series has no model_name and must not become an engine.
        assert_eq!(metrics.model.as_deref(), Some("m"));
        let batch = metrics.batch();
        assert_eq!(batch.kv_capacity_tokens, Some(2000.0));
        assert_eq!(batch.kv_used_tokens, Some(250.0 + 500.0));
        assert_eq!(batch.finished_requests, Some(12.0));
        assert_eq!(batch.prefill_tokens, Some(900.0));
        assert_eq!(batch.prefill_seconds, Some(1.5));
        assert_eq!(batch.decode_tokens, Some(2400.0));
        assert_eq!(batch.decode_seconds, Some(24.0));
    }

    #[test]
    fn conflicting_engine_counters_do_not_create_a_rate() {
        let parse = |text| VllmMetrics::normalize(&mut parse_prometheus(text)).unwrap();
        let previous = parse("vllm:generation_tokens_total{engine=\"0\"} 10");
        let current = parse(concat!(
            "vllm:generation_tokens_total{engine=\"0\"} 20\n",
            "vllm:generation_tokens_total{engine=\"0\"} 1000\n",
            "vllm:generation_tokens_total{engine=\"0\"} 20"
        ));
        let at = Instant::now();
        let later = at + std::time::Duration::from_secs(1);
        let rates = current.live_rates(later, Some(&(at, previous)));
        assert_eq!(rates, (None, None));
    }

    #[test]
    fn invalid_only_engine_is_not_dropped_from_aggregates() {
        let body = concat!(
            "vllm:generation_tokens_total{engine=\"0\"} 500\n",
            "vllm:generation_tokens_total{engine=\"1\"} -1\n",
            "vllm:cache_config_info{engine=\"0\",kv_cache_size_tokens=\"1000\"} 1\n",
            "vllm:kv_cache_usage_perc{engine=\"0\"} 0.25\n",
            "vllm:kv_cache_usage_perc{engine=\"1\"} 1.2\n"
        );
        let mut samples = parse_prometheus(body);
        let metrics = VllmMetrics::normalize(&mut samples).unwrap();
        assert_eq!(metrics.engines.len(), 2);
        assert!(samples.is_empty());
        assert_eq!(metrics.batch().kv_used_tokens, None);
        let at = Instant::now();
        let earlier = VllmMetrics::normalize(&mut parse_prometheus(
            "vllm:generation_tokens_total{engine=\"0\"} 100\n",
        ))
        .unwrap();
        assert_eq!(
            metrics.live_rates(at + std::time::Duration::from_secs(1), Some(&(at, earlier))),
            (None, None)
        );
    }

    #[test]
    fn multiple_models_cannot_double_count_one_kv_pool() {
        let text = engine_lines("0", 0.25, 1.0)
            + "vllm:kv_cache_usage_perc{engine=\"0\",model_name=\"other\"} 0.25\n";
        let batch = VllmMetrics::normalize(&mut parse_prometheus(&text))
            .unwrap()
            .batch();
        assert_eq!(batch.kv_used_tokens, None);
        assert_eq!(batch.kv_capacity_tokens, None);
    }

    #[test]
    fn a_missing_engine_series_leaves_the_total_unavailable() {
        let text = engine_lines("0", 0.25, 1.0)
            + "vllm:num_requests_running{engine=\"1\",model_name=\"m\"} 0.0\n";
        let mut samples = parse_prometheus(&text);
        let batch = VllmMetrics::normalize(&mut samples).unwrap().batch();
        assert_eq!(batch.kv_used_tokens, None);
        assert_eq!(batch.kv_capacity_tokens, None);
        assert_eq!(batch.decode_seconds, None);
    }
}
