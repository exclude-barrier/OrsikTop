//! The dashboard layout shell: the full, compact and too-small draw paths
//! plus the header, LLM/system, bottom and footer panels.

use ratatui::{
    layout::{Constraint, Direction, Layout, Rect},
    style::{Modifier, Style},
    text::{Line, Span},
    widgets::{Block, Borders, Paragraph},
    Frame,
};

use super::gpu_table::{draw_gpu_table, gpu_table_height};
use super::widgets::{compact_rate, panel_block};
use super::{
    button_span, compact_endpoint, draw_gpu, draw_help_popup, draw_history, draw_llm,
    draw_llm_rate_history_stacked, draw_llm_with, draw_processes, draw_server_selector,
    draw_settings_popup, draw_slots, draw_system, enc_dec_idle, fit_cell, friendly_llm_error,
    llm_link_status, llm_phase, load_average_text, metrics_unavailable_reason, system_panel_height,
    GpuMapping, GpuStats, LlmStats, ProcessStats, ServerSummary, SystemStats, UiState, BG_BLACK,
    BORDER, CYAN, LLM_ACCENT, MUTED, ORK_GREEN, PROCESS_SELECTED_BG, RED, WHITE, YELLOW,
};

const REFRESH_CONTROL_WIDTH: u16 = 22;
/// Rows of the header and of the footer: one line plus one rule.
pub(crate) const BAR_ROWS: u16 = 2;

/// Header rows: the status line over its rule, plus the server strip when
/// more than one server is monitored.
fn header_rows(servers: &[ServerSummary]) -> u16 {
    if servers.len() > 1 {
        BAR_ROWS + 1
    } else {
        BAR_ROWS
    }
}

/// Hard floor below which even the reduced layout cannot be drawn usefully.
/// At or above this size the dashboard stays usable; below it the too-small
/// notice is shown. The width is the narrowest that still fits the compact
/// LLM/context summary line (labels plus a model/context value); the height
/// leaves room for the status line plus that summary.
const COMPACT_MIN_WIDTH: u16 = 54;
const COMPACT_MIN_HEIGHT: u16 = 16;
/// Floor of the full dashboard layout. Between the compact floor and this the
/// reduced [`draw_compact`] layout is drawn instead of the dead-end notice.
const FULL_MIN_WIDTH: u16 = 72;
const FULL_MIN_HEIGHT: u16 = 22;
/// Narrowest terminal that gets the inference-first layout (LLM panel and its
/// THROUGHPUT graphs side by side on top). Narrower terminals keep the classic
/// layout unchanged.
const INFERENCE_FIRST_MIN_WIDTH: u16 = 110;
/// Width of the LLM INFERENCE panel in the inference-first layout: its rows
/// are laid out for this width (two 30-cell metric columns plus labels).
const INFERENCE_LLM_WIDTH: u16 = 82;
/// Rows the history/process row needs at least in the inference-first layout.
const INFERENCE_BOTTOM_MIN_HEIGHT: u16 = 8;
/// SYSTEM column width in the inference-first layout: the narrowest that keeps
/// its full view (35 inner cells, see `system_full_view`) plus the per-core
/// minibars, so the GPU panel beside it keeps as many columns as possible.
const INFERENCE_SYSTEM_WIDTH: u16 = 42;

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct RefreshControls {
    pub minus: Rect,
    pub plus: Rect,
}

