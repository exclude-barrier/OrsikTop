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
    INNER, LLM_ACCENT, MUTED, PROC_ACCENT, SYS_ACCENT, WHITE,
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
        Paragraph::new(trend_lines_range(
            history,
            graph.width as usize,
            graph.height as usize,
            color,
            0.0,
            scale,
            true,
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

    // The NOW/AVG/MAX columns need room beside a readable graph; a narrow
    // pane keeps NOW only.
    let columns = if inner.width >= STATS_FULL_WIDTH + MIN_GRAPH_WIDTH {
        StatColumns::Full
    } else {
        StatColumns::NowOnly
    };
    let stats_width = columns.width();
    // A header row (`NOW AVG MAX`) on top and a time axis at the bottom,
    // when the pane is tall enough to keep at least two lanes beside them.
    // The header only takes a row when that costs no lane (a spare odd row,
    // or every lane already fits); the axis only takes a row once every
    // lane fits at two rows above it.
    let mut inner = inner;
    let lanes_without_header = (inner.height as usize / 2).min(lanes.len());
    let lanes_with_header = (inner.height.saturating_sub(1) as usize / 2).min(lanes.len());
    if inner.height >= 6 && lanes_with_header >= lanes_without_header {
        frame.render_widget(
            Paragraph::new(stats_header_line(columns)),
            Rect::new(inner.x, inner.y, inner.width, 1),
        );
        inner = Rect::new(inner.x, inner.y + 1, inner.width, inner.height - 1);
    }
    if inner.height as usize > 2 * lanes.len() {
        let graph_width = inner.width.saturating_sub(stats_width + 1);
        frame.render_widget(
            Paragraph::new(Line::from(vec![
                Span::raw(" ".repeat(stats_width as usize)),
                Span::styled(
                    time_axis_text(graph_width as usize),
                    Style::default().fg(super::DIM_TEXT),
                ),
            ])),
            Rect::new(inner.x, inner.y + inner.height - 1, inner.width, 1),
        );
        inner = Rect::new(inner.x, inner.y, inner.width, inner.height - 1);
    }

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
        draw_history_lane(frame, rect, lane, columns);
        y += height;
    }
}

/// Which value columns a history lane shows left of its graph.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
enum StatColumns {
    Full,
    NowOnly,
}

const LANE_TITLE_WIDTH: u16 = 9;
const STAT_WIDTH: u16 = 7;
const STATS_FULL_WIDTH: u16 = LANE_TITLE_WIDTH + 3 * STAT_WIDTH + 2;
const MIN_GRAPH_WIDTH: u16 = 20;

impl StatColumns {
    fn count(self) -> u16 {
        match self {
            Self::Full => 3,
            Self::NowOnly => 1,
        }
    }

    /// Title plus value columns plus a two-cell gap before the graph.
    fn width(self) -> u16 {
        LANE_TITLE_WIDTH + self.count() * STAT_WIDTH + 2
    }
}

fn stats_header_line(columns: StatColumns) -> Line<'static> {
    let mut text = " ".repeat(LANE_TITLE_WIDTH as usize);
    for name in ["NOW", "AVG", "MAX"].iter().take(columns.count() as usize) {
        text.push_str(&format!("{name:>width$}", width = STAT_WIDTH as usize));
    }
    Line::from(Span::styled(text, Style::default().fg(MUTED)))
}

/// `−60 s      −45      −30      −15      now` spread over the graph width;
/// inner ticks are left out where they would collide.
pub(super) fn time_axis_text(width: usize) -> String {
    let mut cells = vec![' '; width];
    let mut place = |start: usize, label: &str| {
        let len = label.chars().count();
        if start + len > width
            || cells[start.saturating_sub(1)..(start + len + 1).min(width)]
                .iter()
                .any(|cell| *cell != ' ')
        {
            return;
        }
        for (offset, ch) in label.chars().enumerate() {
            cells[start + offset] = ch;
        }
    };
    place(0, "−60 s");
    place(width.saturating_sub(3), "now");
    for (quarter, label) in [(1, "−45"), (2, "−30"), (3, "−15")] {
        let centre = width * quarter / 4;
        place(centre.saturating_sub(1), label);
    }
    cells.into_iter().collect()
}

