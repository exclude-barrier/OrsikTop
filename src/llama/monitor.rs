//! Extracted from the former monolithic `llama.rs`. Behavior-preserving split.
//! `LlamaMonitor` state machine: concurrent /props, /metrics and /slots fetches,
//! counter baselines and the derived `LlmStats`.
use std::{
    thread,
    time::{Duration, Instant},
};

use reqwest::{blocking::Client, StatusCode};
use serde_json::Value;

use super::{
    apply_local_spec_fallback, apply_slots_json, average_over_seconds, classify_backend,
    completion_split, counter_delta_opt, counter_rate, endpoint_is_loopback, endpoint_url,
    fetch_json, fetch_raw, join_or, json_string, json_u64_path, local_speculative_process_config,
    model_display_name, parse_metrics_body, pick_metric_opt, sanitize_error_text, slot_delta_tps,
    speculative_config, CachedProps, JsonOutcome, LlamaMonitor, LlmStats, LocalSpeculativeConfig,
    MetricsFormat, MetricsOutcome, ParsedMetrics, PreviousMetricCounters, PreviousSlotCounters,
    SlotCounter, SpeculativeConfig, LLM_CONNECT_TIMEOUT_MS, LLM_REQUEST_TIMEOUT_MS, PROPS_REFRESH,
    SLOT_STALL_HOLD, SPEC_ACCEPTANCE_HOLD, SPEC_REFRESH, UNKNOWN_MODEL_LABEL,
};

use super::{LiveRate, RateSource};

impl LlamaMonitor {
    pub fn new(server: &str) -> Result<Self, reqwest::Error> {
        // Loopback endpoints bypass the ambient proxy configuration
        // (HTTP_PROXY/HTTPS_PROXY/ALL_PROXY): a proxy env var without a
        // matching NO_PROXY must not intercept traffic to 127.0.0.1/::1 for
        // a server on this machine. Remote endpoints keep reqwest's default
        // env-proxy behavior so an explicitly configured remote server stays
        // usable behind a corporate proxy.
        let mut builder = Client::builder()
            .connect_timeout(Duration::from_millis(LLM_CONNECT_TIMEOUT_MS))
            .timeout(Duration::from_millis(LLM_REQUEST_TIMEOUT_MS))
            // Monitor exactly the configured endpoint: never silently follow
            // a redirect to another host/port.
            .redirect(reqwest::redirect::Policy::none());
        if endpoint_is_loopback(server) {
            builder = builder.no_proxy();
        }
        let client = builder.build()?;

        Ok(Self {
            client,
            base: server.trim_end_matches('/').to_string(),
            previous_metrics: PreviousMetricCounters::default(),
            previous_vllm: None,
            sglang_prefill: std::collections::VecDeque::new(),
            previous_slots: PreviousSlotCounters::default(),
            finished_decode: None,
            generated_delta: None,
            props: CachedProps::default(),
            last_spec_acceptance_pct: None,
            last_spec_acceptance_at: None,
            props_dirty: true,
            local_spec: None,
            local_spec_scanned_at: None,
            last_metrics_format: None,
            last_strata_since: None,
        })
    }

