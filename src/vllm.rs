//! vLLM V1 Prometheus telemetry. Rates use consecutive samples per engine.

use std::{collections::BTreeMap, time::Instant};

use crate::llama::{metric_label, MetricSample};

#[derive(Default)]
struct Engine {
    running: Option<f64>,
    waiting: Option<f64>,
    prompt: Option<f64>,
    cached: Option<f64>,
    generated: Option<f64>,
    computed: Option<f64>,
}

type EngineKey = (Option<String>, Option<String>);

#[derive(Default)]
pub(crate) struct VllmMetrics {
    pub model: Option<String>,
    engines: BTreeMap<EngineKey, Engine>,
}

impl VllmMetrics {
    pub(crate) fn normalize(samples: &mut Vec<MetricSample>) -> Option<Self> {
        let mut metrics = Self::default();
        for sample in samples.iter().filter(|sample| sample.value >= 0.0) {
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
                _ => continue,
            };
            let key = (
                metric_label(sample, "model_name"),
                metric_label(sample, "engine"),
            );
            let observed = field(metrics.engines.entry(key).or_default());
            // Ignore duplicate observations of the same engine instead of
            // adding the same exporter series twice.
            *observed = Some(observed.map_or(sample.value, |value| value.max(sample.value)));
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