#[allow(clippy::too_many_arguments)]
pub fn draw(
    frame: &mut Frame,
    system: &SystemStats,
    llm: &LlmStats,
    gpu: &GpuStats,
    gpu_map: &GpuMapping,
    servers: &[ServerSummary],
    selected_server: &str,
    // Configured endpoints beyond the monitoring cap; listed as "limit reached".
    overflow: &[crate::domain::ServerSpec],
    state: &mut UiState,
    server: &str,
    refresh_ms: u64,
    server_auto: bool,
) {
    let area = frame.area();
    state.clear_process_interaction();
    state.gpu_table_hits.clear();

    frame.render_widget(Block::default().style(Style::default().bg(BG_BLACK)), area);

    if area.width < COMPACT_MIN_WIDTH || area.height < COMPACT_MIN_HEIGHT {
        draw_too_small(frame, area);
        return;
    }

    // Between the hard floor and the full-layout floor there is not room for
    // the whole dashboard, but a dead-end notice wastes a usable terminal.
    // Draw the reduced layout and still honour any open overlay on top.
    if area.width < FULL_MIN_WIDTH || area.height < FULL_MIN_HEIGHT {
        draw_compact(
            frame,
            area,
            llm,
            system,
            state,
            server,
            refresh_ms,
            server_auto,
            servers,
            selected_server,
        );
        draw_overlays(frame, area, servers, selected_server, overflow, state);
        return;
    }

    let llm_height = if llm.connected { 12 } else { 5 };
    let system_height = system_panel_height(system);

    let table_height = gpu_table_height(state.gpu_fleet.len());
    let inference_rows =
        inference_first_rows(area, llm_height, system_height, gpu, servers, table_height).or_else(
            || {
                // Too short for the table too: keep the inference-first
                // layout and drop the table rather than the layout.
                (table_height > 0)
                    .then(|| inference_first_rows(area, llm_height, system_height, gpu, servers, 0))
                    .flatten()
            },
        );
    if let Some(rows) = inference_rows {
        draw_header(
            frame,
            rows[0],
            llm,
            state,
            server,
            refresh_ms,
            server_auto,
            servers,
            selected_server,
            overflow.len(),
        );
        draw_fleet_table(frame, rows[1], gpu, gpu_map, state);
        draw_inference_row(frame, rows[2], llm, state, gpu_map);
        draw_hardware_row(frame, rows[3], gpu, gpu_map, system, llm, state);
        draw_bottom_inference(frame, rows[4], state, &system.processes);
        draw_footer(frame, rows[5], llm, gpu, state);
        draw_overlays(frame, area, servers, selected_server, overflow, state);
        return;
    }
    let middle_height = llm_height.max(system_height);
    let gpu_height = if enc_dec_idle(gpu) { 6 } else { 7 };
    let header_height = header_rows(servers);
    let history_required = header_height + gpu_height + middle_height + 5 + BAR_ROWS;
    let show_history = area.height >= history_required;
    // The GPU table only takes rows the history pane can spare.
    let table_height = if area.height >= history_required + table_height {
        table_height
    } else {
        0
    };

    let rows = if show_history {
        Layout::default()
            .direction(Direction::Vertical)
            .constraints([
                Constraint::Length(header_height),
                Constraint::Length(table_height),
                Constraint::Length(gpu_height),
                Constraint::Length(middle_height),
                Constraint::Min(5),
                Constraint::Length(BAR_ROWS),
            ])
            .split(area)
    } else {
        Layout::default()
            .direction(Direction::Vertical)
            .constraints([
                Constraint::Length(header_height),
                Constraint::Length(table_height),
                Constraint::Length(gpu_height),
                Constraint::Length(middle_height),
                Constraint::Min(0),
                Constraint::Length(BAR_ROWS),
            ])
            .split(area)
    };

    draw_header(
        frame,
        rows[0],
        llm,
        state,
        server,
        refresh_ms,
        server_auto,
        servers,
        selected_server,
        overflow.len(),
    );
    draw_fleet_table(frame, rows[1], gpu, gpu_map, state);
    draw_gpu(frame, rows[2], gpu, gpu_map, Some(&state.gpu_history));
    draw_llm_and_system(frame, rows[3], system, llm, state, gpu_map);

    if show_history {
        draw_bottom(frame, rows[4], state, &system.processes);
    }
    draw_footer(frame, rows[5], llm, gpu, state);

    draw_overlays(frame, area, servers, selected_server, overflow, state);
}

/// The multi-GPU table in `area` (a zero-height row when it is not shown),
/// recording the clickable rows for the mouse handler.
fn draw_fleet_table(
    frame: &mut Frame,
    area: Rect,
    gpu: &GpuStats,
    gpu_map: &GpuMapping,
    state: &mut UiState,
) {
    if area.height == 0 {
        return;
    }
    let hits = draw_gpu_table(frame, area, &state.gpu_fleet, gpu, gpu_map, state);
    state.gpu_table_hits = hits;
}

/// Draw whichever modal overlay is open, on top of the dashboard (full or
/// compact). Only one overlay is shown at a time; the selector wins so an
/// accidental double-open cannot hide it.
fn draw_overlays(
    frame: &mut Frame,
    area: Rect,
    servers: &[ServerSummary],
    selected_server: &str,
    overflow: &[crate::domain::ServerSpec],
    state: &UiState,
) {
    if state.server_selector_open {
        draw_server_selector(
            frame,
            area,
            servers,
            selected_server,
            state.server_selector_index,
            overflow,
        );
    } else if state.settings_open {
        draw_settings_popup(frame, area, state);
    } else if state.help_open {
        draw_help_popup(frame, area);
    }
}