    pub fn sample(&mut self) -> LlmStats {
        let mut stats = LlmStats::default();

        // /props, /metrics and /slots are independent endpoints, so fetch them
        // concurrently: the poll cycle is bounded by the slowest single request
        // instead of the sum of the three. /props is amortized to the 30 s
        // refresh window; when it is due it runs alongside the other two.
        let fetch_props = self.props_needs_refresh();
        let (props_result, metrics_result, (slots_result, slots_received_at)) =
            thread::scope(|scope| {
                let client = &self.client;
                let base = &self.base;
                let props_handle = if fetch_props {
                    Some(scope.spawn(move || fetch_json(client, endpoint_url(base, "props")).0))
                } else {
                    None
                };
                let metrics_handle =
                    scope.spawn(move || fetch_raw(client, endpoint_url(base, "metrics")));
                let slots_handle =
                    scope.spawn(move || fetch_json(client, endpoint_url(base, "slots")));

                (
                    props_handle.map(|handle| {
                        join_or(
                            handle,
                            JsonOutcome::Unreachable("props fetch task panicked".to_string()),
                        )
                    }),
                    join_or(
                        metrics_handle,
                        MetricsOutcome::Unreachable("metrics fetch task panicked".to_string()),
                    ),
                    join_or(
                        slots_handle,
                        (
                            JsonOutcome::Unreachable("slots fetch task panicked".to_string()),
                            None,
                        ),
                    ),
                )
            });

        if let Some(props_result) = props_result {
            self.apply_props_result(props_result);
        }
        stats.model = self.props.model.clone();
        stats.context_size = self.props.context_size;
        stats.props_slot_count = self.props.total_slots;
        stats.spec_enabled = self.props.spec_enabled;
        stats.spec_is_mtp = self.props.spec_is_mtp;
        stats.spec_n_max = self.props.spec_n_max;

        // Fill in the fields the server's own responses did not decide from
        // the local server process CLI (see `apply_local_spec_fallback`).
        if let Some(local_spec) = self.local_spec_config() {
            apply_local_spec_fallback(&self.props, &mut stats, local_spec);
        }

        // /metrics and /slots are independent endpoints: a metrics-disabled or
        // failing server must not hide a healthy /slots response. The metrics
        // outcome decides only whether the metric-derived fields are
        // available; /slots is applied below regardless.
        let (metrics_text, metrics_received_at) = match metrics_result {
            MetricsOutcome::Ok(text, at) => (Some(text), Some(at)),
            MetricsOutcome::Http(status) => {
                stats.error = if status == StatusCode::NOT_IMPLEMENTED {
                    "/metrics disabled; start llama.cpp with --metrics".to_string()
                } else {
                    format!("/metrics returned HTTP {status}")
                };
                (None, None)
            }
            MetricsOutcome::Body(err) => {
                stats.error = format!("metrics response error: {err}");
                (None, None)
            }
            MetricsOutcome::Unreachable(err) => {
                stats.error = format!("cannot reach llama.cpp: {err}");
                (None, None)
            }
        };
        // A 2xx body carries metric data only when it parses to samples, or is
        // a recognised Strata JSON telemetry object whose cumulative counters
        // are normalised by the adapter. A body with no usable telemetry must
        // not be presented as a real set of zeroes.
        let parsed = metrics_text
            .as_deref()
            .map(parse_metrics_body)
            .unwrap_or_else(|| ParsedMetrics {
                samples: Vec::new(),
                format: None,
                strata_since: None,
                strata_live: None,
                strata_capacity: None,
                sglang: None,
                vllm: None,
                json: false,
            });
        let metrics = parsed.samples;
        let strata_live = parsed.strata_live;
        stats.metrics_available = match parsed.format {
            // A recognised Strata endpoint is available even when a particular
            // sample exposes no counters: the fields stay `—`, not fabricated.
            Some(MetricsFormat::Strata | MetricsFormat::Basalt) => true,
            Some(MetricsFormat::Sglang | MetricsFormat::Vllm) => true,
            Some(MetricsFormat::Prometheus) => metrics_text.is_some() && !metrics.is_empty(),
            None => false,
        };
        if metrics_text.is_some() && !stats.metrics_available {
            stats.error = if parsed.json {
                "/metrics returned an unrecognized JSON format".to_string()
            } else {
                "/metrics returned no metrics".to_string()
            };
        }
        // Backend is identified from the parsed wire body, never assumed (a
        // reachable `/metrics` alone does not imply a backend). Computed from
        // the already-parsed sample; no extra request.
        stats.backend = classify_backend(parsed.format, &metrics);
        // Capacity fallback: if /props did not supply n_ctx, a recognised Strata
        // engine reports its configured context; use it as the CTX denominator
        // (capacity only — never occupancy). /slots n_ctx still refines it below.
        if stats.context_size == 0 {
            if let Some(capacity) = parsed.strata_capacity {
                stats.context_size = capacity;
            }
        }

        // Slot state is served by its own endpoint and stays valid (and
        // visible) when /metrics is disabled or failing.
        let slots_outcome = self.apply_slots_outcome(&mut stats, slots_result);

        // The server is reachable when either endpoint answered successfully;
        // missing metric values are unavailable, not zero.
        stats.connected = stats.metrics_available || stats.slots_available;

        // Current llama.cpp names first, older names retained as compatibility fallbacks.
        stats.prompt_total = pick_metric_opt(
            &metrics,
            &[
                "llamacpp:prompt_tokens_total",
                "llamacpp:tokens_evaluated_total",
                "llamacpp_prompt_tokens_total",
                "prompt_tokens_total",
            ],
        );
        stats.prompt_cached_total =
            pick_metric_opt(&metrics, &["llamacpp:prompt_tokens_cached_total"]);
        stats.generated_total = pick_metric_opt(
            &metrics,
            &[
                "llamacpp:tokens_predicted_total",
                "llamacpp_predicted_tokens_total",
                "predicted_tokens_total",
            ],
        );
        stats.prompt_seconds_total = pick_metric_opt(&metrics, &["llamacpp:prompt_seconds_total"]);
        stats.generation_seconds_total =
            pick_metric_opt(&metrics, &["llamacpp:tokens_predicted_seconds_total"]);

        // Prefer monotonic token/time counters. The legacy throughput gauges have
        // had upstream regressions where they report 0 while inference is active,
        // so they are only a fallback when the counters are absent.
        stats.prompt_avg_tps = average_over_seconds(stats.prompt_total, stats.prompt_seconds_total)
            .or_else(|| {
                pick_metric_opt(
                    &metrics,
                    &[
                        "llamacpp:prompt_tokens_seconds",
                        "llamacpp_prompt_tokens_seconds",
                    ],
                )
            });
        stats.generation_avg_tps =
            average_over_seconds(stats.generated_total, stats.generation_seconds_total).or_else(
                || {
                    pick_metric_opt(
                        &metrics,
                        &[
                            "llamacpp:predicted_tokens_seconds",
                            "llamacpp_predicted_tokens_seconds",
                        ],
                    )
                },
            );
        stats.active_requests = pick_metric_opt(
            &metrics,
            &[
                "llamacpp:requests_processing",
                "llamacpp_requests_processing",
                "requests_processing",
            ],
        );
        stats.deferred_requests = pick_metric_opt(
            &metrics,
            &[
                "llamacpp:requests_deferred",
                "llamacpp_requests_deferred",
                "requests_deferred",
            ],
        );
        stats.context_high_watermark = pick_metric_opt(
            &metrics,
            &["llamacpp:n_tokens_max", "llamacpp_n_tokens_max"],
        )
        // A negative gauge would saturate to a real-looking 0 watermark.
        .filter(|value| *value >= 0.0)
        .map(|value| value as u64);
        stats.spec_drafts_total =
            pick_metric_opt(&metrics, &["llamacpp:spec_decode_num_drafts_total"]);
        stats.spec_draft_tokens =
            pick_metric_opt(&metrics, &["llamacpp:spec_decode_num_draft_tokens_total"]);
        stats.spec_accepted_tokens = pick_metric_opt(
            &metrics,
            &["llamacpp:spec_decode_num_accepted_tokens_total"],
        );
        if stats.spec_drafts_total.is_some_and(|value| value > 0.0)
            || stats.spec_draft_tokens.is_some_and(|value| value > 0.0)
            || stats.spec_accepted_tokens.is_some_and(|value| value > 0.0)
        {
            stats.spec_enabled = true;
        }

        // A wire-format switch (llama.cpp ↔ Strata) or a Strata counter reset
        // (`totals.since` change) makes the stored baseline incomparable, so
        // drop it instead of diffing across implementations or a restart.
        // An unavailable metrics endpoint is not evidence that the backend
        // changed. Preserve independent slot baselines through such an outage.
        let current_format = parsed.format.filter(|_| stats.metrics_available);
        let format_changed = self.last_metrics_format.is_some()
            && current_format.is_some()
            && self.last_metrics_format != current_format;
        let json_slot_backend = matches!(
            parsed.format,
            Some(MetricsFormat::Strata | MetricsFormat::Basalt)
        );
        let since_changed = json_slot_backend
            && parsed.strata_since.is_some()
            && self.last_strata_since.is_some()
            && parsed.strata_since != self.last_strata_since;
        if format_changed || since_changed {
            self.previous_metrics = PreviousMetricCounters::default();
            self.previous_slots = PreviousSlotCounters::default();
            self.finished_decode = None;
            self.sglang_prefill.clear();
            self.last_spec_acceptance_pct = None;
            self.last_spec_acceptance_at = None;
        }
        if current_format.is_some() {
            self.last_metrics_format = current_format;
        } else {
            self.sglang_prefill.clear();
        }
        // An omitted timestamp is not a new identity. Keep the last known
        // Strata session across missing fields, but not a proven format switch.
        if format_changed {
            self.last_strata_since = None;
        }
        if json_slot_backend && parsed.strata_since.is_some() {
            self.last_strata_since = parsed.strata_since;
        }

        let metric_live = if let Some(at) = metrics_received_at.filter(|_| stats.metrics_available)
        {
            self.update_metric_counters(&mut stats, at)
        } else {
            // No /metrics: leave the metric-derived throughput unavailable
            // rather than deriving it from zeroed counters, and drop the
            // counter baseline so the first sample after recovery cannot
            // report a delta averaged over the whole outage. The last
            // generated-token delta belongs to an earlier sample; keeping it
            // would let a request that finishes during the outage be
            // reconciled against it and report a fabricated decode rate.
            self.previous_metrics = PreviousMetricCounters::default();
            self.generated_delta = None;
            (None, None)
        };
        let mut slot_prompt_live = None;
        match (slots_outcome, slots_received_at) {
            (Some(slots), Some(at)) => {
                // A formally successful /slots array is not enough: if its
                // entries cannot be paired by a verified identity, the
                // aggregated /metrics counters are used instead of fabricating
                // per-slot deltas. A dimension the slot path cannot derive falls
                // back to the aggregate counter for that dimension only.
                let split = self.previous_slots.at.and_then(|previous_at| {
                    let seconds = at.saturating_duration_since(previous_at).as_secs_f64();
                    completion_split(&self.previous_slots.slots, &slots)
                        .map(|split| (split, seconds))
                });
                let slot_live = self.update_live_slot_throughput(slots, at);
                slot_prompt_live = slot_live.0;
                let metric_live = (
                    metric_live.0,
                    self.reconcile_finished_decode(metric_live.1, split, at),
                );
                let (prompt, generation) = LiveRate::from_slots_and_metrics(slot_live, metric_live);
                stats.set_live_rates(prompt, generation);
            }
            _ => {
                self.finished_decode = None;
                let (prompt, generation) =
                    LiveRate::from_slots_and_metrics((None, None), metric_live);
                stats.set_live_rates(prompt, generation);
                self.previous_slots = PreviousSlotCounters::default();
            }
        }

        // Strata's cumulative `totals` only advance at/near request completion,
        // so counter deltas are not a live rate. Use Strata's authoritative
        // windowed decode rate while it explicitly reports `state=generating`;
        // otherwise report unavailable (`—`) rather than a stale or fabricated
        // speed. Only verified /slots deltas can supply live prefill. The
        // separately reported per-request mean must not enter the live graph.
        if json_slot_backend {
            let live = strata_live.unwrap_or_default();
            use crate::strata::StrataPhase;
            let prompt = match live.phase {
                Some(StrataPhase::Reading | StrataPhase::Generating) => slot_prompt_live,
                _ => None,
            };
            if parsed.format == Some(MetricsFormat::Basalt) {
                stats.last_prefill_mean_tps = live.request_prefill_mean_tps;
            } else {
                stats.request_prefill_mean_tps = live.request_prefill_mean_tps;
            }
            stats.set_live_rates(
                LiveRate(prompt, RateSource::SlotDelta),
                LiveRate(
                    live.decode_tps,
                    if parsed.format == Some(MetricsFormat::Basalt) {
                        RateSource::BasaltReported
                    } else {
                        RateSource::StrataWindow
                    },
                ),
            );
            stats.strata_phase = live.phase;
            // Reuse the already-fetched /metrics for active request progress on
            // a version whose /slots carries no progress counters (Strata
            // 0.1.40). Only fills a gap; a newer /slots value is not overridden.
            if stats.request_prompt_tokens.is_none() {
                stats.request_prompt_tokens = live.request_prompt_tokens;
            }
            if stats.request_generated_tokens.is_none() {
                stats.request_generated_tokens = live.request_generated;
            }
        }

        if let (Some(sglang), Some(at)) = (parsed.sglang, metrics_received_at) {
            if stats.context_size == 0 {
                stats.context_size = sglang.context_capacity.unwrap_or_default();
            }
            if stats.model.is_empty() {
                if let Some(model) = sglang.model {
                    stats.model = crate::redact::sanitize_display_text(
                        &model,
                        super::MAX_MODEL_DISPLAY_CHARS,
                    );
                }
            }
            stats.spec_enabled |= sglang.spec_enabled;
            stats.spec_batch_acceptance_pct = sglang.spec_batch_acceptance_pct;
            sglang.batch.apply(&mut stats);
            // Completed-request totals are reported separately from live rates.
            let source = if sglang.prefill_realtime {
                RateSource::SglangRealtime
            } else {
                RateSource::SglangEffective
            };
            let prompt = self.sglang_prefill_rate(sglang.prefill_tokens, at);
            stats.set_live_rates(
                LiveRate(prompt, source),
                LiveRate(sglang.decode_tps, RateSource::SglangGauge),
            );
        }

        self.previous_vllm = match (parsed.vllm, metrics_received_at) {
            (Some(vllm), Some(at)) => {
                if stats.model.is_empty() {
                    if let Some(model) = vllm.model.as_deref() {
                        stats.model = crate::redact::sanitize_display_text(
                            model,
                            super::MAX_MODEL_DISPLAY_CHARS,
                        );
                    }
                }
                let (prompt, generation) = vllm.live_rates(at, self.previous_vllm.as_ref());
                stats.set_live_rates(
                    LiveRate(prompt, RateSource::VllmCompute),
                    LiveRate(generation, RateSource::VllmGenerated),
                );
                vllm.batch().apply(&mut stats);
                Some((at, vllm))
            }
            _ => None,
        };

        if stats.model.is_empty() {
            stats.model = UNKNOWN_MODEL_LABEL.to_string();
        }

        // Free-text errors can carry server-influenced transport/framing detail
        // (reqwest source chain, malformed-payload diagnostics). Strip terminal
        // control characters and bound the length here, at the single boundary
        // where untrusted text enters `LlmStats`, so no consumer (TUI or
        // `orsiktop diag`) can be injected through the error string. URLs were
        // already redacted at construction.
        sanitize_error_text(&mut stats);

        stats
    }

