//! Native adapter for the Strata inference server's JSON `/metrics` API.
//!
//! llama.cpp exposes `/metrics` in the Prometheus text exposition format.
//! Strata answers the same path with HTTP 200 and a JSON object
//! (`engine`, `live`, `requests`, `conversation_cache`, `requests_kept`,
//! `totals`, `hardware`, `hardware_static`, `history`, `time`). Treating that
//! body as Prometheus yields no samples, which OrsikTop used to report as
//! "metrics off" even though the endpoint answered.
//!
//! This module recognises the Strata object and normalises the cumulative
//! counters into the same canonical [`MetricSample`] names the Prometheus path
//! produces, so the existing field mapping, counter-reset handling and
//! live-throughput logic in `llama` are reused unchanged. Only values the
//! verified schema actually provides are mapped; a field Strata does not
//! expose (context high-water mark, active requests, cache tokens) stays
//! absent, and an absent/null metric is never fabricated as `0`.
//!
//! Verified against Strata build `0.1.40`. No field is assumed to be present,
//! the resolver tolerates nesting changes by matching a leaf key or its last
//! two path segments, and arrays (`requests`, `history`) are ignored so
//! per-request / rolling-sample numbers cannot masquerade as aggregates.

use serde_json::Value;

use crate::llama::MetricSample;

/// A top-level group that, together with `totals`, identifies Strata telemetry.
/// Used only for recognition; none is required to be present individually.
const MARKER_GROUPS: &[&str] = &[
    "engine",
    "live",
    "requests_kept",
    "hardware",
    "hardware_static",
    "conversation_cache",
];

/// One canonical metric name and the Strata leaf aliases that may carry it.
struct Canonical {
    /// The llama.cpp-style metric name the existing mapping logic looks up.
    name: &'static str,
    /// Accepted leaf key spellings, most canonical first. Matched against a
    /// leaf's own key or its last two joined path segments.
    aliases: &'static [&'static str],
    /// Multiplier applied to the raw value (for example ms → s).
    scale: f64,
    /// Preferred enclosing group when more than one group could match.
    group: Option<&'static str>,
}

/// Canonical names must match the lookup lists in `llama::LlamaMonitor::sample`.
///
/// Strata's `totals` object holds the cumulative counters; `prompt_ms` /
/// `decode_ms` are accumulated **milliseconds**, so they are scaled to seconds.
/// The same canonical name may appear twice with different units (seconds first
/// so an explicit seconds field wins over a milliseconds field).
const CANONICAL: &[Canonical] = &[
    Canonical {
        name: "llamacpp:prompt_tokens_total",
        aliases: &[
            "prompt_tokens",
            "prompt_tokens_total",
            "total_prompt_tokens",
            "prompt_token_count",
            "prompt_eval_count",
            "prefill_tokens",
        ],
        scale: 1.0,
        group: Some("totals"),
    },
    Canonical {
        name: "llamacpp:tokens_predicted_total",
        aliases: &[
            "output_tokens",
            "generated_tokens",
            "generated_tokens_total",
            "completion_tokens",
            "predicted_tokens",
            "tokens_predicted",
        ],
        scale: 1.0,
        group: Some("totals"),
    },
    Canonical {
        name: "llamacpp:prompt_seconds_total",
        aliases: &[
            "prompt_seconds",
            "prompt_seconds_total",
            "prompt_time_seconds",
            "prompt_eval_seconds",
            "prefill_seconds",
        ],
        scale: 1.0,
        group: Some("totals"),
    },
    Canonical {
        name: "llamacpp:prompt_seconds_total",
        aliases: &["prompt_ms", "prompt_time_ms", "prompt_eval_ms"],
        scale: 0.001,
        group: Some("totals"),
    },
    Canonical {
        name: "llamacpp:tokens_predicted_seconds_total",
        aliases: &[
            "generation_seconds",
            "generation_seconds_total",
            "generation_time_seconds",
            "decode_seconds",
            "predicted_seconds",
            "eval_seconds",
        ],
        scale: 1.0,
        group: Some("totals"),
    },
    Canonical {
        name: "llamacpp:tokens_predicted_seconds_total",
        aliases: &["decode_ms", "generation_ms", "generation_time_ms"],
        scale: 0.001,
        group: Some("totals"),
    },
    // Strata has no active-request gauge; `queued` is the deferred count.
    Canonical {
        name: "llamacpp:requests_deferred",
        aliases: &[
            "queued",
            "requests_queued",
            "queue_depth",
            "deferred_requests",
            "requests_deferred",
        ],
        scale: 1.0,
        group: Some("live"),
    },
    // Speculative decoding: offered/accepted draft counters give the existing
    // acceptance math (accepted / draft) without inventing a draft *count*.
    Canonical {
        name: "llamacpp:spec_decode_num_draft_tokens_total",
        aliases: &[
            "drafts_offered",
            "draft_tokens_offered",
            "draft_tokens_total",
        ],
        scale: 1.0,
        group: Some("totals"),
    },
    Canonical {
        name: "llamacpp:spec_decode_num_accepted_tokens_total",
        aliases: &[
            "drafts_accepted",
            "accepted_tokens_total",
            "num_accepted_tokens",
        ],
        scale: 1.0,
        group: Some("totals"),
    },
];