/// Reduced dashboard for terminals between the hard floor (`COMPACT_MIN_*`) and
/// the full-layout floor (`FULL_MIN_*`). The full layout cannot fit there, but
/// the essentials still can: the connection-status header and a compact
/// LLM/context summary, with a system load line when the reduced height leaves
/// room. GPU, history and the process table are dropped.
#[allow(clippy::too_many_arguments)]
fn draw_compact(
    frame: &mut Frame,
    area: Rect,
    llm: &LlmStats,
    system: &SystemStats,
    state: &UiState,
    server: &str,
    refresh_ms: u64,
    server_auto: bool,
    servers: &[ServerSummary],
    selected_server: &str,
) {
    let block = panel_block(" OrsikTop · compact ", LLM_ACCENT);
    let inner = block.inner(area);
    frame.render_widget(block, area);
    if inner.width == 0 || inner.height == 0 {
        return;
    }

    let (status, status_color) = llm_link_status(state, llm);
    let mut header = vec![
        Span::styled(
            format!(" {status} "),
            Style::default()
                .fg(status_color)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled("· ", Style::default().fg(BORDER)),
        Span::styled(compact_endpoint(server), Style::default().fg(MUTED)),
    ];
    if server_auto {
        header.push(Span::styled(" ·auto", Style::default().fg(MUTED)));
    }
    let mut lines = vec![Line::from(header)];

    let model = if llm.model.is_empty() {
        "—".to_string()
    } else {
        fit_cell(&llm.model, inner.width.saturating_sub(8) as usize)
    };
    lines.push(Line::from(vec![
        Span::styled(" MODEL ", Style::default().fg(MUTED)),
        Span::styled(model, Style::default().fg(WHITE)),
    ]));

    let ctx = match (llm.context_used, llm.context_size) {
        (Some(used), size) if size > 0 => format!("{used}/{size}"),
        (None, size) if size > 0 => format!("—/{size}"),
        _ => "—".to_string(),
    };
    let tps = llm.generation_tps.map_or_else(
        || "— tok/s".to_string(),
        |value| format!("{value:.1} tok/s"),
    );
    lines.push(Line::from(vec![
        Span::styled(
            if llm.context_is_kv_pool {
                " KV  "
            } else {
                " CTX "
            },
            Style::default().fg(MUTED),
        ),
        Span::styled(format!("{ctx:<18}"), Style::default().fg(WHITE)),
        Span::styled("GEN ", Style::default().fg(MUTED)),
        Span::styled(tps, Style::default().fg(WHITE)),
    ]));

    if servers.len() > 1 {
        let index = servers
            .iter()
            .position(|summary| summary.key == selected_server)
            .map_or(0, |position| position + 1);
        lines.push(Line::from(Span::styled(
            format!(" [{index}/{}] servers · s = selector", servers.len()),
            Style::default().fg(MUTED),
        )));
    }

    // A search opened in the compact layout has no process table or footer to
    // render it, so show its live state here; otherwise typing would vanish
    // into an invisible mode. The hint below deliberately omits `[/] search`
    // because the compact layout has no process list to search.
    if state.process_search_open {
        lines.push(Line::from(vec![
            Span::styled(" SEARCH ", Style::default().fg(CYAN)),
            Span::styled(
                format!(
                    "/{}",
                    fit_cell(
                        &state.process_search_query,
                        inner.width.saturating_sub(20) as usize
                    )
                ),
                Style::default().fg(WHITE),
            ),
            Span::styled("  · Esc cancel", Style::default().fg(MUTED)),
        ]));
    }

    // Keep this short enough to survive the 52-column inner width of the
    // 54-wide hard floor even with a 5-digit refresh interval.
    lines.push(Line::from(Span::styled(
        format!(" {refresh_ms}ms · h help · esc settings · q quit"),
        Style::default().fg(MUTED),
    )));

    if inner.height as usize > lines.len() {
        lines.push(Line::from(vec![
            Span::styled(" LOAD ", Style::default().fg(MUTED)),
            Span::styled(load_average_text(system), Style::default().fg(WHITE)),
            Span::styled("  CPU ", Style::default().fg(MUTED)),
            Span::styled(
                format!("{:.0}%", system.cpu_usage),
                Style::default().fg(WHITE),
            ),
        ]));
    }

    frame.render_widget(Paragraph::new(lines), inner);
}

/// Whether the terminal is large enough for the full dashboard layout. The
/// compact range draws a different header with no refresh buttons, so callers
/// outside the render path (e.g. mouse hit-testing) use this to avoid acting
/// on controls that are not on screen.
pub(crate) fn uses_full_layout(width: u16, height: u16) -> bool {
    width >= FULL_MIN_WIDTH && height >= FULL_MIN_HEIGHT
}

fn draw_too_small(frame: &mut Frame, area: Rect) {
    frame.render_widget(
        Paragraph::new("OrsikTop needs at least 54x16 terminal cells")
            .style(Style::default().fg(ORK_GREEN).add_modifier(Modifier::BOLD))
            .block(panel_block(" OrsikTop ", LLM_ACCENT)),
        area,
    );
}

#[allow(clippy::too_many_arguments)]
fn draw_header(
    frame: &mut Frame,
    area: Rect,
    llm: &LlmStats,
    state: &UiState,
    server: &str,
    refresh_ms: u64,
    server_auto: bool,
    servers: &[ServerSummary],
    selected_server: &str,
    overflow_count: usize,
) {
    // One status line over a rule: no box, so structure stays quiet.
    let block = Block::default()
        .borders(Borders::BOTTOM)
        .border_style(Style::default().fg(BORDER));
    let inner = block.inner(area);
    frame.render_widget(block, area);

    let controls = refresh_controls(area);
    let controls_start = controls
        .map(|c| c.minus.x.saturating_sub(1))
        .unwrap_or(inner.x.saturating_add(inner.width));
    let left_width = controls_start.saturating_sub(inner.x).saturating_sub(1);

    if left_width > 0 {
        let (status, status_color) = llm_link_status(state, llm);
        let status_style = Style::default()
            .fg(status_color)
            .add_modifier(Modifier::BOLD);
        let endpoint = compact_endpoint(server);

        let mut spans = vec![
            Span::styled(
                " ◆ OrsikTop ",
                Style::default()
                    .fg(BG_BLACK)
                    .bg(LLM_ACCENT)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::raw(" "),
            Span::styled(status, status_style),
        ];
        // The request phase (GENERATING, PREFILL, IDLE, …) next to the link
        // state, so the header alone answers "is it working right now". Only
        // for a connected, fresh sample: offline and reconnecting already say
        // so in the link state.
        if llm.connected && !llm.reconnecting {
            let (phase, phase_color) = llm_phase(llm);
            spans.push(Span::styled(" · ", Style::default().fg(BORDER)));
            spans.push(Span::styled(phase, Style::default().fg(phase_color)));
        }
        spans.push(Span::raw("   "));
        // Model then endpoint: `Qwen3.8-27B @ 127.0.0.1:8080`. The model is
        // capped so the endpoint stays visible on ordinary widths.
        if llm.connected && !llm.model.is_empty() {
            let model_width = (left_width as usize / 3).clamp(12, 40);
            spans.push(Span::styled(
                fit_cell(&llm.model, model_width),
                Style::default().fg(WHITE),
            ));
            spans.push(Span::styled(" @ ", Style::default().fg(BORDER)));
        } else {
            spans.push(Span::styled("LLM ENDPOINT ", Style::default().fg(WHITE)));
        }
        spans.push(Span::styled(endpoint, Style::default().fg(MUTED)));
        if server_auto {
            spans.push(Span::styled(" ·auto", Style::default().fg(MUTED)));
        }
        if servers.len() > 1 || overflow_count > 0 {
            let index = servers
                .iter()
                .position(|summary| summary.key == selected_server)
                .map_or(0, |position| position + 1);
            spans.push(Span::styled(
                format!("  [{index}/{}]  s = servers", servers.len()),
                Style::default().fg(MUTED),
            ));
            if overflow_count > 0 {
                spans.push(Span::styled(
                    format!("  · {overflow_count} over limit"),
                    Style::default().fg(YELLOW),
                ));
            }
        }

        frame.render_widget(
            Paragraph::new(Line::from(spans)),
            Rect::new(inner.x, inner.y, left_width, 1),
        );
    }

    if inner.height >= 2 && servers.len() > 1 {
        frame.render_widget(
            Paragraph::new(server_strip_line(
                servers,
                selected_server,
                overflow_count,
                inner.width as usize,
            )),
            Rect::new(inner.x, inner.y + 1, inner.width, 1),
        );
    }

    if let Some(c) = controls {
        let start_x = c.minus.x.saturating_sub(1);
        frame.render_widget(
            Paragraph::new(Line::from(vec![
                Span::raw(" "),
                button_span("[ - ]"),
                Span::styled(
                    format!("  {:>4} ms  ", refresh_ms),
                    Style::default().fg(WHITE),
                ),
                button_span("[ + ]"),
            ])),
            Rect::new(start_x, inner.y, REFRESH_CONTROL_WIDTH, 1),
        );
    }
}

/// Row split of the inference-first layout, or `None` when the terminal is too
/// small for it (the classic layout is drawn then):
/// header · LLM + THROUGHPUT · GPU + SLOTS | SYSTEM · HISTORY | PROCESSES · footer.
fn inference_first_rows(
    area: Rect,
    llm_height: u16,
    system_height: u16,
    gpu: &GpuStats,
    servers: &[ServerSummary],
    table_height: u16,
) -> Option<std::rc::Rc<[Rect]>> {
    let gpu_height = if enc_dec_idle(gpu) { 6 } else { 7 };
    let hardware_height = system_height.max(gpu_height + 3);
    let header_height = header_rows(servers);
    let required = header_height
        + table_height
        + llm_height
        + hardware_height
        + INFERENCE_BOTTOM_MIN_HEIGHT
        + BAR_ROWS;
    if area.width < INFERENCE_FIRST_MIN_WIDTH || area.height < required {
        return None;
    }
    Some(
        Layout::default()
            .direction(Direction::Vertical)
            .constraints([
                Constraint::Length(header_height),
                Constraint::Length(table_height),
                Constraint::Length(llm_height),
                Constraint::Length(hardware_height),
                Constraint::Min(INFERENCE_BOTTOM_MIN_HEIGHT),
                Constraint::Length(BAR_ROWS),
            ])
            .split(area),
    )
}

/// LLM INFERENCE at its native width, the 60 s decode/prefill graphs beside it.
fn draw_inference_row(
    frame: &mut Frame,
    area: Rect,
    llm: &LlmStats,
    state: &UiState,
    gpu_map: &GpuMapping,
) {
    let cols = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Length(INFERENCE_LLM_WIDTH), Constraint::Min(0)])
        .split(area);
    draw_llm_with(frame, cols[0], llm, state, gpu_map, false);

    let block = panel_block(" THROUGHPUT · 60 s ", LLM_ACCENT);
    let inner = block.inner(cols[1]);
    frame.render_widget(block, cols[1]);
    if inner.width >= 20 && inner.height >= 4 {
        draw_llm_rate_history_stacked(frame, inner, state);
    }
}

