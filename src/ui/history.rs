//! Extracted from the former monolithic `ui.rs`. Behavior-preserving split.
use std::{
    collections::VecDeque,
    time::{Duration, Instant},
};

use ratatui::{
    layout::{Constraint, Direction, Layout, Rect},
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{Block, Borders, Paragraph},
    Frame,
};

use super::widgets::panel_block;
use super::widgets::{clamp_percent, compact_rate, fit_cell};
use super::{
    LlmHistory, TimedSample, UiState, BG_BLACK, GPU_ACCENT, HISTORY_MAX_SAMPLES, HISTORY_WINDOW,
    INNER, LLM_ACCENT, MUTED, PROC_ACCENT, SYS_ACCENT,
};
use crate::domain::LlmStats;

pub(super) fn smooth_llm_sample_interval(previous_ms: Option<f64>, current_ms: f64) -> Option<f64> {
    const ALPHA: f64 = 0.2;
    if !current_ms.is_finite() || current_ms <= 0.0 {
        return previous_ms;
    }
    let current_ms = current_ms.clamp(1.0, 60_000.0);
    Some(
        match previous_ms.filter(|value| value.is_finite() && *value > 0.0) {
            Some(previous) => previous * (1.0 - ALPHA) + current_ms * ALPHA,
            None => current_ms,
        },
    )
}

/// Only a finite point from the current observation and the visible window
/// may label a graph as a current reading. Older points remain in the graph.
fn latest_history_value(
    history: &VecDeque<TimedSample>,
    observed_at: Option<Instant>,
) -> Option<f64> {
    let latest = history.back()?;
    (latest.value.is_finite()
        && latest.at.elapsed() <= HISTORY_WINDOW
        && observed_at.is_none_or(|at| latest.at >= at))
    .then_some(latest.value)
}

pub(super) fn draw_llm_rate_history(frame: &mut Frame, area: Rect, state: &UiState) {
    let cols = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Percentage(50), Constraint::Percentage(50)])
        .split(area);
    draw_llm_rate_history_column(
        frame,
        cols[0],
        "PREFILL",
        &state.llm_history.prefill,
        state.llm_history.last_observed_at,
        LLM_ACCENT,
        true,
    );
    draw_llm_rate_history_column(
        frame,
        cols[1],
        "DECODE",
        &state.llm_history.decode,
        state.llm_history.last_observed_at,
        LLM_ACCENT,
        false,
    );
}

pub(super) fn draw_llm_rate_history_column(
    frame: &mut Frame,
    area: Rect,
    title: &str,
    history: &VecDeque<TimedSample>,
    observed_at: Option<Instant>,
    color: Color,
    right_border: bool,
) {
    let block = Block::default()
        .borders(if right_border {
            Borders::RIGHT
        } else {
            Borders::NONE
        })
        .border_style(Style::default().fg(INNER));
    let inner = block.inner(area);
    frame.render_widget(block, area);
    if inner.width < 8 || inner.height < 2 {
        return;
    }

    let latest = latest_history_value(history, observed_at);
    let window_max = history_max(history);
    let scale = window_max.max(1.0);
    let header = latest.map_or_else(
        || format!(" {title} —"),
        |value| {
            format!(
                " {title} {} tok/s · max {}",
                compact_rate(value),
                compact_rate(window_max)
            )
        },
    );
    frame.render_widget(
        Paragraph::new(fit_cell(&header, inner.width as usize))
            .style(Style::default().fg(color).add_modifier(Modifier::BOLD)),
        Rect::new(inner.x, inner.y, inner.width, 1),
    );

    if !llm_rate_history_has_activity(history) {
        return;
    }

    let graph = Rect::new(
        inner.x,
        inner.y.saturating_add(1),
        inner.width,
        inner.height.saturating_sub(1),
    );
    frame.render_widget(
        Paragraph::new(trend_lines_scaled(
            history,
            graph.width as usize,
            graph.height as usize,
            color,
            scale,
        )),
        graph,
    );
}

