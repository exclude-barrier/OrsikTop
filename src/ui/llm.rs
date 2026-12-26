//! Extracted from the former monolithic `ui.rs`. Behavior-preserving split.
use super::history::last_active_rate;
use super::DIM_TEXT;
use std::time::Instant;

use ratatui::{
    layout::Rect,
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::Paragraph,
    Frame,
};

use super::gpu_panel::gpu_attribution_label;
use super::history::draw_llm_rate_history;
use super::widgets::{compact_rate, panel_block};
use super::widgets::{
    compact_tokens, format_sample_age, format_uptime, grouped_f64, grouped_u64, label_span,
    llm_metric_cell, llm_sep, meter_line, unavailable_meter_line, value_span,
};
use super::{
    UiState, BRIGHT_GREEN, CYAN, INNER, LLM_ACCENT, MUTED, ORANGE, ORK_GREEN, RED, WHITE, YELLOW,
};
use crate::domain::{GpuMapping, LlmSlotInfo, LlmStats};

pub(super) fn draw_llm(
    frame: &mut Frame,
    area: Rect,
    llm: &LlmStats,
    state: &UiState,
    gpu_map: &GpuMapping,
) {
    // While the connection is being re-established the panel keeps showing the
    // last good sample (offline grace). Mark the whole panel as not fresh so
    // the held values cannot be mistaken for live telemetry.
    // Mockup A: `LLM INFERENCE · ● DECODING` with `slot 1/4` on the right.
    // The model name lives in the header.
    let title: Line<'static> = if llm.reconnecting {
        Line::from(" LLM INFERENCE · STALE (held sample) ")
    } else if llm.connected {
        let (phase, phase_color) = llm_phase(llm);
        Line::from(vec![
            Span::raw(" LLM INFERENCE "),
            Span::styled("· ", Style::default().fg(MUTED)),
            Span::styled(format!("● {phase} "), Style::default().fg(phase_color)),
        ])
    } else {
        Line::from(" LLM INFERENCE ")
    };
    let slot_text_width = format!(" slot {}/{} ", llm.busy_slots, llm.slot_count).len();
    let slot_title = (llm.connected
        && llm.slots_available
        && llm.slot_count > 0
        && title.width() + slot_text_width + 4 <= area.width as usize)
        .then(|| {
            Line::from(Span::styled(
                format!(" slot {}/{} ", llm.busy_slots, llm.slot_count),
                Style::default().fg(MUTED).remove_modifier(Modifier::BOLD),
            ))
            .right_aligned()
        });
    let mut block = panel_block(title, LLM_ACCENT);
    if let Some(slot_title) = slot_title {
        block = block.title(slot_title);
    }
    let inner = block.inner(area);
    frame.render_widget(block, area);

    if inner.height == 0 {
        return;
    }

    if !llm.connected {
        let metrics_off = llm_metrics_disabled(&llm.error);
        let (status, color) = if metrics_off {
            ("METRICS OFF", YELLOW)
        } else if llm.reconnecting {
            ("RECONNECTING", YELLOW)
        } else {
            ("SERVER OFFLINE", RED)
        };
        // Prefer the concrete, already-sanitized backend text over a generic
        // "connection lost" so the reason names the actual failure; fall back
        // to an actionable hint only when the sample carries no error at all.
        let reason = if metrics_off {
            "restart server with --metrics".to_string()
        } else if llm.reconnecting {
            "connection lost · retrying (held sample)".to_string()
        } else if llm.error.trim().is_empty() {
            "no response from the server — check host and port".to_string()
        } else {
            llm.error.clone()
        };
        frame.render_widget(
            Paragraph::new(vec![
                Line::from(vec![label_span(" STATUS      "), value_span(status, color)]),
                Line::from(vec![
                    label_span(" REASON      "),
                    Span::styled(reason, Style::default().fg(MUTED)),
                ]),
                Line::from(vec![
                    label_span(" LAST SAMPLE "),
                    value_span(&llm_last_sample_text(state, llm), MUTED),
                ]),
                Line::from(vec![label_span(" LINK AGE   "), value_span("—", MUTED)]),
            ]),
            inner,
        );
        return;
    }

    // Reachable server without /metrics: keep the /slots-derived state (slot
    // counts, CTX, per-slot overview) visible while every metric-derived
    // value is shown as unavailable rather than a fabricated zero.
    if !llm.metrics_available {
        draw_llm_metrics_unavailable(frame, inner, llm, state);
        return;
    }

    // The CTX row shows current occupancy only. Without `/slots` the occupancy
    // is unknown (`— / capacity`); the `/metrics` high-water mark is a
    // historical lifetime peak and must never stand in as the current value.
    // It stays available, explicitly labelled, in `orsiktop diag`.
    let context_used = llm.context_used;
    let context_pct = match (context_used, llm.context_size) {
        (Some(used), size) if size > 0 => (used as f64 / size as f64 * 100.0).clamp(0.0, 100.0),
        _ => 0.0,
    };
    // Multi-slot servers show which slot supplies the displayed CTX pair,
    // using the slot's own /slots `id`. Hidden for a single slot
    // (unambiguous) and when the selected slot reports no id (never a fake
    // number). Below the width where the CTX bar stops being pinned the tag
    // is dropped before the context values so the row cannot overflow.
    let context_slot_tag = (llm.slot_count > 1)
        .then_some(llm.context_slot_id)
        .flatten()
        .filter(|_| inner.width >= 54)
        .map(|id| format!("S{id}"));
    // `ctx_row_metrics` picks a bar width (shrinking it, never below the
    // floor) and a suffix form so the whole row — label, bar, percentage and
    // the used/capacity pair — fits `inner.width`. The pair's digits are
    // never cut.
    let (context_bar, context_suffix) = ctx_row_metrics(
        inner.width,
        context_slot_tag.as_deref(),
        context_used,
        llm.context_size,
    );
    // Continuous-batching servers (vLLM, SGLang) have no slots: they share one
    // KV pool, whose occupancy is shown instead and labelled as such.
    let batch_backend = matches!(
        llm.backend,
        crate::domain::ServerBackend::Vllm | crate::domain::ServerBackend::Sglang
    ) && !llm.slots_available;
    let context_label = if llm.context_is_kv_pool { "KV" } else { "CTX" };
    // An unknown occupancy or capacity renders the meter as unavailable (`—`),
    // never as a fabricated `0.0%`; a known zero stays a real `0.0%`.
    let context_line = if context_used.is_some() && llm.context_size > 0 {
        meter_line(
            context_label,
            context_pct,
            context_bar,
            context_color(context_pct),
            format!("{:>5.1}%", context_pct),
            context_suffix,
        )
    } else {
        unavailable_context_meter(context_label, context_bar, llm.context_size, context_suffix)
    };
    let slots = if llm.slots_available && llm.unknown_slots > 0 {
        format!("—/{}", llm.slot_count)
    } else if llm.slots_available {
        format!("{}/{}", llm.busy_slots, llm.slot_count)
    } else if llm.props_slot_count > 0 {
        format!("—/{}", llm.props_slot_count)
    } else if batch_backend {
        // Not a missing value: the server batches requests dynamically and
        // has no fixed slots. RUN/WAIT on the same row carry the load.
        "batched".to_string()
    } else {
        "—".to_string()
    };
    let (mtp, mtp_color) = if llm.spec_is_mtp {
        (
            llm.spec_n_max
                .filter(|value| *value > 0)
                .map(|value| format!("MTP{value}"))
                .unwrap_or_else(|| "MTP".to_string()),
            WHITE,
        )
    } else if llm.spec_enabled {
        ("SPEC".to_string(), WHITE)
    } else {
        ("MTP OFF".to_string(), MUTED)
    };
    let (acc_label, acceptance_text) =
        if llm.backend == crate::domain::ServerBackend::Sglang && llm.spec_enabled {
            (
                "ACC (BATCH) ",
                llm.spec_batch_acceptance_pct
                    .filter(|_| !llm.reconnecting)
                    .map(|value| format!("{value:.1}%")),
            )
        } else {
            (
                "ACC ",
                llm.spec_acceptance_pct.map(|value| format!("{value:.0}%")),
            )
        };
    let acc_color = if acceptance_text.is_some() {
        ORK_GREEN
    } else {
        MUTED
    };
    let acc = acceptance_text.as_deref().unwrap_or("—");
    // A batching server has no "current request" of a slot; the row shows the
    // mean size of finished requests instead, and its label says so.
    let average_tokens = |value: Option<f64>| {
        value.map_or_else(
            || "— tok".to_string(),
            |value| format!("{} tok", grouped_u64(value.round() as u64)),
        )
    };
    let request_pp = if batch_backend {
        average_tokens(llm.request_avg_prompt_tokens)
    } else {
        match (llm.busy_slots > 0, llm.request_prompt_tokens) {
            (true, Some(tokens)) => format!("{} tok", grouped_u64(tokens)),
            _ => "— tok".to_string(),
        }
    };
    let request_tg = if batch_backend {
        average_tokens(llm.request_avg_generated_tokens)
    } else {
        match (llm.busy_slots > 0, llm.request_generated_tokens) {
            (true, Some(tokens)) => format!("{} tok", grouped_u64(tokens)),
            _ => "— tok".to_string(),
        }
    };
    let total_pp = llm.prompt_total.map_or_else(
        || "— tok".to_string(),
        |value| format!("{} tok", grouped_f64(value)),
    );
    let total_tg = llm.generated_total.map_or_else(
        || "— tok".to_string(),
        |value| format!("{} tok", grouped_f64(value)),
    );
    // The absolute lifetime cache counter is shown verbatim; a missing or
    // invalid (non-finite / negative) counter renders `—`.
    let cached_total = valid_cache_counter(llm.prompt_cached_total);
    let cache = cached_total
        .map(grouped_f64)
        .unwrap_or_else(|| "—".to_string());
    let cache_color = if cached_total.is_some() { CYAN } else { MUTED };
    let spec_total_acceptance = llm
        .spec_draft_tokens
        .zip(llm.spec_accepted_tokens)
        .and_then(|(draft, accepted)| {
            (draft > 0.0).then_some((accepted / draft * 100.0).clamp(0.0, 100.0))
        });
    // Held (reconnecting) rates are not current activity: never highlight
    // them as live.
    let fresh = !llm.reconnecting;
    let pp_active = fresh && llm.prompt_tps.is_some_and(|value| value > 0.05);
    let tg_active = fresh && llm.generation_tps.is_some_and(|value| value > 0.05);
    let request_color = if fresh && llm.busy_slots > 0 {
        WHITE
    } else {
        MUTED
    };

    let metric_width = ((inner.width as usize).saturating_sub(12) / 2).clamp(16, 30);
    let mut state_line = Line::from(vec![label_span(" SLOTS      "), value_span(&slots, WHITE)]);
    let mut append = |label: &'static str, value: &str, color| {
        let separator = llm_sep();
        let label = label_span(label);
        let value = value_span(value, color);
        if state_line.width() + separator.width() + label.width() + value.width()
            <= inner.width as usize
        {
            state_line.spans.extend([separator, label, value]);
            true
        } else {
            false
        }
    };
    // RUN/WAIT sit in the QUEUE figure of the KPI row.
    // MTP / ACC only when the server reports speculative decoding; a plain
    // server would only show `MTP OFF · ACC —`.
    let spec_reported = llm.spec_is_mtp || llm.spec_enabled || acceptance_text.is_some();
    if spec_reported {
        append("", &mtp, mtp_color);
    }
    let acceptance_in_state = spec_reported && append(acc_label, acc, acc_color);
    if inner.width >= 82 {
        append("CACHE ", &cache, cache_color);
    }
    if inner.width >= 103 {
        // The selected server's verified local GPU association.
        match gpu_attribution_label(gpu_map) {
            Some(label) => append("GPU ", &label, WHITE),
            None => append("GPU ", "—", MUTED),
        };
    }

    // Mockup A: a KPI row (label over value), a thin separator, the context
    // meter and slot/queue line, another separator, then the prompt/generated
    // table with link details in a right-hand column.
    let kpi_width = (inner.width as usize / 4).max(12);
    let kpi_label = |text: &str| {
        Span::styled(
            format!(" {:<width$}", text, width = kpi_width - 1),
            Style::default().fg(MUTED),
        )
    };
    let kpi_value = |text: &str, color, bold: bool| {
        let mut style = Style::default().fg(color);
        if bold {
            style = style.add_modifier(Modifier::BOLD);
        }
        Span::styled(format!(" {:<width$}", text, width = kpi_width - 1), style)
    };
    let ctx_kpi = if context_used.is_some() && llm.context_size > 0 {
        (format!("{context_pct:.1}%"), context_color(context_pct))
    } else {
        ("—".to_string(), MUTED)
    };
    let prefill_mean = llm
        .request_prefill_mean_tps
        .or(llm.last_prefill_mean_tps)
        .filter(|_| llm.prompt_tps.is_none() && fresh);
    let decode_label = if let Some(source) = llm.generation_rate_source.filter(|_| fresh) {
        format!("DECODE {}", source.short_label())
    } else {
        "DECODE".to_string()
    };
    let prefill_label = if prefill_mean.is_some() {
        if llm.request_prefill_mean_tps.is_some() {
            "PP REQ AVG".to_string()
        } else {
            "PP LAST AVG".to_string()
        }
    } else if let Some(source) = llm.prompt_rate_source.filter(|_| fresh) {
        format!("PREFILL {}", source.short_label())
    } else {
        "PREFILL".to_string()
    };
    let kpi_labels = Line::from(vec![
        kpi_label(if decode_label.len() < kpi_width {
            &decode_label
        } else {
            "DECODE"
        }),
        kpi_label(if prefill_label.len() < kpi_width {
            &prefill_label
        } else {
            "PREFILL"
        }),
        kpi_label(if llm.context_is_kv_pool {
            "KV CACHE"
        } else {
            "CONTEXT"
        }),
        kpi_label("QUEUE"),
    ]);
    // Number in the accent while it moves, unit muted (mockup A).
    // A phase that is idle right now shows its last rate of the window,
    // dimmed and marked `last`, rather than a bare 0.0 (PREFILL while the
    // request decodes, DECODE while the next prompt is read).
    let kpi_rate = |value: Option<f64>, active: bool, held: Option<f64>| {
        let held = held.filter(|_| fresh && !active && value.is_some_and(|v| v <= 0.05));
        let shown = held.or(value);
        let rate_text = |value: f64| {
            if value.is_finite() && value < 1_000.0 {
                format!("{:.1}", value.max(0.0))
            } else {
                compact_rate(value)
            }
        };
        let (number, color) = match (shown, held.is_some()) {
            (Some(value), true) => (rate_text(value), DIM_TEXT),
            (Some(value), false) => (rate_text(value), if active { LLM_ACCENT } else { WHITE }),
            (None, _) => ("—".to_string(), MUTED),
        };
        let mut style = Style::default().fg(color);
        if active {
            style = style.add_modifier(Modifier::BOLD);
        }
        // `last` only where it fits the cell; the dim color still marks it.
        let unit = if held.is_some() && 1 + number.chars().count() + 11 <= kpi_width {
            " tok/s last"
        } else {
            " tok/s"
        };
        let used = 1 + number.chars().count() + unit.len();
        vec![
            Span::raw(" "),
            Span::styled(number, style),
            Span::styled(
                format!(
                    "{:<width$}",
                    unit,
                    width = kpi_width.saturating_sub(used) + unit.len()
                ),
                Style::default().fg(if held.is_some() { DIM_TEXT } else { MUTED }),
            ),
        ]
    };
    let count = |value: Option<f64>| value.map_or_else(|| "—".to_string(), |v| format!("{v:.0}"));
    let mut kpi_values = kpi_rate(
        llm.generation_tps,
        tg_active,
        last_active_rate(&state.llm_history.decode),
    );
    kpi_values.extend(kpi_rate(
        llm.prompt_tps.or(prefill_mean),
        pp_active,
        last_active_rate(&state.llm_history.prefill),
    ));
    kpi_values.push(kpi_value(&ctx_kpi.0, ctx_kpi.1, true));
    // `2 run · 1 wait`, or `2 · 1` when the column is too narrow for words.
    let (run, wait) = (count(llm.active_requests), count(llm.deferred_requests));
    let room = (inner.width as usize).saturating_sub(kpi_values.iter().map(Span::width).sum());
    let words = 1 + run.chars().count() + " run · ".len() + wait.chars().count() + " wait".len();
    let (run_unit, wait_unit) = if words <= room {
        (" run · ", " wait")
    } else {
        (" · ", "")
    };
    let number = Style::default().fg(WHITE).add_modifier(Modifier::BOLD);
    kpi_values.extend([
        Span::raw(" "),
        Span::styled(run, number),
        Span::styled(run_unit, Style::default().fg(MUTED)),
        Span::styled(wait, number),
        Span::styled(wait_unit, Style::default().fg(MUTED)),
    ]);
    let kpi_values = Line::from(kpi_values);
    let separator = Line::from(Span::styled(
        format!(" {}", "─".repeat((inner.width as usize).saturating_sub(2))),
        Style::default().fg(INNER),
    ));

    let mut lines = vec![kpi_labels, kpi_values, separator.clone(), context_line];

    // Mockup A: with room for a side column, MTP / SPEC / SAMPLE / LINK sit
    // beside the prompt/generated table and the SLOTS row goes away (the slot
    // count is in the title, RUN/WAIT in QUEUE). Narrow panels keep the
    // one-line state and link rows.
    let side_column = inner.width as usize >= 12 + 2 * 16 + SIDE_COLUMN_WIDTH;
    if !side_column
        && llm.spec_batch_acceptance_pct.is_some()
        && !acceptance_in_state
        && !llm.reconnecting
    {
        lines.push(Line::from(vec![
            label_span(" ACC (BATCH) "),
            value_span(acc, acc_color),
        ]));
    }

    // Compact per-slot context overview, directly below the CTX row it
    // supplements. Multi-slot servers only; on narrow widths the whole row is
    // dropped before any core metric is.
    if llm.slots_available && llm.slot_count > 1 {
        if let Some(overview) =
            llm_slot_overview_line(&llm.slot_overview, llm.context_slot_id, inner.width)
        {
            lines.push(overview);
        }
    }
    if !side_column {
        lines.push(state_line);
    }

    let metric_width = if side_column {
        ((inner.width as usize - 12 - SIDE_COLUMN_WIDTH) / 2).clamp(16, 30)
    } else {
        metric_width
    };
    let table_width = 12 + 2 * metric_width;
    let (link_status, link_color) = llm_link_status(state, llm);
    let link_age = llm_link_age_text(state);
    let sample = llm_last_sample_text(state, llm);
    if side_column {
        lines.push(separator);
    } else {
        lines.push(Line::from(vec![
            label_span(" LINK       "),
            value_span(link_status, link_color),
            llm_sep(),
            label_span("LINK AGE "),
            value_span(&link_age, MUTED),
            llm_sep(),
            label_span("SAMPLE "),
            value_span(&sample, MUTED),
        ]));
    }
    let mtp_side = if llm.spec_is_mtp {
        llm.spec_n_max
            .filter(|value| *value > 0)
            .map_or_else(|| "on".to_string(), |value| format!("on · {value}"))
    } else {
        "off".to_string()
    };
    let spec_side = if llm.spec_enabled || acceptance_text.is_some() {
        format!("on · {}{acc}", acc_label.to_lowercase())
    } else {
        "off".to_string()
    };
    let mut side: Vec<Vec<Span<'static>>> = vec![vec![]];
    if llm.spec_is_mtp {
        side.push(vec![label_span("MTP      "), value_span(&mtp_side, WHITE)]);
    }
    if llm.spec_enabled || acceptance_text.is_some() {
        side.push(vec![
            label_span("SPEC     "),
            value_span(&spec_side, if llm.spec_enabled { acc_color } else { MUTED }),
        ]);
    }
    side.extend([
        vec![label_span("SAMPLE   "), value_span(&sample, MUTED)],
        vec![
            label_span("LINK     "),
            value_span(&link_status.to_lowercase(), link_color),
            Span::styled(" · ", Style::default().fg(MUTED)),
            value_span(&link_age, link_color),
        ],
    ]);
    let cache_tokens = cached_total
        .map(|value| format!("{} tok", grouped_f64(value)))
        .unwrap_or_else(|| "—".to_string());
    let mut table = vec![
        vec![
            label_span("            "),
            llm_metric_cell("PROMPT", metric_width, MUTED, true),
            llm_metric_cell("GENERATED", metric_width, MUTED, true),
        ],
        vec![
            label_span(if batch_backend {
                " req (avg)  "
            } else {
                " request    "
            }),
            llm_metric_cell(&request_pp, metric_width, request_color, false),
            llm_metric_cell(&request_tg, metric_width, request_color, false),
        ],
        vec![
            label_span(" avg life   "),
            llm_metric_cell(
                &llm.prompt_avg_tps.map_or_else(
                    || "— tok/s".to_string(),
                    |value| format!("{value:.1} tok/s"),
                ),
                metric_width,
                WHITE,
                false,
            ),
            llm_metric_cell(
                &llm.generation_avg_tps.map_or_else(
                    || "— tok/s".to_string(),
                    |value| format!("{value:.1} tok/s"),
                ),
                metric_width,
                WHITE,
                false,
            ),
        ],
        vec![
            label_span(" total      "),
            llm_metric_cell(&total_pp, metric_width, WHITE, false),
            llm_metric_cell(&total_tg, metric_width, WHITE, false),
        ],
        // No cache ratio is shown: see `valid_cache_counter`.
        vec![
            label_span(" cache      "),
            llm_metric_cell(&cache_tokens, metric_width, cache_color, false),
            llm_metric_cell("—", metric_width, MUTED, false),
        ],
    ];
    if side_column {
        for (row, extra) in table.iter_mut().zip(side) {
            let pad = table_width.saturating_sub(row.iter().map(Span::width).sum());
            row.push(Span::raw(" ".repeat(pad + 2)));
            row.extend(extra);
        }
    }
    lines.extend(table.into_iter().map(Line::from));

    // Spare vertical space carries cumulative detail; with the side column
    // an inactive SPEC row would only repeat `SPEC off`.
    if !side_column || llm.spec_enabled {
        lines.push(llm_spec_row(llm, metric_width, spec_total_acceptance));
    }
    if llm.prompt_seconds_total.is_some() || llm.generation_seconds_total.is_some() {
        lines.push(Line::from(vec![
            label_span(" time       "),
            llm_metric_cell(
                &llm.prompt_seconds_total
                    .map_or_else(|| "— s".to_string(), |value| format!("{value:.1} s")),
                metric_width,
                MUTED,
                false,
            ),
            llm_metric_cell(
                &llm.generation_seconds_total
                    .map_or_else(|| "— s".to_string(), |value| format!("{value:.1} s")),
                metric_width,
                MUTED,
                false,
            ),
        ]));
    }

    lines.truncate(inner.height as usize);
    let text_height = lines.len().min(inner.height as usize) as u16;
    if text_height > 0 {
        frame.render_widget(
            Paragraph::new(lines),
            Rect::new(inner.x, inner.y, inner.width, text_height),
        );
    }

    let graph_height = inner.height.saturating_sub(text_height);
    if graph_height >= 3 && inner.width >= 40 {
        draw_llm_rate_history(
            frame,
            Rect::new(
                inner.x,
                inner.y.saturating_add(text_height),
                inner.width,
                graph_height,
            ),
            state,
        );
    }
}