/// GPU with the SLOTS panel below it on the left, SYSTEM on the right.
fn draw_hardware_row(
    frame: &mut Frame,
    area: Rect,
    gpu: &GpuStats,
    gpu_map: &GpuMapping,
    system: &SystemStats,
    llm: &LlmStats,
    state: &UiState,
) {
    let gpu_height = if enc_dec_idle(gpu) { 6 } else { 7 };
    let cols = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([
            Constraint::Min(0),
            Constraint::Length(INFERENCE_SYSTEM_WIDTH),
        ])
        .split(area);
    let left = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Length(gpu_height), Constraint::Min(3)])
        .split(cols[0]);
    draw_gpu(frame, left[0], gpu, gpu_map, Some(&state.gpu_history));
    draw_slots(frame, left[1], llm);
    draw_system(frame, cols[1], system);
}

/// HISTORY without the LLM rates (they sit in THROUGHPUT) beside PROCESSES.
fn draw_bottom_inference(
    frame: &mut Frame,
    area: Rect,
    state: &mut UiState,
    processes: &[ProcessStats],
) {
    let panes = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Percentage(40), Constraint::Percentage(60)])
        .split(area);
    draw_history(frame, panes[0], state, false);
    draw_processes(frame, panes[1], processes, state);
}

fn draw_llm_and_system(
    frame: &mut Frame,
    area: Rect,
    system: &SystemStats,
    llm: &LlmStats,
    state: &UiState,
    gpu_map: &GpuMapping,
) {
    let cols = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Percentage(65), Constraint::Percentage(35)])
        .split(area);

    draw_llm(frame, cols[0], llm, state, gpu_map);
    draw_system(frame, cols[1], system);
}