/// Average and maximum of a lane over the visible window. Rate lanes average
/// only their active samples (above 0.05 tok/s) so idle gaps between
/// requests do not drag the figure toward zero; a window that was idle
/// throughout is a measured `0`. No finite sample in the window is unknown.
pub(super) fn history_stats(history: &VecDeque<TimedSample>, rate: bool) -> Option<(f64, f64)> {
    let now = Instant::now();
    let values: Vec<f64> = history
        .iter()
        .filter(|sample| {
            now.saturating_duration_since(sample.at) <= HISTORY_WINDOW && sample.value.is_finite()
        })
        .map(|sample| sample.value)
        .collect();
    if values.is_empty() {
        return None;
    }
    let max = values.iter().copied().fold(f64::MIN, f64::max);
    let averaged: Vec<f64> = if rate {
        values
            .iter()
            .copied()
            .filter(|value| *value > 0.05)
            .collect()
    } else {
        values
    };
    let avg = if averaged.is_empty() {
        0.0
    } else {
        averaged.iter().sum::<f64>() / averaged.len() as f64
    };
    Some((avg, max))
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
    let columns = if area.width >= STATS_FULL_WIDTH + MIN_GRAPH_WIDTH {
        StatColumns::Full
    } else {
        StatColumns::NowOnly
    };
    draw_history_lane(frame, area, &lane, columns);
}

fn lane_value_text(value: Option<f64>, rate: bool) -> String {
    match (value, rate) {
        (None, _) => "—".to_string(),
        (Some(value), true) => compact_rate(value),
        (Some(value), false) => format!("{value:.0}%"),
    }
}

fn draw_history_lane(frame: &mut Frame, area: Rect, lane: &HistoryLane<'_>, columns: StatColumns) {
    let stats_width = columns.width();
    if area.height == 0 || area.width <= stats_width + 4 {
        return;
    }
    // Row 1, as in the LLM panel's table: title, then NOW / AVG / MAX.
    let latest = latest_history_value(lane.history, lane.observed_at);
    let stats = history_stats(lane.history, lane.rate);
    let cell = |text: String| format!("{text:>width$}", width = STAT_WIDTH as usize);
    let mut value_line = vec![
        Span::styled(
            format!(
                " {:<width$}",
                lane.title,
                width = LANE_TITLE_WIDTH as usize - 1
            ),
            Style::default().fg(MUTED),
        ),
        Span::styled(
            cell(lane_value_text(latest, lane.rate)),
            Style::default().fg(lane.color).add_modifier(Modifier::BOLD),
        ),
    ];
    if columns == StatColumns::Full {
        for value in [stats.map(|(avg, _)| avg), stats.map(|(_, max)| max)] {
            value_line.push(Span::styled(
                cell(lane_value_text(value, lane.rate)),
                Style::default().fg(WHITE),
            ));
        }
    }
    // Row 2 names the unit of a rate lane, or the y range of a zoomed one.
    let range = lane.zoom.then(|| zoom_range(lane.history)).flatten();
    let note = if lane.rate && columns == StatColumns::NowOnly {
        // Without the MAX column, name the peak the graph is scaled to.
        stats.map(|(_, max)| format!(" max {}", compact_rate(max)))
    } else if lane.rate {
        Some(" tok/s".to_string())
    } else {
        range.map(|(low, high)| format!(" {low:.0}–{high:.0}%"))
    };
    let mut label = vec![Line::from(value_line)];
    if let Some(note) = note {
        label.push(Line::from(Span::styled(
            note,
            Style::default().fg(super::DIM_TEXT),
        )));
    }
    frame.render_widget(
        Paragraph::new(label),
        Rect::new(area.x, area.y, stats_width, area.height.min(2)),
    );

    // Leave one spacer row between lanes when there is room for it.
    let graph_height = if area.height >= 3 {
        area.height - 1
    } else {
        area.height
    };
    let graph = Rect::new(
        area.x + stats_width,
        area.y,
        area.width - stats_width - 1,
        graph_height,
    );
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
            lane.rate,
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
    trend_lines_range(history, width, height, color, 0.0, scale_max, false)
}