/// Width of the link column beside the prompt/generated table.
const SIDE_COLUMN_WIDTH: usize = 34;

/// Fixed prefix widths of a CTX meter row, shared by `meter_line` and
/// `unavailable_meter_line`: the `" CTX  "` label and the `" {value:<8}"`
/// percentage (or unavailable placeholder) field.
const CTX_LABEL_CELLS: usize = 6;
const CTX_VALUE_CELLS: usize = 9;
/// Smallest bar still drawn. The bar shrinks to keep the metric values
/// visible, but never below this, and never so far that a number is cut.
const CTX_BAR_FLOOR: usize = 4;

/// Show a dotted track when only the capacity is known. A measured zero
/// keeps the solid empty track and its percentage.
fn unavailable_context_meter(
    label: &'static str,
    width: usize,
    capacity: u64,
    suffix: Vec<Span<'static>>,
) -> Line<'static> {
    if capacity == 0 {
        return unavailable_meter_line(label, width, suffix);
    }
    let mut spans = vec![
        Span::styled(format!(" {label:<5}"), Style::default().fg(MUTED)),
        Span::styled("·".repeat(width), Style::default().fg(DIM_TEXT)),
        Span::styled(format!(" {:<8}", "—"), Style::default().fg(MUTED)),
    ];
    spans.extend(suffix);
    Line::from(spans)
}