    pub(super) fn sglang_prefill_rate(
        &mut self,
        counters: crate::sglang::PrefillCounters,
        now: Instant,
    ) -> Option<f64> {
        let history = &mut self.sglang_prefill;
        if counters.is_empty() {
            history.clear();
            return None;
        }
        if history.back().is_some_and(|(_, previous)| {
            counters.len() != previous.len()
                || counters
                    .iter()
                    .any(|(series, value)| previous.get(series).is_none_or(|old| value < old))
        }) {
            history.clear();
        }
        // Keep the sample immediately before the window, including when
        // the polling interval itself is longer than five seconds.
        let window = Duration::from_secs(5);
        while history
            .get(1)
            .is_some_and(|(at, _)| now.duration_since(*at) >= window)
        {
            history.pop_front();
        }
        let rate = history.front().and_then(|(at, previous)| {
            let seconds = now.duration_since(*at).as_secs_f64();
            let delta = counters
                .iter()
                .map(|(series, value)| value - previous[series])
                .sum::<f64>();
            (seconds > 0.0 && delta.is_finite())
                .then(|| delta / seconds)
                .filter(|rate| rate.is_finite())
        });
        history.push_back((now, counters));
        rate
    }

    pub(crate) fn props_needs_refresh(&self) -> bool {
        self.props_dirty
            || self
                .props
                .last_refresh
                .map(|at| at.elapsed() >= PROPS_REFRESH)
                .unwrap_or(true)
    }