fn draw_bottom(frame: &mut Frame, area: Rect, state: &mut UiState, processes: &[ProcessStats]) {
    // Keep very narrow terminals useful instead of crushing both panes.
    if area.width < 100 {
        draw_history(frame, area, state, true);
        return;
    }

    let panes = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Percentage(52), Constraint::Percentage(48)])
        .split(area);

    draw_history(frame, panes[0], state, true);
    draw_processes(frame, panes[1], processes, state);
}

/// The footer status line. A reachable server whose `/metrics` failed must not
/// be reported offline just because the error text mentions the connection; a
/// truly unreachable server still is.
pub(super) fn footer_status(llm: &LlmStats, gpu: &GpuStats) -> String {
    if !llm.error.is_empty() {
        if llm.connected && !llm.metrics_available {
            metrics_unavailable_reason(&llm.error)
        } else {
            friendly_llm_error(&llm.error)
        }
    } else if !gpu.error.is_empty() {
        format!("GPU · {}", gpu.error)
    } else {
        "● all telemetry live".to_string()
    }
}

pub(super) fn draw_footer(
    frame: &mut Frame,
    area: Rect,
    llm: &LlmStats,
    gpu: &GpuStats,
    state: &UiState,
) {
    let drops = state.snapshot_drop_text();
    let status = match &drops {
        Some(drops) => format!("{drops} · {}", footer_status(llm, gpu)),
        None => footer_status(llm, gpu),
    };

    let status_color = if !llm.error.is_empty() || !gpu.error.is_empty() || drops.is_some() {
        YELLOW
    } else {
        ORK_GREEN
    };

    // A rule over one line of key hints.
    let block = Block::default()
        .borders(Borders::TOP)
        .border_style(Style::default().fg(BORDER));
    let inner = block.inner(area);
    frame.render_widget(block, area);

    let help = if state.process_search_open {
        format!(
            " SEARCH /{}▏  [enter] apply  [esc] clear ",
            fit_cell(&state.process_search_query, 30)
        )
    } else if inner.width >= 110 {
        " [q] quit  [h] help  [s] servers  [esc] settings  [-/+] refresh  [/] search  [dbl] pin "
            .to_string()
    } else {
        " [q] quit  [h] help  [esc] settings  [/] search  [dbl] pin ".to_string()
    };
    let help_width = help.chars().count() as u16;
    let help_line = if state.process_search_open {
        Line::from(Span::styled(help, Style::default().fg(LLM_ACCENT)))
    } else {
        key_hint_line(&help)
    };
    frame.render_widget(
        Paragraph::new(help_line),
        Rect::new(inner.x, inner.y, inner.width.min(help_width), 1),
    );

    if inner.width > help_width {
        frame.render_widget(
            Paragraph::new(status).style(
                Style::default()
                    .fg(status_color)
                    .add_modifier(Modifier::BOLD),
            ),
            Rect::new(
                inner.x.saturating_add(help_width),
                inner.y,
                inner.width.saturating_sub(help_width),
                1,
            ),
        );
    }
}