/// Choose the CTX bar width and the trailing suffix so the whole row fits
/// `inner_width` cells. The pair of numbers is never truncated: the bar
/// shrinks down to [`CTX_BAR_FLOOR`] first, then the slot tag is dropped,
/// then the `" tok"` unit, and only a panel too narrow for any number falls
/// back to the bare meter. The nominal (widest) bar mirrors the historical
/// fixed sizing (`inner_width - 46`, at least 8) and is kept whenever the
/// suffix fits, so a row that already fit stays unchanged.
fn ctx_row_metrics(
    inner_width: u16,
    tag: Option<&str>,
    used: Option<u64>,
    size: u64,
) -> (usize, Vec<Span<'static>>) {
    let avail = inner_width as usize;
    let pair_full = match (used, size) {
        (Some(used), size) if size > 0 => {
            format!(" {} / {} tok", grouped_u64(used), grouped_u64(size))
        }
        (None, size) if size > 0 => format!(" — / {} tok", grouped_u64(size)),
        _ => " waiting for context".to_string(),
    };
    // First degradation step: drop only the `" tok"` unit, the `used / capacity`
    // pair with its ` / ` separator stays whole (never a cut digit).
    let pair_no_unit = match (used, size) {
        (Some(used), size) if size > 0 => {
            format!(" {} / {}", grouped_u64(used), grouped_u64(size))
        }
        (None, size) if size > 0 => format!(" — / {}", grouped_u64(size)),
        _ => " waiting for context".to_string(),
    };
    let pair_compact = match (used, size) {
        (Some(used), size) if size > 0 => format!(" {}/{}", grouped_u64(used), grouped_u64(size)),
        (None, size) if size > 0 => format!(" —/{}", grouped_u64(size)),
        _ => " waiting for context".to_string(),
    };
    let nominal = avail.saturating_sub(46).max(8);

    // Richest suffix first: with the slot tag, then without it, then with only
    // the `" tok"` unit dropped (`used / capacity`), then the compact form and
    // finally the bare meter. The bar shrinks (down to the floor) before a
    // richer suffix is abandoned, and the numeric pair is only given up when
    // even the compact form cannot reach the bar floor.
    let candidates = [
        (tag, pair_full.as_str()),
        (None, pair_full.as_str()),
        (None, pair_no_unit.as_str()),
        (None, pair_compact.as_str()),
        (None, ""),
    ];
    for (candidate_tag, text) in candidates {
        let mut width = text.chars().count();
        let mut spans = Vec::new();
        if let Some(tag) = candidate_tag {
            spans.push(Span::styled(format!(" {tag}"), Style::default().fg(CYAN)));
            width += 1 + tag.chars().count();
        }
        if !text.is_empty() {
            spans.push(Span::styled(text.to_string(), Style::default().fg(MUTED)));
        }
        let max_bar = avail.saturating_sub(CTX_LABEL_CELLS + CTX_VALUE_CELLS + width);
        if max_bar >= CTX_BAR_FLOOR {
            return (nominal.min(max_bar), spans);
        }
    }
    // Narrower than the floor for every suffix (below the supported panel
    // widths): keep the row inside `avail` with the bare meter, no suffix.
    (
        nominal.min(avail.saturating_sub(CTX_LABEL_CELLS + CTX_VALUE_CELLS)),
        Vec::new(),
    )
}