/// The most recent rate above zero within the history window: what the KPI
/// row shows, dimmed, while the other phase runs (PREFILL during decode and
/// vice versa) instead of a bare `0.0`.
pub(super) fn last_active_rate(history: &VecDeque<TimedSample>) -> Option<f64> {
    history
        .iter()
        .rev()
        .take_while(|sample| sample.at.elapsed() <= HISTORY_WINDOW)
        .find(|sample| sample.value.is_finite() && sample.value > 0.05)
        .map(|sample| sample.value)
}

pub(super) fn llm_rate_history_has_activity(history: &VecDeque<TimedSample>) -> bool {
    history.iter().any(|sample| {
        sample.at.elapsed() <= HISTORY_WINDOW && sample.value.is_finite() && sample.value > 0.05
    })
}

/// `include_llm_rates`: add the DECODE/PREFILL lanes. Since mockup A there is
/// no separate THROUGHPUT panel, so every caller currently passes `true`.
pub(super) fn draw_history(
    frame: &mut Frame,
    area: Rect,
    state: &UiState,
    include_llm_rates: bool,
) {
    let block = panel_block(" HISTORY · 60 s ", PROC_ACCENT);
    let inner = block.inner(area);
    frame.render_widget(block, area);

    if inner.width < 32 || inner.height < 4 {
        return;
    }

    // Mockup A: one full-width lane per metric, stacked. Each lane has its
    // label and current value on the left and a filled area graph on the
    // right. When the pane is short, lanes are dropped by priority (GPU and
    // decode first) but always drawn in the same order.
    let lanes = [
        HistoryLane::percent(
            "GPU",
            &state.gpu_history,
            state.last_host_sample_at,
            GPU_ACCENT,
            0,
        ),
        HistoryLane::percent(
            "VRAM",
            &state.vram_history,
            state.last_host_sample_at,
            GPU_ACCENT,
            2,
        )
        .zoomed(),
        HistoryLane::rate(
            "DECODE",
            &state.llm_history.decode,
            state.llm_history.last_observed_at,
            LLM_ACCENT,
            1,
        ),
        HistoryLane::rate(
            "PREFILL",
            &state.llm_history.prefill,
            state.llm_history.last_observed_at,
            LLM_ACCENT,
            4,
        ),
        HistoryLane::percent(
            "CPU",
            &state.cpu_history,
            state.last_host_sample_at,
            SYS_ACCENT,
            3,
        ),
        HistoryLane::percent(
            "RAM",
            &state.ram_history,
            state.last_host_sample_at,
            SYS_ACCENT,
            5,
        )
        .zoomed(),
    ];
    let lanes: Vec<HistoryLane> = lanes
        .into_iter()
        .filter(|lane| include_llm_rates || !lane.rate)
        .collect();
    let count = (inner.height as usize / 2).clamp(1, lanes.len());
    // Priorities are re-ranked among the lanes that are shown.
    let mut order: Vec<usize> = lanes.iter().map(|lane| lane.priority).collect();
    order.sort_unstable();
    let cutoff = order[count - 1];
    let visible: Vec<&HistoryLane> = lanes
        .iter()
        .filter(|lane| lane.priority <= cutoff)
        .collect();
    // Spread the rows over all lanes so the pane is filled to the bottom
    // (mockup A); the first lanes take the remainder.
    let lane_height = inner.height as usize / visible.len();
    let remainder = inner.height as usize % visible.len();

    let mut y = inner.y;
    for (index, lane) in visible.iter().enumerate() {
        let height = (lane_height + usize::from(index < remainder)) as u16;
        let rect = Rect::new(inner.x, y, inner.width, height);
        draw_history_lane(frame, rect, lane);
        y += height;
    }
}

struct HistoryLane<'a> {
    title: &'static str,
    history: &'a VecDeque<TimedSample>,
    observed_at: Option<Instant>,
    color: Color,
    rate: bool,
    /// Percent lane on its own range instead of 0–100 % (slow, flat
    /// series such as RAM or VRAM would otherwise be one flat band).
    zoom: bool,
    priority: usize,
}