/// True when a parsed `/metrics` body is a Strata telemetry object rather than
/// some other JSON payload. Recognition requires the `totals` group plus at
/// least one further Strata marker, so an unrelated JSON object cannot be
/// mistaken for Strata metrics.
pub(crate) fn is_strata_metrics(value: &Value) -> bool {
    let Some(map) = value.as_object() else {
        return false;
    };
    if !map.get("totals").is_some_and(Value::is_object) {
        return false;
    }
    MARKER_GROUPS.iter().any(|group| map.contains_key(*group))
}

/// The `totals.since` epoch-seconds timestamp, used to detect a Strata counter
/// reset (process restart) so a fresh baseline is taken instead of a delta
/// across the gap.
pub(crate) fn totals_since(value: &Value) -> Option<f64> {
    value.get("totals")?.get("since")?.as_f64()
}

/// Strata's request phase, normalized from `live.state` to a small closed set
/// so the TUI can label activity without parsing server text. An unrecognised
/// or absent state maps to `None`, leaving the existing activity heuristics in
/// charge (no new state machine).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum StrataPhase {
    /// Model is loaded and no request is in flight.
    Idle,
    /// The prompt is being read (prefill).
    Reading,
    /// Tokens are being generated (decode).
    Generating,
}

/// Strata's live-phase fields relevant to throughput presentation.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct StrataLive {
    /// `live.state` lower-cased (`idle`, `reading`, `generating`, ...), or
    /// `None` when the field is absent.
    pub state: Option<String>,
    /// Normalized phase derived from `state`; `None` when absent/unrecognised.
    pub phase: Option<StrataPhase>,
    /// Authoritative **windowed** decode rate (`live.tok_s`, tok/s), reported
    /// only while Strata is actually generating. `None` when Strata is idle or
    /// still reading the prompt, so a previous request's speed is never shown
    /// as current.
    pub decode_tps: Option<f64>,
    /// Mean prefill speed of the active request, not instantaneous throughput.
    pub request_prefill_mean_tps: Option<f64>,
    /// Active request prompt length (`live.prompt_tokens`). This is the current
    /// request's prompt size — request progress, **not** retained KV occupancy.
    /// `None` when no request is active.
    pub request_prompt_tokens: Option<u64>,
    /// Active request generated-token progress (`live.generated`). `None` when
    /// no request is active.
    pub request_generated: Option<u64>,
}

/// Strata's configured context capacity (`engine.max_context`, falling back to
/// `engine.context`). This is capacity only — never occupancy. Used to seed the
/// CTX denominator when `/props` did not supply `n_ctx`.
pub(crate) fn engine_capacity(value: &Value) -> Option<u64> {
    let engine = value.get("engine")?;
    engine
        .get("max_context")
        .and_then(Value::as_u64)
        .filter(|capacity| *capacity > 0)
        .or_else(|| {
            engine
                .get("context")
                .and_then(Value::as_u64)
                .filter(|capacity| *capacity > 0)
        })
}