/// Panel rendered when the server is reachable (`connected`) but `/metrics`
/// is unavailable or disabled. The `/slots`-derived state — slot counts, the
/// selected CTX pair and the per-slot overview — stays visible; every
/// metric-derived value is omitted rather than shown as a fabricated zero,
/// and the reason is stated explicitly.
pub(super) fn draw_llm_metrics_unavailable(
    frame: &mut Frame,
    inner: Rect,
    llm: &LlmStats,
    state: &UiState,
) {
    // Current occupancy only: the high-water mark is historical and is not the
    // current context value (see `draw_llm`).
    let context_used = llm.context_used;
    let context_pct = match (context_used, llm.context_size) {
        (Some(used), size) if size > 0 => (used as f64 / size as f64 * 100.0).clamp(0.0, 100.0),
        _ => 0.0,
    };
    let context_slot_tag = (llm.slot_count > 1)
        .then_some(llm.context_slot_id)
        .flatten()
        .filter(|_| inner.width >= 54)
        .map(|id| format!("S{id}"));
    let (context_bar, context_suffix) = ctx_row_metrics(
        inner.width,
        context_slot_tag.as_deref(),
        context_used,
        llm.context_size,
    );
    // An unknown occupancy or capacity renders the meter as unavailable (`—`),
    // never as a fabricated `0.0%`; a known zero stays a real `0.0%`.
    let context_line = if context_used.is_some() && llm.context_size > 0 {
        meter_line(
            "CTX",
            context_pct,
            context_bar,
            context_color(context_pct),
            format!("{:>5.1}%", context_pct),
            context_suffix,
        )
    } else {
        unavailable_context_meter("CTX", context_bar, llm.context_size, context_suffix)
    };
    let slots = if llm.slots_available && llm.unknown_slots > 0 {
        format!("—/{}", llm.slot_count)
    } else if llm.slots_available {
        format!("{}/{}", llm.busy_slots, llm.slot_count)
    } else if llm.props_slot_count > 0 {
        format!("—/{}", llm.props_slot_count)
    } else {
        "—".to_string()
    };
    let (link, link_color) = llm_link_status(state, llm);

    let mut lines = vec![
        Line::from(vec![
            label_span(" MODEL      "),
            Span::styled(
                llm.model.clone(),
                Style::default().fg(WHITE).add_modifier(Modifier::BOLD),
            ),
        ]),
        Line::from(vec![
            label_span(" LINK       "),
            value_span(link, link_color),
            llm_sep(),
            label_span("LINK AGE "),
            value_span(&llm_link_age_text(state), MUTED),
            llm_sep(),
            label_span("SAMPLE "),
            value_span(&llm_last_sample_text(state, llm), MUTED),
        ]),
        Line::from(vec![
            label_span(" METRICS    "),
            value_span("UNAVAILABLE", YELLOW),
            llm_sep(),
            label_span("SLOTS "),
            value_span(&slots, CYAN),
        ]),
        Line::from(vec![
            label_span(" LLAMA      "),
            Span::styled(
                metrics_unavailable_reason(&llm.error),
                Style::default().fg(MUTED),
            ),
        ]),
        context_line,
    ];

    if llm.slots_available && !llm.reconnecting {
        // Live rates may still be measured from /slots even when the lifetime
        // counters in /metrics are unavailable.
        for (label, rate) in [
            (" PREFILL    ", llm.prompt_tps),
            (" DECODE     ", llm.generation_tps),
        ] {
            if let Some(rate) = rate.filter(|rate| rate.is_finite() && *rate >= 0.0) {
                lines.push(Line::from(vec![
                    label_span(label),
                    value_span(&format!("{} tok/s", compact_rate(rate)), WHITE),
                ]));
            }
        }
    }
    if llm.slots_available && llm.slot_count > 1 {
        if let Some(overview) =
            llm_slot_overview_line(&llm.slot_overview, llm.context_slot_id, inner.width)
        {
            lines.push(overview);
        }
    }

    lines.truncate(inner.height as usize);
    if !lines.is_empty() {
        frame.render_widget(Paragraph::new(lines), inner);
    }
}