    /// Returns the cached local-server spec config, re-scanning `/proc` only
    /// when the `SPEC_REFRESH` window has elapsed (or never scanned). For
    /// non-loopback endpoints the scan is skipped entirely (returns `None`),
    /// matching `local_speculative_process_config`. The result — including
    /// "no local server found" — is cached for the window, so a dead local
    /// server does not cost a `/proc` walk on every 250 ms sample.
    pub(crate) fn local_spec_config(&mut self) -> Option<LocalSpeculativeConfig> {
        let due = self
            .local_spec_scanned_at
            .map(|at| at.elapsed() >= SPEC_REFRESH)
            .unwrap_or(true);
        if due {
            self.local_spec = local_speculative_process_config(&self.base);
            self.local_spec_scanned_at = Some(Instant::now());
        }
        self.local_spec
    }

    pub(crate) fn apply_props_result(&mut self, outcome: JsonOutcome) {
        let props = match outcome {
            JsonOutcome::Ok(props) => props,
            JsonOutcome::Http(
                StatusCode::NOT_FOUND
                | StatusCode::METHOD_NOT_ALLOWED
                | StatusCode::NOT_IMPLEMENTED,
            ) => {
                self.props_dirty = false;
                self.props.last_refresh = Some(Instant::now());
                return;
            }
            // A transient /props failure must not extend the 30 s window: the
            // next sample retries while the cached props keep being shown.
            JsonOutcome::Http(..) | JsonOutcome::Unreachable(..) | JsonOutcome::Invalid(..) => {
                self.props_dirty = true;
                return;
            }
        };

        self.props_dirty = false;
        self.props.last_refresh = Some(Instant::now());

        self.props.context_size = json_u64_path(&props, &["default_generation_settings", "n_ctx"])
            .or_else(|| json_u64_path(&props, &["n_ctx"]))
            .unwrap_or(self.props.context_size);
        self.props.total_slots = props
            .get("total_slots")
            .and_then(Value::as_u64)
            .unwrap_or(self.props.total_slots);

        // Merge the nested (`default_generation_settings`) and root variants,
        // nested field taking precedence. A successful response that mentions
        // the speculative config is then authoritative: the cache is replaced,
        // not accumulated, so an explicit disable (`false`/`0`/empty) clears
        // the previous state and a changed `n_max` (3 → 8) is adopted. A
        // response with no speculative information at all leaves the cache
        // untouched, so older servers do not erase what was already known.
        let nested = props
            .get("default_generation_settings")
            .map(speculative_config);
        let root = speculative_config(&props);
        // The nested variant wins per field; root fills what it omits. The
        // type is taken from whichever source actually carried a `types`
        // string, so a root `speculative.types` is not silently mixed with a
        // nested variant that describes the type differently.
        let type_source = nested.filter(|spec| spec.types_known);
        let merged = SpeculativeConfig {
            present: nested.is_some_and(|spec| spec.present) || root.present,
            enabled: nested.and_then(|spec| spec.enabled).or(root.enabled),
            is_mtp: type_source.map_or(root.is_mtp, |spec| spec.is_mtp),
            n_max: nested.and_then(|spec| spec.n_max).or(root.n_max),
            types_known: type_source.is_some() || root.types_known,
            named_type: type_source.map_or(root.named_type, |spec| spec.named_type),
        };
        if merged.present {
            let n_max = merged.n_max.filter(|value| *value > 0);
            // A named MTP type implies speculative decoding is enabled even
            // when the server did not send the `speculative` boolean.
            self.props.spec_enabled = merged.enabled.unwrap_or(n_max.is_some() || merged.is_mtp);
            self.props.spec_enabled_known = merged.enabled.is_some();
            self.props.spec_is_mtp = merged.is_mtp;
            self.props.spec_named_type = merged.named_type;
            self.props.spec_n_max_known = merged.n_max.is_some();
            self.props.spec_n_max = n_max;
        }

        let model = json_string(&props, &["model_name", "model_alias", "model_path"])
            .map(|value| model_display_name(&value));
        if let Some(model) = model.filter(|name| !name.is_empty()) {
            self.props.model = model;
        }
    }