/// Read Strata's live state and the authoritative windowed decode rate.
///
/// Only `state == "generating"` yields a decode rate: `live.tok_s` is the
/// current `live.tok_s_window_s` window rate. `live.tok_s_mean` (per-request
/// mean) and `live.prefill_tok_s_mean` (per-request prefill mean) are
/// deliberately **not** surfaced as instantaneous speeds. A missing/unknown
/// state yields no rate even when `tok_s` is present, so a value cannot be
/// shown without phase evidence. A reported `0.0` while generating is kept as
/// a real zero.
pub(crate) fn live_rates(value: &Value) -> StrataLive {
    let live = value.get("live");
    let state = live
        .and_then(|live| live.get("state"))
        .and_then(Value::as_str)
        .map(|state| state.to_ascii_lowercase());
    let phase = state.as_deref().and_then(|state| match state {
        "idle" => Some(StrataPhase::Idle),
        "reading" => Some(StrataPhase::Reading),
        "generating" => Some(StrataPhase::Generating),
        _ => None,
    });
    let decode_tps = if state.as_deref() == Some("generating") {
        live.and_then(|live| live.get("tok_s"))
            .and_then(Value::as_f64)
            .filter(|value| value.is_finite() && *value >= 0.0)
    } else {
        None
    };
    // Active-request progress only while a request is genuinely in flight; the
    // idle values are null, and gating on the state prevents any retained
    // number from being read as a current request.
    let active = matches!(state.as_deref(), Some("reading") | Some("generating"));
    let request_prefill_mean_tps = if active {
        live.and_then(|live| live.get("prefill_tok_s_mean"))
            .and_then(Value::as_f64)
            .filter(|value| value.is_finite() && *value > 0.0)
    } else {
        None
    };
    let read_u64 = |key: &str| live.and_then(|live| live.get(key)).and_then(Value::as_u64);
    let (request_prompt_tokens, request_generated) = if active {
        (read_u64("prompt_tokens"), read_u64("generated"))
    } else {
        (None, None)
    };
    StrataLive {
        state,
        phase,
        decode_tps,
        request_prefill_mean_tps,
        request_prompt_tokens,
        request_generated,
    }
}

/// Normalise a Strata `/metrics` object into canonical `MetricSample`s. The
/// result may be empty when the counters are absent; callers still treat a
/// recognised Strata endpoint as available (see `llama::parse_metrics_body`).
pub(crate) fn extract_samples(value: &Value) -> Vec<MetricSample> {
    let mut leaves = Vec::new();
    let mut path = Vec::new();
    flatten(value, &mut path, &mut leaves);

    let mut samples: Vec<MetricSample> = Vec::new();
    for canonical in CANONICAL {
        if samples.iter().any(|sample| sample.name == canonical.name) {
            continue;
        }
        // A missing group must not let an unrelated look-alike become
        // a counter or a live queue gauge.
        if let Some(found) = resolve(&leaves, canonical.aliases, canonical.group) {
            samples.push(MetricSample {
                name: canonical.name.to_string(),
                labels: None,
                value: found.value * canonical.scale,
            });
        }
    }
    samples
}

/// A finite numeric leaf and the normalised path that reached it.
struct Leaf {
    path: Vec<String>,
    value: f64,
}

/// Lower-case ASCII alphanumerics only, so `prompt_tokens`, `promptTokens`
/// and `prompt-tokens` all normalise to `prompttokens`.
fn normalize(segment: &str) -> String {
    segment
        .chars()
        .filter(|ch| ch.is_ascii_alphanumeric())
        .map(|ch| ch.to_ascii_lowercase())
        .collect()
}

/// Collect finite numeric object leaves. Arrays are skipped: Strata's
/// `requests` and `history` arrays hold per-request / rolling-sample numbers
/// that must not be read as aggregate counters.
fn flatten(value: &Value, path: &mut Vec<String>, out: &mut Vec<Leaf>) {
    match value {
        Value::Object(map) => {
            for (key, child) in map {
                path.push(normalize(key));
                flatten(child, path, out);
                path.pop();
            }
        }
        Value::Number(number) => {
            if let Some(found) = number.as_f64() {
                if found.is_finite() {
                    out.push(Leaf {
                        path: path.clone(),
                        value: found,
                    });
                }
            }
        }
        _ => {}
    }
}

/// Resolve the first alias that matches any leaf. Alias order encodes priority,
/// so the most canonical spelling wins.
///
/// An existing top-level canonical group restricts every alias lookup to
/// that group. The shallowest matching path wins within each alias.
fn resolve<'a>(leaves: &'a [Leaf], aliases: &[&str], group: Option<&str>) -> Option<&'a Leaf> {
    aliases.iter().find_map(|alias| {
        let wanted = normalize(alias);
        leaves
            .iter()
            .filter(|leaf| {
                !wanted.is_empty()
                    && leaf.value >= 0.0
                    && group.is_none_or(|group| leaf.path.len() > 1 && leaf.path[0] == group)
                    && leaf_matches(leaf, &wanted)
            })
            .min_by_key(|leaf| leaf.path.len())
    })
}