/// One chip per monitored server: state dot, position, label and a short
/// state or decode rate. Chips that do not fit collapse into `+N more`; the
/// selected server is highlighted. Only already-collected summary data is
/// shown, so a server without evidence reads `—`, never a guessed idle.
pub(super) fn server_strip_line(
    servers: &[ServerSummary],
    selected: &str,
    overflow_count: usize,
    width: usize,
) -> Line<'static> {
    let head = " SERVERS ";
    let mut spans = vec![Span::styled(
        head,
        Style::default().fg(MUTED).add_modifier(Modifier::BOLD),
    )];
    let mut used = head.chars().count();
    let tail_reserve = 24;
    for (index, server) in servers.iter().enumerate() {
        let (dot, state, color) = server_chip_state(server);
        let label = fit_cell(&server.label, 22);
        let chip_width = 1
            + 1
            + 1
            + (index + 1).to_string().len()
            + 1
            + label.chars().count()
            + 1
            + state.chars().count()
            + 2;
        let remaining = servers.len() - index;
        if used + chip_width + if remaining > 1 { tail_reserve } else { 0 } > width {
            let offline = servers[index..]
                .iter()
                .filter(|s| !s.connected && !s.reconnecting)
                .count();
            let mut more = format!(" +{remaining} more");
            if offline > 0 {
                more.push_str(&format!(" ({offline} offline)"));
            }
            spans.push(Span::styled(more, Style::default().fg(MUTED)));
            break;
        }
        let is_selected = server.key == selected;
        let bg = if is_selected {
            Style::default().bg(PROCESS_SELECTED_BG)
        } else {
            Style::default()
        };
        spans.push(Span::styled(" ", bg));
        spans.push(Span::styled(dot, bg.fg(color)));
        spans.push(Span::styled(format!(" {} ", index + 1), bg.fg(MUTED)));
        let label_style = if is_selected {
            bg.fg(WHITE).add_modifier(Modifier::BOLD)
        } else {
            bg.fg(WHITE)
        };
        spans.push(Span::styled(label, label_style));
        spans.push(Span::styled(format!(" {state} "), bg.fg(color)));
        spans.push(Span::styled("│", Style::default().fg(BORDER)));
        used += chip_width;
    }
    if overflow_count > 0 {
        spans.push(Span::styled(
            format!("  {overflow_count} over limit"),
            Style::default().fg(YELLOW),
        ));
    }
    Line::from(spans)
}