    pub(crate) fn update_metric_counters(
        &mut self,
        stats: &mut LlmStats,
        now: Instant,
    ) -> (Option<f64>, Option<f64>) {
        let mut live = (None, None);
        self.generated_delta = None;

        if let Some(previous_at) = self.previous_metrics.at {
            let seconds = now.saturating_duration_since(previous_at).as_secs_f64();
            if seconds > 0.0 {
                self.generated_delta = stats
                    .generated_total
                    .zip(self.previous_metrics.generated_total)
                    .and_then(|(current, previous)| counter_delta_opt(current, previous))
                    .map(|delta| (delta, seconds));
                live.0 = counter_rate(
                    stats.prompt_total,
                    self.previous_metrics.prompt_total,
                    seconds,
                );
                live.1 = counter_rate(
                    stats.generated_total,
                    self.previous_metrics.generated_total,
                    seconds,
                );
            }

            // Acceptance needs an identified draft delta from present counters.
            // Otherwise (absent counters, reset, or no progress) the last value
            // is held briefly, then dropped — never fabricated as 0.
            let draft_delta = match (stats.spec_draft_tokens, self.previous_metrics.draft_total) {
                (Some(now_drafts), Some(previous_drafts)) => {
                    counter_delta_opt(now_drafts, previous_drafts).filter(|delta| *delta > 0.0)
                }
                _ => None,
            };
            // Acceptance needs a *present* draft delta AND a *present* accepted
            // delta; a missing accepted counter is unknown, not "0 accepted".
            let accepted_delta = match (
                stats.spec_accepted_tokens,
                self.previous_metrics.accepted_total,
            ) {
                (Some(now_accepted), Some(previous_accepted)) => {
                    counter_delta_opt(now_accepted, previous_accepted)
                }
                _ => None,
            };
            if let (Some(draft_delta), Some(accepted_delta)) = (draft_delta, accepted_delta) {
                let acceptance = (accepted_delta / draft_delta * 100.0).clamp(0.0, 100.0);
                self.last_spec_acceptance_pct = Some(acceptance);
                self.last_spec_acceptance_at = Some(now);
                stats.spec_acceptance_pct = Some(acceptance);
            } else if self
                .last_spec_acceptance_at
                .is_some_and(|at| now.saturating_duration_since(at) <= SPEC_ACCEPTANCE_HOLD)
            {
                stats.spec_acceptance_pct = self.last_spec_acceptance_pct;
            }
        }

        // Only a *present* sample may become the baseline: storing a fabricated
        // `None`/0 here would make the first real sample after a gap look like a
        // spike.
        self.previous_metrics.at = Some(now);
        self.previous_metrics.prompt_total = stats.prompt_total;
        self.previous_metrics.generated_total = stats.generated_total;
        self.previous_metrics.draft_total = stats.spec_draft_tokens;
        self.previous_metrics.accepted_total = stats.spec_accepted_tokens;
        live
    }