pub(super) fn llm_link_status(state: &UiState, llm: &LlmStats) -> (&'static str, Color) {
    if llm.reconnecting {
        ("RECONNECTING", YELLOW)
    } else if !llm.connected {
        ("OFFLINE", RED)
    } else if state
        .llm_history
        .connected_flash_until
        .is_some_and(|until| Instant::now() <= until)
    {
        ("CONNECTED", BRIGHT_GREEN)
    } else {
        ("ONLINE", ORK_GREEN)
    }
}

pub(super) fn llm_last_sample_text(state: &UiState, llm: &LlmStats) -> String {
    if llm.connected && !llm.reconnecting {
        if let Some(avg_ms) = state.llm_history.sample_interval_ema_ms {
            return format!("~{avg_ms:.0} ms avg");
        }
    }

    state
        .llm_history
        .last_fresh_at
        .map(|at| {
            format!(
                "{} ago",
                format_sample_age(Instant::now().saturating_duration_since(at))
            )
        })
        .unwrap_or_else(|| "—".to_string())
}

pub(super) fn llm_link_age_text(state: &UiState) -> String {
    state
        .llm_history
        .connected_since
        .map(|at| format_uptime(Instant::now().saturating_duration_since(at)))
        .unwrap_or_else(|| "—".to_string())
}