fn server_chip_state(server: &ServerSummary) -> (&'static str, String, ratatui::style::Color) {
    use crate::domain::ActivityPhase;
    if server.reconnecting {
        return ("●", "stale".to_string(), YELLOW);
    }
    if !server.connected {
        return ("○", "offline".to_string(), RED);
    }
    match server.phase {
        Some(ActivityPhase::Generating) => (
            "●",
            server
                .generation_tps
                .map(|tps| format!("{} t/s", compact_rate(tps)))
                .unwrap_or_else(|| "decoding".to_string()),
            ORK_GREEN,
        ),
        Some(ActivityPhase::Prefill) => ("●", "prefill".to_string(), LLM_ACCENT),
        Some(ActivityPhase::Idle) => ("●", "idle".to_string(), MUTED),
        Some(ActivityPhase::Unknown) | None => ("●", "—".to_string(), MUTED),
        Some(_) => ("●", "busy".to_string(), ORK_GREEN),
    }
}

/// Splits a `[key] action` hint string into spans: each key as a bold chip
/// and the action text muted. The text (and so
/// its width) is unchanged.
fn key_hint_line(text: &str) -> Line<'static> {
    let mut spans = Vec::new();
    let mut rest = text;
    while let Some(open) = rest.find('[') {
        let Some(close) = rest[open..].find(']').map(|i| open + i) else {
            break;
        };
        if open > 0 {
            spans.push(Span::styled(
                rest[..open].to_string(),
                Style::default().fg(MUTED),
            ));
        }
        // The brackets become a key chip of the same width.
        spans.push(Span::styled(
            format!(" {} ", &rest[open + 1..close]),
            Style::default()
                .fg(WHITE)
                .bg(BORDER)
                .add_modifier(Modifier::BOLD),
        ));
        rest = &rest[close + 1..];
    }
    if !rest.is_empty() {
        spans.push(Span::styled(rest.to_string(), Style::default().fg(MUTED)));
    }
    Line::from(spans)
}

pub fn refresh_controls(area: Rect) -> Option<RefreshControls> {
    if area.height < BAR_ROWS || area.width < REFRESH_CONTROL_WIDTH + 6 {
        return None;
    }

    // The header line is the area's first row and runs to its right edge
    // (no side border); one cell stays free at the edge.
    let inner_right = area.x + area.width.saturating_sub(1);
    let start_x = inner_right.saturating_sub(REFRESH_CONTROL_WIDTH);
    let y = area.y;

    Some(RefreshControls {
        minus: Rect::new(start_x + 1, y, 5, 1),
        plus: Rect::new(start_x + 17, y, 5, 1),
    })
}

pub fn rect_contains(rect: Rect, x: u16, y: u16) -> bool {
    x >= rect.x
        && x < rect.x.saturating_add(rect.width)
        && y >= rect.y
        && y < rect.y.saturating_add(rect.height)
}