impl<'a> HistoryLane<'a> {
    fn percent(
        title: &'static str,
        history: &'a VecDeque<TimedSample>,
        observed_at: Option<Instant>,
        color: Color,
        priority: usize,
    ) -> Self {
        Self {
            title,
            history,
            observed_at,
            color,
            rate: false,
            zoom: false,
            priority,
        }
    }

    fn zoomed(mut self) -> Self {
        self.zoom = true;
        self
    }

    fn rate(
        title: &'static str,
        history: &'a VecDeque<TimedSample>,
        observed_at: Option<Instant>,
        color: Color,
        priority: usize,
    ) -> Self {
        Self {
            title,
            history,
            observed_at,
            color,
            rate: true,
            zoom: false,
            priority,
        }
    }
}

const LANE_LABEL_WIDTH: u16 = 12;

/// Draws one history lane on its own (used by tests to check the headers).
#[cfg(test)]
pub(super) fn draw_single_history_lane(
    frame: &mut Frame,
    area: Rect,
    title: &'static str,
    history: &VecDeque<TimedSample>,
    observed_at: Option<Instant>,
    color: Color,
    rate: bool,
) {
    let lane = HistoryLane {
        title,
        history,
        observed_at,
        color,
        rate,
        zoom: false,
        priority: 0,
    };
    draw_history_lane(frame, area, &lane);
}

fn draw_history_lane(frame: &mut Frame, area: Rect, lane: &HistoryLane<'_>) {
    if area.height == 0 || area.width <= LANE_LABEL_WIDTH + 4 {
        return;
    }
    let latest = latest_history_value(lane.history, lane.observed_at);
    let value = match (latest, lane.rate) {
        (None, _) => "—".to_string(),
        (Some(value), true) => format!("{} tok/s", compact_rate(value)),
        (Some(value), false) => format!("{value:.0}%"),
    };
    // A zoomed lane names its y range beside the value: `13% 0–20`.
    let range = lane.zoom.then(|| zoom_range(lane.history)).flatten();
    let mut label = vec![Line::from(Span::styled(
        format!(" {}", lane.title),
        Style::default().fg(MUTED),
    ))];
    let mut value_line = vec![Span::styled(
        format!(" {value}"),
        Style::default().fg(lane.color).add_modifier(Modifier::BOLD),
    )];
    if let Some((low, high)) = range {
        let text = format!(" {low:.0}–{high:.0}");
        if value.chars().count() + 1 + text.chars().count() <= LANE_LABEL_WIDTH as usize {
            value_line.push(Span::styled(text, Style::default().fg(super::DIM_TEXT)));
        }
    }
    label.push(Line::from(value_line));
    // Rate lanes also name the measured 60 s peak the graph is scaled to.
    if lane.rate && latest.is_some() && area.height >= 4 {
        label.push(Line::from(Span::styled(
            format!(" max {}", compact_rate(history_max(lane.history))),
            Style::default().fg(MUTED),
        )));
    }
    frame.render_widget(
        Paragraph::new(label),
        Rect::new(area.x, area.y, LANE_LABEL_WIDTH, area.height.min(3)),
    );

    // Leave one spacer row between lanes when there is room for it.
    let graph_height = if area.height >= 3 {
        area.height - 1
    } else {
        area.height
    };
    let graph = Rect::new(
        area.x + LANE_LABEL_WIDTH,
        area.y,
        area.width - LANE_LABEL_WIDTH - 1,
        graph_height,
    );
    if lane.rate && !llm_rate_history_has_activity(lane.history) {
        return;
    }
    let (low, high) = if lane.rate {
        (0.0, history_max(lane.history).max(1.0))
    } else {
        range.unwrap_or((0.0, 100.0))
    };
    frame.render_widget(
        Paragraph::new(trend_lines_range(
            lane.history,
            graph.width as usize,
            graph.height as usize,
            lane.color,
            low,
            high,
        )),
        graph,
    );
}

#[cfg(test)]
pub(super) fn trend_lines(
    history: &VecDeque<TimedSample>,
    width: usize,
    height: usize,
    color: Color,
) -> Vec<Line<'static>> {
    trend_lines_scaled(history, width, height, color, 100.0)
}