pub(super) fn llm_spec_row(
    llm: &LlmStats,
    metric_width: usize,
    spec_total_acceptance: Option<f64>,
) -> Line<'static> {
    if !llm.spec_enabled {
        return Line::from(vec![label_span(" SPEC       "), value_span("OFF", MUTED)]);
    }
    if llm.spec_drafts_total.is_none()
        && llm.spec_draft_tokens.is_none()
        && llm.spec_accepted_tokens.is_none()
    {
        // The server reports speculative decoding as enabled but exposes no
        // draft/accept counters (older builds, or an idle server). Say so
        // neutrally instead of asserting a server version or a broken read.
        return Line::from(vec![
            label_span(" SPEC TOK   "),
            llm_metric_cell("no counters", metric_width, MUTED, false),
            llm_metric_cell("—", metric_width, MUTED, false),
        ]);
    }
    let draft = llm.spec_draft_tokens.map_or_else(
        || "— draft".to_string(),
        |value| format!("{} draft", grouped_f64(value)),
    );
    let accepted = match (spec_total_acceptance, llm.spec_accepted_tokens) {
        (Some(rate), Some(accepted)) => {
            format!("{} accepted · {rate:.1}%", grouped_f64(accepted))
        }
        (None, Some(accepted)) => format!("{} accepted", grouped_f64(accepted)),
        (_, None) => "— accepted".to_string(),
    };
    Line::from(vec![
        label_span(" SPEC TOK   "),
        llm_metric_cell(&draft, metric_width, CYAN, false),
        llm_metric_cell(&accepted, metric_width, ORK_GREEN, false),
    ])
}