fn trend_lines_range(
    history: &VecDeque<TimedSample>,
    width: usize,
    height: usize,
    color: Color,
    scale_min: f64,
    scale_max: f64,
    preserve_peaks: bool,
) -> Vec<Line<'static>> {
    // Filled area graph: one column per cell, eight vertical steps per row
    // (▁…█). Rows fade from a dim tint of the color at the bottom to the full
    // color at the top, as in mockup A.
    const STEPS: [char; 9] = [' ', '▁', '▂', '▃', '▄', '▅', '▆', '▇', '█'];
    let width = width.max(1);
    let height = height.max(1);
    let span = (scale_max - scale_min).max(f64::EPSILON);
    let columns = resample_history_with_peaks(history, width, Instant::now(), preserve_peaks);
    let sub_height = height * 8;
    // Every measured column keeps at least the lowest step, so an idle
    // series reads as one continuous floor line instead of empty space. A
    // column without a reading (a gap, or before the first sample) gets a
    // dotted floor in the dim text color: unknown stays distinct from zero.
    let levels: Vec<Option<usize>> = columns
        .iter()
        .map(|sample| {
            sample.map(|sample| {
                let normalized = ((sample - scale_min) / span).clamp(0.0, 1.0);
                ((normalized * sub_height as f64).round() as usize).clamp(1, sub_height)
            })
        })
        .collect();
    let gap_style = Style::default().fg(super::DIM_TEXT);

    (0..height)
        .map(|cell_y| {
            let row_from_bottom = height - 1 - cell_y;
            let shade = 0.35 + 0.65 * (row_from_bottom as f64 + 1.0) / height as f64;
            let style = Style::default().fg(fade_toward_background(color, shade));
            let mut spans: Vec<Span<'static>> = Vec::new();
            let mut run = String::new();
            let mut run_is_gap = false;
            for level in &levels {
                let (glyph, is_gap) = match level {
                    Some(level) => {
                        let in_row = level.saturating_sub(row_from_bottom * 8).min(8);
                        (STEPS[in_row], false)
                    }
                    None if row_from_bottom == 0 => ('·', true),
                    None => (' ', false),
                };
                if is_gap != run_is_gap && !run.is_empty() {
                    let text = std::mem::take(&mut run);
                    spans.push(Span::styled(
                        text,
                        if run_is_gap { gap_style } else { style },
                    ));
                }
                run_is_gap = is_gap;
                run.push(glyph);
            }
            if !run.is_empty() {
                spans.push(Span::styled(
                    run,
                    if run_is_gap { gap_style } else { style },
                ));
            }
            Line::from(spans)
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

#[cfg(test)]
pub(super) fn resample_history(
    history: &VecDeque<TimedSample>,
    columns: usize,
    now: Instant,
) -> Vec<Option<f64>> {
    resample_history_with_peaks(history, columns, now, false)
}

/// Rate graphs retain the measured peak within each display column so a short
/// prompt-processing burst cannot disappear behind a later zero. A missing
/// reading breaks the line; never bridge an outage with a remembered peak.
pub(super) fn resample_history_with_peaks(
    history: &VecDeque<TimedSample>,
    columns: usize,
    now: Instant,
    preserve_peaks: bool,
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

        let mut peak: Option<f64> = None;
        while let Some(&(offset, sample)) = points.peek() {
            if offset > target {
                break;
            }
            current = sample;
            if preserve_peaks {
                peak = sample.map(|value| peak.map_or(value, |prior| prior.max(value)));
            }
            points.next();
        }

        *value = peak.or(current);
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
    // The monitor also derives live rates from verified /slots deltas.
    // A failed /metrics call does not invalidate those independent readings.
    let fresh =
        llm.connected && !llm.reconnecting && (llm.metrics_available || llm.slots_available);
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