/// The y range of a zoomed percent lane: the 60 s min/max padded by 5 points
/// and widened to whole tens, at least 20 points tall, within 0–100 %. A
/// lane with no reading has no range.
pub(super) fn zoom_range(history: &VecDeque<TimedSample>) -> Option<(f64, f64)> {
    let values = history
        .iter()
        .filter(|sample| sample.at.elapsed() <= HISTORY_WINDOW && sample.value.is_finite())
        .map(|sample| sample.value.clamp(0.0, 100.0));
    let (min, max) = values.fold(None, |range: Option<(f64, f64)>, value| {
        Some(range.map_or((value, value), |(lo, hi)| (lo.min(value), hi.max(value))))
    })?;
    let mut low = ((min - 5.0) / 10.0).floor() * 10.0;
    let mut high = ((max + 5.0) / 10.0).ceil() * 10.0;
    if high - low < 20.0 {
        let grow = (20.0 - (high - low)) / 2.0;
        low -= grow;
        high += grow;
    }
    if low < 0.0 {
        high -= low;
        low = 0.0;
    }
    if high > 100.0 {
        low = (low - (high - 100.0)).max(0.0);
        high = 100.0;
    }
    Some((low, high))
}

pub(super) fn trend_lines_scaled(
    history: &VecDeque<TimedSample>,
    width: usize,
    height: usize,
    color: Color,
    scale_max: f64,
) -> Vec<Line<'static>> {
    trend_lines_range(history, width, height, color, 0.0, scale_max)
}

pub(super) fn trend_lines_range(
    history: &VecDeque<TimedSample>,
    width: usize,
    height: usize,
    color: Color,
    scale_min: f64,
    scale_max: f64,
) -> Vec<Line<'static>> {
    // Filled area graph: one column per cell, eight vertical steps per row
    // (▁…█). Rows fade from a dim tint of the color at the bottom to the full
    // color at the top, as in mockup A.
    const STEPS: [char; 9] = [' ', '▁', '▂', '▃', '▄', '▅', '▆', '▇', '█'];
    let width = width.max(1);
    let height = height.max(1);
    let span = (scale_max - scale_min).max(f64::EPSILON);
    let columns = resample_history(history, width, Instant::now());
    let sub_height = height * 8;
    let levels: Vec<usize> = columns
        .iter()
        .map(|sample| match sample {
            Some(sample) => {
                let normalized = ((sample - scale_min) / span).clamp(0.0, 1.0);
                let filled = (normalized * sub_height as f64).round() as usize;
                if *sample > 0.0 { filled.max(1) } else { filled }.min(sub_height)
            }
            None => 0,
        })
        .collect();

    (0..height)
        .map(|cell_y| {
            let row_from_bottom = height - 1 - cell_y;
            let shade = 0.35 + 0.65 * (row_from_bottom as f64 + 1.0) / height as f64;
            let row: String = levels
                .iter()
                .map(|level| {
                    let in_row = level.saturating_sub(row_from_bottom * 8).min(8);
                    STEPS[in_row]
                })
                .collect();
            Line::from(Span::styled(
                row,
                Style::default().fg(fade_toward_background(color, shade)),
            ))
        })
        .collect()
}

/// Blends an RGB color toward the panel background; `amount` 1.0 keeps it.
pub(super) fn fade_toward_background(color: Color, amount: f64) -> Color {
    match (color, BG_BLACK) {
        (Color::Rgb(r, g, b), Color::Rgb(br, bg, bb)) => {
            let mix = |c: u8, base: u8| {
                (f64::from(base) + (f64::from(c) - f64::from(base)) * amount.clamp(0.0, 1.0))
                    .round() as u8
            };
            Color::Rgb(mix(r, br), mix(g, bg), mix(b, bb))
        }
        _ => color,
    }
}