pub(super) fn llm_phase(llm: &LlmStats) -> (&'static str, Color) {
    // A server-reported phase (Strata) is authoritative for the request phase:
    // PREFILL while reading the prompt, and GENERATING even when the windowed
    // rate momentarily reads zero. An absent/unknown phase falls through to the
    // existing activity heuristics, so llama.cpp is unchanged. The phase is
    // derived exactly like the per-server overview (`activity_phase`), so the
    // selector and this panel can never disagree: RECONNECTING while a held
    // sample is shown, UNKNOWN for a connected server without activity
    // evidence, and OFFLINE when the server is not answering at all.
    use crate::domain::ActivityPhase;
    let Some(phase) = crate::llama::activity_phase(llm) else {
        return ("OFFLINE", RED);
    };
    let color = match phase {
        ActivityPhase::Idle | ActivityPhase::Unknown => MUTED,
        ActivityPhase::Prefill => WHITE,
        ActivityPhase::Generating => ORK_GREEN,
        ActivityPhase::Processing | ActivityPhase::Queued | ActivityPhase::Reconnecting => YELLOW,
    };
    (phase.label(), color)
}

/// One entry per slot for the per-slot context overview. The slot's own
/// `/slots` id leads (`S7`), followed by its current occupancy. When every
/// visible slot reports the same known capacity the entry stays compact
/// (`S0 58.7k`); when capacities differ the entry shows
/// `used/capacity` per slot (`S0 58.7/115.2k`) — a differing or unknown
/// capacity is never hidden. A missing occupancy prints `—`, never a fake
/// zero. The slot that supplies the main CTX row is marked with a trailing
/// `*` (never by color alone); busy entries are highlighted, idle ones dimmed.
pub(super) fn slot_overview_entries(
    slots: &[LlmSlotInfo],
    selected: Option<u64>,
) -> Vec<(String, Color)> {
    let unified_capacity = slots
        .iter()
        .map(|slot| slot.context_size)
        .collect::<Option<Vec<_>>>()
        .is_some_and(|capacities| capacities.iter().all(|cap| *cap == capacities[0]));

    slots
        .iter()
        .map(|slot| {
            let mut text = format!("S{}", slot.id);
            match slot.context_used {
                Some(used) => {
                    let used = compact_tokens(used);
                    text.push(' ');
                    if unified_capacity && slot.context_size.is_some() {
                        text.push_str(&used);
                    } else {
                        // Mixed/unknown capacities: `used` loses its own `k`
                        // so the pair reads `58.7/115.2k` (one trailing unit).
                        let used_number = used.trim_end_matches('k');
                        let capacity = slot
                            .context_size
                            .map(compact_tokens)
                            .unwrap_or_else(|| "—".to_string());
                        text.push_str(&format!("{used_number}/{capacity}"));
                    }
                }
                None => text.push_str(" —"),
            }
            if slot.busy.is_none() {
                text.push('?');
            }
            if selected == Some(slot.id) {
                text.push('*');
            }
            (
                text,
                if slot.busy == Some(true) {
                    WHITE
                } else {
                    MUTED
                },
            )
        })
        .collect()
}