    /// The aggregate decode rate with finished requests reconciled.
    ///
    /// llama.cpp adds a request's whole decode count to
    /// `tokens_predicted_total` only when the request finishes, while the
    /// slot's own counter resets. On that sample the slot delta is
    /// unavailable and the plain aggregate delta would put every token of the
    /// request into one interval (a 100 tok/s stream read as 600 tok/s). The
    /// tokens the slots already showed live are subtracted from the jump, so
    /// only the unseen tail plus the progress of still-busy slots remains. A
    /// jump that arrives a sample late (the two endpoints are read
    /// separately) is absorbed by the carried balance, which expires after
    /// `SLOT_STALL_HOLD` so a request the counter never absorbs cannot
    /// suppress later rates.
    pub(super) fn reconcile_finished_decode(
        &mut self,
        metric_rate: Option<f64>,
        split: Option<(super::slots::CompletionSplit, f64)>,
        now: Instant,
    ) -> Option<f64> {
        let carried = self
            .finished_decode
            .filter(|(at, _)| now.saturating_duration_since(*at) < SLOT_STALL_HOLD);
        let finished = split.map_or(0, |(split, _)| split.finished_before) as f64;
        let pending = carried.map_or(0.0, |(_, tokens)| tokens) + finished;
        if pending <= 0.0 {
            self.finished_decode = None;
            return metric_rate;
        }
        let recorded_at = if finished > 0.0 {
            now
        } else {
            carried.map_or(now, |(at, _)| at)
        };
        let Some((delta, metric_seconds)) = self.generated_delta else {
            self.finished_decode = Some((recorded_at, pending));
            return if finished > 0.0 { None } else { metric_rate };
        };
        let absorbed = delta.min(pending);
        let tail = delta - absorbed;
        let remaining = pending - absorbed;
        self.finished_decode = (remaining > 0.0).then_some((recorded_at, remaining));
        match split {
            Some((split, seconds)) if finished > 0.0 && seconds > 0.0 => {
                Some((tail + split.continuing as f64) / seconds)
            }
            _ => Some(tail / metric_seconds),
        }
    }