pub(super) fn resample_history(
    history: &VecDeque<TimedSample>,
    columns: usize,
    now: Instant,
) -> Vec<Option<f64>> {
    let columns = columns.max(1);
    let window_secs = HISTORY_WINDOW.as_secs_f64();
    let mut points = history
        .iter()
        .filter_map(|sample| {
            let age = now.saturating_duration_since(sample.at);
            (age <= HISTORY_WINDOW).then_some((
                window_secs - age.as_secs_f64(),
                sample.value.is_finite().then_some(sample.value.max(0.0)),
            ))
        })
        .peekable();

    let mut result = vec![None; columns];
    let mut current = None;

    for (x, value) in result.iter_mut().enumerate() {
        let target = if columns == 1 {
            window_secs
        } else {
            x as f64 / (columns - 1) as f64 * window_secs
        };

        while let Some(&(offset, sample)) = points.peek() {
            if offset > target {
                break;
            }
            current = sample;
            points.next();
        }

        *value = current;
    }

    result
}

pub(super) fn push_history_at(history: &mut VecDeque<TimedSample>, value: f64, now: Instant) {
    if !value.is_finite() {
        return;
    }
    history.push_back(TimedSample {
        at: now,
        value: clamp_percent(value),
    });

    while history
        .front()
        .is_some_and(|sample| now.saturating_duration_since(sample.at) > HISTORY_WINDOW)
    {
        history.pop_front();
    }
    while history.len() > HISTORY_MAX_SAMPLES {
        history.pop_front();
    }
}

/// Fold one LLM sample into a server's history/connection state. A missing
/// metric is never appended as a fabricated zero; only a present rate enters
/// the graph, keeping unknown distinct from a real `0`.
pub(super) fn observe_llm_into(history: &mut LlmHistory, llm: &LlmStats, now: Instant) {
    history.last_observed_at = Some(now);
    if llm.connected && !llm.reconnecting {
        if !history.was_connected {
            history.connected_since = Some(now);
            history.connected_flash_until = Some(now + Duration::from_secs(2));
            history.sample_interval_ema_ms = None;
        } else if let Some(previous) = history.last_fresh_at {
            let interval_ms = now.saturating_duration_since(previous).as_secs_f64() * 1_000.0;
            history.sample_interval_ema_ms =
                smooth_llm_sample_interval(history.sample_interval_ema_ms, interval_ms);
        }
        history.was_connected = true;
        history.last_fresh_at = Some(now);
    } else if !llm.connected {
        history.was_connected = false;
        history.connected_since = None;
        history.connected_flash_until = None;
    }
    let fresh = llm.connected && !llm.reconnecting && llm.metrics_available;
    for (points, rate) in [
        (&mut history.prefill, llm.prompt_tps),
        (&mut history.decode, llm.generation_tps),
    ] {
        match rate.filter(|rate| fresh && rate.is_finite()) {
            Some(rate) => push_metric_history_at(points, rate, now),
            None => mark_history_gap(points, now),
        }
    }
}

pub(super) fn mark_history_gap(history: &mut VecDeque<TimedSample>, now: Instant) {
    if history.back().is_some_and(|point| point.value.is_finite()) {
        // A non-finite value is a gap marker, never a plotted measurement.
        history.push_back(TimedSample {
            at: now,
            value: f64::NAN,
        });
        if history.len() > HISTORY_MAX_SAMPLES {
            history.pop_front();
        }
    }
}

pub(super) fn push_metric_history_at(
    history: &mut VecDeque<TimedSample>,
    value: f64,
    now: Instant,
) {
    if !value.is_finite() {
        return;
    }
    history.push_back(TimedSample {
        at: now,
        value: value.max(0.0),
    });

    while history
        .front()
        .is_some_and(|sample| now.saturating_duration_since(sample.at) > HISTORY_WINDOW)
    {
        history.pop_front();
    }
    while history.len() > HISTORY_MAX_SAMPLES {
        history.pop_front();
    }
}

pub(super) fn history_max(history: &VecDeque<TimedSample>) -> f64 {
    let now = Instant::now();
    history
        .iter()
        .filter(|sample| now.saturating_duration_since(sample.at) <= HISTORY_WINDOW)
        .map(|sample| sample.value)
        .filter(|value| value.is_finite())
        .fold(0.0, f64::max)
}