/// The width-aware `SLOTS` overview line for multi-slot servers: a padded
/// label, one `S<n> value` entry per slot with 3-space gaps, and a `  +n`
/// suffix when not every entry fits. Entries are dropped from the end
/// (highest slot IDs first) deterministically. Returns `None` when even a
/// single entry cannot fit — the row is omitted entirely rather than
/// overflowing the panel.
pub(super) fn llm_slot_overview_line(
    slots: &[LlmSlotInfo],
    selected: Option<u64>,
    width: u16,
) -> Option<Line<'static>> {
    let entries = slot_overview_entries(slots, selected);
    if entries.is_empty() {
        return None;
    }

    const LABEL_LEN: usize = 12; // " SLOTS      "
    const ENTRY_GAP: usize = 3;
    // `  +n` is two spaces + `+` + the digit count.
    let suffix_len = |hidden: usize| {
        if hidden > 0 {
            3 + hidden.to_string().len()
        } else {
            0
        }
    };
    // Mirrors the rendering below exactly: label, one 3-space gap between
    // entries (none after the padded label), and the remainder suffix.
    let fits = |kept: usize| {
        let hidden = entries.len() - kept;
        // Measure display cells, not UTF-8 bytes: `—` is three bytes but one
        // cell, so a byte count would hide slots that actually fit.
        let text: usize = entries[..kept]
            .iter()
            .map(|(text, _)| text.chars().count())
            .sum();
        LABEL_LEN + text + ENTRY_GAP * (kept - 1) + suffix_len(hidden) <= width as usize
    };

    let mut kept = entries.len();
    while kept > 0 && !fits(kept) {
        kept -= 1;
    }
    if kept == 0 {
        return None;
    }
    let hidden = entries.len() - kept;

    let mut spans = vec![label_span(" SLOTS      ")];
    for (index, (text, color)) in entries[..kept].iter().enumerate() {
        if index > 0 {
            spans.push(Span::raw("   "));
        }
        spans.push(value_span(text, *color));
    }
    if hidden > 0 {
        spans.push(value_span(&format!("  +{hidden}"), MUTED));
    }
    Some(Line::from(spans))
}

/// The lifetime `prompt_tokens_cached_total` counter, or `None` when it is
/// absent or not a valid count (non-finite / negative).
///
/// Deliberately no ratio is derived from it. A `cached / prompt_total` share
/// would require the cached tokens to be a subset of `prompt_tokens_total`,
/// which no supported backend documents: the recorded llama.cpp fixtures
/// report `cached > total` (cache hits are counted separately from evaluated
/// prompt tokens), so the former clamped `% of PP` turned into an invented
/// `100%`. A `cached / (cached + total)` hit rate would assume the opposite,
/// equally unverified, contract. The ratio cell therefore stays `—` for every
/// input (`cached > total`, `cached == 0`, `total == 0`, missing or invalid
/// counters) while the absolute counter remains visible.
pub(super) fn valid_cache_counter(cached: Option<f64>) -> Option<f64> {
    cached.filter(|value| value.is_finite() && *value >= 0.0)
}

pub(super) fn context_color(percent: f64) -> Color {
    match percent {
        v if v >= 97.0 => RED,
        v if v >= 90.0 => ORANGE,
        v if v >= 80.0 => YELLOW,
        _ => LLM_ACCENT,
    }
}

pub(super) fn llm_metrics_disabled(error: &str) -> bool {
    let lower = error.to_ascii_lowercase();
    lower.contains("501") || lower.contains("--metrics") || lower.contains("metrics endpoint")
}

/// The reason line for the reachable-server-without-`/metrics` panel. Unlike
/// `friendly_llm_error`, it never claims the server is offline: this panel is
/// only drawn while another endpoint (`/slots`) is answering.
pub(super) fn metrics_unavailable_reason(error: &str) -> String {
    let lower = error.to_ascii_lowercase();
    if llm_metrics_disabled(error) {
        "LLAMA METRICS OFF · restart server with --metrics".to_string()
    } else if lower.contains("cannot reach") {
        "LLAMA METRICS UNREACHABLE · /slots still live".to_string()
    } else {
        format!("LLAMA METRICS · {error}")
    }
}

pub(super) fn friendly_llm_error(error: &str) -> String {
    let lower = error.to_ascii_lowercase();
    if llm_metrics_disabled(error) {
        "LLAMA METRICS OFF · restart server with --metrics".to_string()
    } else if lower.contains("cannot reach") || lower.contains("connection") {
        "LLAMA SERVER OFFLINE".to_string()
    } else {
        format!("LLAMA · {error}")
    }
}
