//! Extracted from the former monolithic `llama.rs`. Behavior-preserving split.
use serde_json::Value;

use super::{parse_prometheus, MetricSample, MetricsFormat, ParsedMetrics};

/// Dispatch a `/metrics` body by its actual shape instead of assuming
/// Prometheus. A body that starts with `{`/`[` is JSON: it is parsed once and
/// accepted only when it is a recognised Strata object, so pretty-printed JSON
/// can never reach the line-oriented Prometheus parser (which would otherwise
/// manufacture bogus samples from `"key": value` lines). Everything else is
/// treated as Prometheus text.
pub(super) fn parse_metrics_body(text: &str) -> ParsedMetrics {
    let trimmed = text.trim_start();
    if trimmed.starts_with('{') || trimmed.starts_with('[') {
        match serde_json::from_str::<Value>(trimmed) {
            Ok(value) if crate::strata::is_strata_metrics(&value) => ParsedMetrics {
                samples: crate::strata::extract_samples(&value),
                format: Some(
                    if value["conversation"].is_object()
                        && value["live"]["slots"]["queue_depth"].is_number()
                        && value["live"]["kv"].is_object()
                    {
                        MetricsFormat::Basalt
                    } else {
                        MetricsFormat::Strata
                    },
                ),
                strata_since: crate::strata::totals_since(&value),
                strata_live: Some(crate::strata::live_rates(&value)),
                strata_capacity: crate::strata::engine_capacity(&value),
                sglang: None,
                vllm: None,
                json: true,
            },
            _ => ParsedMetrics {
                samples: Vec::new(),
                format: None,
                strata_since: None,
                strata_live: None,
                strata_capacity: None,
                sglang: None,
                vllm: None,
                json: true,
            },
        }
    } else {
        let mut samples = parse_prometheus(text);
        let sglang = crate::sglang::normalize(&mut samples);
        let vllm = if sglang.is_none() {
            crate::vllm::VllmMetrics::normalize(&mut samples)
        } else {
            None
        };
        let format = if sglang.is_some() {
            MetricsFormat::Sglang
        } else if vllm.is_some() {
            MetricsFormat::Vllm
        } else {
            MetricsFormat::Prometheus
        };
        ParsedMetrics {
            samples,
            format: Some(format),
            strata_since: None,
            strata_live: None,
            strata_capacity: None,
            sglang,
            vllm,
            json: false,
        }
    }
}

/// Select an unlabelled nonnegative aggregate. An invalid or conflicting
/// preferred series is unavailable, rather than silently using an alias.
pub(super) fn pick_metric_opt(metrics: &[MetricSample], names: &[&str]) -> Option<f64> {
    for name in names {
        let mut matching = metrics
            .iter()
            .filter(|sample| sample.name == **name && sample.labels.is_none());
        if let Some(first) = matching.next() {
            let value = first.value;
            return (value.is_finite()
                && value >= 0.0
                && matching.all(|sample| sample.value == value))
            .then_some(value);
        }
    }
    None
}

/// Lifetime average rate from a monotonic token counter and a seconds counter.
/// `None` when either is absent or the denominator is not positive.
pub(super) fn average_over_seconds(tokens: Option<f64>, seconds: Option<f64>) -> Option<f64> {
    let tokens = tokens?;
    let seconds = seconds?;
    if !tokens.is_finite() || tokens < 0.0 || !seconds.is_finite() || seconds <= 0.0 {
        return None;
    }
    let rate = tokens / seconds;
    rate.is_finite().then_some(rate)
}

/// Delta of a monotonic counter. `None` when a value is non-finite or the
/// counter decreased (reset): unavailable for that sample, never a fake `0`.
pub(super) fn counter_delta_opt(current: f64, previous: f64) -> Option<f64> {
    if current.is_finite() && previous.is_finite() && previous >= 0.0 && current >= previous {
        Some(current - previous)
    } else {
        None
    }
}

/// Live throughput from a counter pair over `seconds`. `None` when either value
/// is absent (also covers a reset via `counter_delta_opt`).
pub(super) fn counter_rate(
    current: Option<f64>,
    previous: Option<f64>,
    seconds: f64,
) -> Option<f64> {
    let (current, previous) = (current?, previous?);
    if !seconds.is_finite() || seconds <= 0.0 {
        return None;
    }
    let rate = counter_delta_opt(current, previous)? / seconds;
    rate.is_finite().then_some(rate)
}