/// A leaf matches when its own key or its last two joined path segments equal
/// the alias, so both `totals.prompt_tokens` and `totals.prompt.tokens` map to
/// the `prompt_tokens` alias.
fn leaf_matches(leaf: &Leaf, wanted: &str) -> bool {
    let len = leaf.path.len();
    if len == 0 {
        return false;
    }
    if leaf.path[len - 1] == wanted {
        return true;
    }
    len >= 2 && format!("{}{}", leaf.path[len - 2], leaf.path[len - 1]) == wanted
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn value_of(samples: &[MetricSample], name: &str) -> Option<f64> {
        samples
            .iter()
            .find(|sample| sample.name == name)
            .map(|sample| sample.value)
    }

    #[test]
    fn recognizes_strata_objects_only() {
        assert!(is_strata_metrics(&json!({
            "totals": {}, "engine": {}, "live": {}, "requests_kept": 3
        })));
        // `totals` alone is not enough, and non-objects never match.
        assert!(!is_strata_metrics(&json!({ "totals": {} })));
        assert!(!is_strata_metrics(&json!({ "engine": "strata" })));
        assert!(!is_strata_metrics(&json!([1, 2, 3])));
        assert!(!is_strata_metrics(&json!("totals")));
    }

    #[test]
    fn maps_the_verified_strata_schema() {
        // Shape captured from Strata 0.1.40 (values synthetic).
        let value = json!({
            "engine": { "model": "qwen3.8", "context": 196608, "spec": 6, "mtp_max": 4 },
            "live": {
                "state": "generating",
                "queued": 2,
                "tok_s": 123.9,
                "tok_s_mean": 130.1,
                "prefill_tok_s_mean": 1027.4
            },
            "requests_kept": 13,
            "totals": {
                "since": 1791570652.70886,
                "requests": 13,
                "prompt_tokens": 160961,
                "reused": 70688,
                "output_tokens": 698,
                "prompt_ms": 43698.2,
                "decode_ms": 5853.0,
                "drafts_offered": 592,
                "drafts_accepted": 479
            },
            "conversation_cache": { "enabled": false, "requests": 13, "prompt_tokens": 160961 },
            "hardware": { "tok_s": 123.9, "tok_s_mean": 130.1, "gpu_util": 41 },
            "history": { "tok_s": [1, 2, 3], "gpu_power": [50.0, null, 56.89] }
        });
        let samples = extract_samples(&value);
        assert_eq!(
            value_of(&samples, "llamacpp:prompt_tokens_total"),
            Some(160961.0)
        );
        assert_eq!(
            value_of(&samples, "llamacpp:tokens_predicted_total"),
            Some(698.0)
        );
        // ms → s.
        assert_eq!(
            value_of(&samples, "llamacpp:prompt_seconds_total"),
            Some(43.6982)
        );
        assert_eq!(
            value_of(&samples, "llamacpp:tokens_predicted_seconds_total"),
            Some(5.853)
        );
        assert_eq!(value_of(&samples, "llamacpp:requests_deferred"), Some(2.0));
        assert_eq!(
            value_of(&samples, "llamacpp:spec_decode_num_draft_tokens_total"),
            Some(592.0)
        );
        assert_eq!(
            value_of(&samples, "llamacpp:spec_decode_num_accepted_tokens_total"),
            Some(479.0)
        );
        // No Strata equivalent: these must stay absent, never fabricated.
        assert_eq!(value_of(&samples, "llamacpp:n_tokens_max"), None);
        assert_eq!(value_of(&samples, "llamacpp:requests_processing"), None);
        assert_eq!(
            value_of(&samples, "llamacpp:prompt_tokens_cached_total"),
            None
        );
        // Hardware / live gauges must not be mapped as averages.
        assert_eq!(
            value_of(&samples, "llamacpp:predicted_tokens_seconds"),
            None
        );
        assert_eq!(value_of(&samples, "llamacpp:prompt_tokens_seconds"), None);
        assert_eq!(
            value_of(&samples, "llamacpp:spec_decode_num_drafts_total"),
            None
        );
    }

    #[test]
    fn totals_since_is_exposed() {
        let value = json!({ "totals": { "since": 1791570652.70886 }, "engine": {} });
        assert_eq!(totals_since(&value), Some(1791570652.70886));
        assert_eq!(totals_since(&json!({ "totals": {} })), None);
        assert_eq!(totals_since(&json!({})), None);
    }

    #[test]
    fn ignores_arrays_and_null_leaves() {
        // `requests`/`history` arrays and null gauges must not be read as
        // aggregate counters; only `totals` counts.
        let value = json!({
            "engine": {},
            "totals": { "prompt_tokens": 10, "output_tokens": 4 },
            "requests": [ { "prompt_tokens": 999, "output_tokens": 888 } ],
            "history": { "tok_s": [1, 2, 3] },
            "live": { "queued": null }
        });
        let samples = extract_samples(&value);
        assert_eq!(
            value_of(&samples, "llamacpp:prompt_tokens_total"),
            Some(10.0)
        );
        assert_eq!(
            value_of(&samples, "llamacpp:tokens_predicted_total"),
            Some(4.0)
        );
        assert_eq!(value_of(&samples, "llamacpp:requests_deferred"), None);
    }

    #[test]
    fn an_explicit_seconds_field_wins_over_milliseconds() {
        let value = json!({
            "engine": {},
            "totals": { "prompt_seconds": 20.0, "prompt_ms": 99999.0 }
        });
        assert_eq!(
            value_of(&extract_samples(&value), "llamacpp:prompt_seconds_total"),
            Some(20.0)
        );
    }

    #[test]
    fn tolerates_split_keys_and_camel_case() {
        let value = json!({
            "engine": {},
            "totals": { "prompt": { "tokens": 7 }, "outputTokens": 3 }
        });
        let samples = extract_samples(&value);
        assert_eq!(
            value_of(&samples, "llamacpp:prompt_tokens_total"),
            Some(7.0)
        );
        assert_eq!(
            value_of(&samples, "llamacpp:tokens_predicted_total"),
            Some(3.0)
        );
    }

    #[test]
    fn prefers_totals_over_other_groups() {
        // `conversation_cache.prompt_tokens` and `live.queued` must not shadow
        // the canonical `totals` counters.
        let value = json!({
            "engine": {},
            "totals": { "prompt_tokens": 500 },
            "conversation_cache": { "prompt_tokens": 3 },
            "live": { "queued": 1 }
        });
        assert_eq!(
            value_of(&extract_samples(&value), "llamacpp:prompt_tokens_total"),
            Some(500.0)
        );
    }

    #[test]
    fn tries_later_aliases_inside_the_top_level_group() {
        let value = json!({
            "totals": { "prefill_tokens": 500 },
            "live": { "prompt_tokens": 7 },
            "hardware": { "totals": { "prompt_tokens": 3 } }
        });
        assert_eq!(
            value_of(&extract_samples(&value), "llamacpp:prompt_tokens_total"),
            Some(500.0)
        );
    }

    #[test]
    fn a_missing_totals_counter_is_not_borrowed_from_another_group() {
        // `totals` exists but omits prompt_tokens: a cache/live look-alike must
        // not become the cumulative counter. The metric stays absent.
        let value = json!({
            "engine": {},
            "totals": { "output_tokens": 4 },
            "conversation_cache": { "prompt_tokens": 999 },
            "live": { "prompt_tokens": 7 }
        });
        let samples = extract_samples(&value);
        assert_eq!(value_of(&samples, "llamacpp:prompt_tokens_total"), None);
        assert_eq!(
            value_of(&samples, "llamacpp:tokens_predicted_total"),
            Some(4.0)
        );
    }

    #[test]
    fn live_rates_report_the_windowed_decode_rate_only_while_generating() {
        let generating = json!({
            "engine": {}, "totals": {},
            "live": {
                "state": "generating",
                "tok_s": 120.3,
                "tok_s_mean": 132.3,
                "prefill_tok_s_mean": 336.3,
                "tok_s_window_s": 2.0
            }
        });
        let live = live_rates(&generating);
        assert_eq!(live.state.as_deref(), Some("generating"));
        // The instantaneous window rate is used, not the per-request means.
        assert_eq!(live.decode_tps, Some(120.3));
        assert_eq!(live.request_prefill_mean_tps, Some(336.3));
    }

    #[test]
    fn live_rates_never_report_a_rate_while_idle_or_reading() {
        for state in ["idle", "reading", "Idle"] {
            let value = json!({
                "engine": {}, "totals": {},
                "live": { "state": state, "tok_s": null }
            });
            assert_eq!(live_rates(&value).decode_tps, None, "state={state}");
        }

        // A missing/unknown state yields no rate even when tok_s is present:
        // the phase must be explicit before a speed is shown.
        let unknown = json!({
            "engine": {}, "totals": {}, "live": { "tok_s": 50.0 }
        });
        assert_eq!(live_rates(&unknown).decode_tps, None);
        assert_eq!(live_rates(&unknown).state, None);
    }

    #[test]
    fn live_rates_keep_an_explicit_zero_while_generating() {
        // A genuine measured zero is not the same as unavailable.
        let zero = json!({
            "engine": {}, "totals": {},
            "live": { "state": "generating", "tok_s": 0.0 }
        });
        assert_eq!(live_rates(&zero).decode_tps, Some(0.0));
    }

    #[test]
    fn live_rates_ignore_non_finite_and_wrongly_typed_values() {
        let value = json!({
            "engine": {}, "totals": {},
            "live": { "state": "generating", "tok_s": "120.3" }
        });
        assert_eq!(live_rates(&value).decode_tps, None);
        let invalid = json!({ "live": {
            "state": "generating", "tok_s": -5.0, "prefill_tok_s_mean": -1.0
        }});
        assert_eq!(live_rates(&invalid).decode_tps, None);
        assert_eq!(live_rates(&invalid).request_prefill_mean_tps, None);
    }

    #[test]
    fn live_rates_normalize_the_phase() {
        for (state, expected) in [
            ("idle", StrataPhase::Idle),
            ("reading", StrataPhase::Reading),
            ("Generating", StrataPhase::Generating),
        ] {
            let value = json!({ "engine": {}, "totals": {}, "live": { "state": state } });
            assert_eq!(live_rates(&value).phase, Some(expected), "state={state}");
        }

        // An unknown or absent state stays unmapped so the existing activity
        // heuristics apply rather than a guessed phase.
        let unknown = json!({ "engine": {}, "totals": {}, "live": { "state": "sleeping" } });
        assert_eq!(live_rates(&unknown).phase, None);
        let absent = json!({ "engine": {}, "totals": {}, "live": {} });
        assert_eq!(live_rates(&absent).phase, None);
    }

    #[test]
    fn engine_capacity_prefers_max_context_then_context() {
        assert_eq!(
            engine_capacity(&json!({ "engine": { "max_context": 196608, "context": 1 } })),
            Some(196608)
        );
        assert_eq!(
            engine_capacity(&json!({ "engine": { "context": 4096 } })),
            Some(4096)
        );
        // Zero or missing is not a capacity.
        assert_eq!(
            engine_capacity(&json!({ "engine": { "max_context": 0 } })),
            None
        );
        assert_eq!(engine_capacity(&json!({ "engine": {} })), None);
        assert_eq!(engine_capacity(&json!({})), None);
    }

    #[test]
    fn live_rates_expose_active_request_progress_only_while_active() {
        let generating = json!({
            "engine": {}, "totals": {},
            "live": { "state": "generating", "prompt_tokens": 27281, "generated": 546 }
        });
        let live = live_rates(&generating);
        assert_eq!(live.request_prompt_tokens, Some(27281));
        assert_eq!(live.request_generated, Some(546));

        let reading = json!({
            "engine": {}, "totals": {},
            "live": { "state": "reading", "prompt_tokens": 1000 }
        });
        let live = live_rates(&reading);
        assert_eq!(live.request_prompt_tokens, Some(1000));
        assert_eq!(live.request_generated, None);

        // Idle values (even if the server left numbers behind) are not a live
        // request and must not be shown as current progress.
        let idle = json!({
            "engine": {}, "totals": {},
            "live": { "state": "idle", "prompt_tokens": 9999, "generated": 999,
                "prefill_tok_s_mean": 1000.0 }
        });
        let live = live_rates(&idle);
        assert_eq!(live.request_prompt_tokens, None);
        assert_eq!(live.request_generated, None);
        assert_eq!(live.request_prefill_mean_tps, None);
    }

    #[test]
    fn absent_live_group_does_not_borrow_queue_from_totals() {
        let value = json!({"engine": {}, "totals": {"queued": 9, "prompt_tokens": -1}});
        let samples = extract_samples(&value);
        assert_eq!(value_of(&samples, "llamacpp:requests_deferred"), None);
        assert_eq!(value_of(&samples, "llamacpp:prompt_tokens_total"), None);
    }
}