    /// Update the slot-counter baseline and return the verified per-dimension
    /// live throughput `(prompt_tps, generation_tps)`. Each element is `None`
    /// when it cannot be derived safely; the caller then uses the aggregated
    /// `/metrics` value for that dimension.
    pub(super) fn update_live_slot_throughput(
        &mut self,
        slots: Vec<SlotCounter>,
        now: Instant,
    ) -> (Option<f64>, Option<f64>) {
        let mut held = false;
        let live = match self.previous_slots.at {
            Some(previous_at) => {
                let elapsed = now.saturating_duration_since(previous_at);
                let live =
                    slot_delta_tps(&self.previous_slots.slots, &slots, elapsed.as_secs_f64());
                // llama.cpp answers /slots while a decode runs and advances
                // the counters only when a chunk finishes. With a long prompt
                // or a deep context one chunk outlasts several samples, so a
                // busy slot reports zero deltas between chunks. Keep the old
                // baseline then: the next moving sample averages over the
                // whole chunk instead of alternating 0 and a spike.
                held = matches!(
                    live,
                    (Some(0.0), Some(0.0)) | (Some(0.0), None) | (None, Some(0.0))
                ) && self.previous_slots.slots == slots
                    && elapsed < SLOT_STALL_HOLD
                    && slots.iter().any(|slot| slot.processing == Some(true));
                live
            }
            None => (None, None),
        };
        if held {
            return match self.previous_slots.live {
                (None, None) => live,
                previous => previous,
            };
        }

        self.previous_slots.at = Some(now);
        self.previous_slots.slots = slots;
        self.previous_slots.live = live;
        live
    }

    pub(crate) fn apply_slots_outcome(
        &self,
        stats: &mut LlmStats,
        outcome: JsonOutcome,
    ) -> Option<Vec<SlotCounter>> {
        let value = match outcome {
            JsonOutcome::Ok(value) => value,
            JsonOutcome::Unreachable(err) => {
                stats.slots_error = format!("cannot reach /slots: {err}");
                return None;
            }
            JsonOutcome::Http(status) => {
                stats.slots_error = format!("/slots returned HTTP {status}");
                return None;
            }
            JsonOutcome::Invalid(err) => {
                stats.slots_error = format!("invalid /slots response: {err}");
                return None;
            }
        };

        match apply_slots_json(stats, &value) {
            Ok(slots) => Some(slots),
            Err(err) => {
                stats.slots_error = err;
                None
            }
        }
    }
}
