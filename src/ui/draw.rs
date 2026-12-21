//! The dashboard layout shell: the full, compact and too-small draw paths
//! plus the header, LLM/system, bottom and footer panels.

use ratatui::{
    layout::{Constraint, Direction, Layout, Rect},
    style::{Modifier, Style},
    text::{Line, Span},
    widgets::{Block, Borders, Paragraph},
    Frame,
};

use super::gpu_table::{
    draw_gpu_table, draw_remote_gpu_table, gpu_table_height, remote_gpu_table_height,
};
use super::llm::llm_link_age_text;
use super::widgets::{compact_rate, panel_block};
use super::{
    button_span, compact_endpoint, draw_gpu, draw_help_popup, draw_history, draw_llm,
    draw_processes, draw_server_selector, draw_settings_popup, draw_system, fit_cell,
    friendly_llm_error, llm_link_status, load_average_text, metrics_unavailable_reason,
    system_panel_height, GpuMapping, GpuStats, LlmStats, ProcessStats, ServerSummary, SystemStats,
    UiState, BG_BLACK, BORDER, CYAN, LLM_ACCENT, MUTED, ORK_GREEN, PROCESS_SELECTED_BG, RED, WHITE,
    YELLOW,
};

/// Narrowest SYSTEM column in the LLM/SYSTEM row.
const SYSTEM_MIN_WIDTH: u16 = 48;
/// GPU panel: four reading rows inside the frame.
const GPU_PANEL_HEIGHT: u16 = 6;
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

    // Mockup A at every width: GPU on top, LLM INFERENCE beside SYSTEM,
    // HISTORY beside PROCESSES.
    let table_height = gpu_table_height(state.gpu_fleet.len());
    let remote_height = remote_gpu_table_height(state.remote_gpu());
    let middle_height = llm_height.max(system_height);
    let gpu_height = GPU_PANEL_HEIGHT;
    let header_height = header_rows(servers);
    let history_required = header_height + gpu_height + middle_height + 5 + BAR_ROWS;
    let show_history = area.height >= history_required;
    // The GPU tables only take rows the history pane can spare. The selected
    // server's remote GPUs come first: they describe the box doing the work.
    let remote_height = if area.height >= history_required + remote_height {
        remote_height
    } else {
        0
    };
    let table_height = if area.height >= history_required + remote_height + table_height {
        table_height
    } else {
        0
    };

    let rows = if show_history {
        Layout::default()
            .direction(Direction::Vertical)
            .constraints([
                Constraint::Length(header_height),
                Constraint::Length(remote_height),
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
                Constraint::Length(remote_height),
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
    if rows[1].height > 0 {
        if let Some(remote) = state.remote_gpu() {
            draw_remote_gpu_table(frame, rows[1], remote, state);
        }
    }
    draw_fleet_table(frame, rows[2], gpu, gpu_map, state);
    draw_gpu(frame, rows[3], gpu, gpu_map, Some(&state.gpu_history));
    draw_llm_and_system(frame, rows[4], system, llm, state, gpu_map);

    if show_history {
        draw_bottom(frame, rows[5], state, &system.processes);
    }
    draw_footer(frame, rows[6], llm, gpu, state);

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

        // Mockup A: `◆ OrsikTop  ● llama.cpp  127.0.0.1:8080  model`. The dot
        // carries the link state; the request phase lives in the LLM panel.
        let online = llm.connected && !llm.reconnecting;
        let (dot, who) = if online {
            let backend = llm.backend.label();
            ("● ", if backend == "—" { status } else { backend })
        } else {
            (if llm.reconnecting { "● " } else { "○ " }, status)
        };
        let mut spans = vec![
            Span::styled(
                " ◆ OrsikTop ",
                Style::default()
                    .fg(BG_BLACK)
                    .bg(LLM_ACCENT)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::raw("  "),
            Span::styled(dot, Style::default().fg(status_color)),
            Span::styled(
                who,
                if online {
                    Style::default().fg(WHITE).add_modifier(Modifier::BOLD)
                } else {
                    status_style
                },
            ),
            Span::raw("  "),
        ];
        spans.push(Span::styled(endpoint, Style::default().fg(MUTED)));
        if llm.connected && !llm.model.is_empty() {
            let model_width = (left_width as usize / 3).clamp(12, 40);
            spans.push(Span::raw("  "));
            spans.push(Span::styled(
                fit_cell(&llm.model, model_width),
                Style::default().fg(WHITE),
            ));
        }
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

        // `up 00:12:41  refresh` sits right-aligned before the controls when
        // the line still has room for it.
        let uptime = online.then(|| llm_link_age_text(state));
        let right = match &uptime {
            Some(up) => format!("up {up}   refresh "),
            None => "refresh ".to_string(),
        };
        let right_width = right.chars().count() as u16;
        let spans_width = Line::from(spans.clone()).width() as u16;
        let left_width = if controls.is_some() && spans_width + right_width + 2 <= left_width {
            frame.render_widget(
                Paragraph::new(Line::from(Span::styled(right, Style::default().fg(MUTED))))
                    .alignment(ratatui::layout::Alignment::Right),
                Rect::new(inner.x, inner.y, left_width, 1),
            );
            left_width - right_width
        } else {
            left_width
        };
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
                Span::raw("  "),
                button_span(" - "),
                Span::styled(
                    format!("   {:>4} ms   ", refresh_ms),
                    Style::default().fg(WHITE),
                ),
                button_span(" + "),
            ])),
            Rect::new(start_x, inner.y, REFRESH_CONTROL_WIDTH, 1),
        );
    }
}

fn draw_llm_and_system(
    frame: &mut Frame,
    area: Rect,
    system: &SystemStats,
    llm: &LlmStats,
    state: &UiState,
    gpu_map: &GpuMapping,
) {
    // SYSTEM keeps at least the width its per-core list needs (24 threads in
    // four columns), so mid-size terminals do not fall back to the heatmap.
    let system_width = (area.width * 35 / 100)
        .max(SYSTEM_MIN_WIDTH)
        .min(area.width / 2);
    let cols = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Min(0), Constraint::Length(system_width)])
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
            // Right-aligned with one cell to the edge (mockup A).
            Paragraph::new(format!("{status} "))
                .style(
                    Style::default()
                        .fg(status_color)
                        .add_modifier(Modifier::BOLD),
                )
                .alignment(ratatui::layout::Alignment::Right),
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
    // Offline servers other than the selected one collapse into one
    // `○ N offline` chip at the end, so a dead endpoint does not take the
    // strip's first place. Chips keep their selector numbers.
    let is_offline = |server: &ServerSummary| !server.connected && !server.reconnecting;
    let collapsed = servers
        .iter()
        .filter(|server| is_offline(server) && server.key != selected)
        .count();
    let shown: Vec<(usize, &ServerSummary)> = servers
        .iter()
        .enumerate()
        .filter(|(_, server)| !is_offline(server) || server.key == selected)
        .collect();
    let mut truncated = false;
    for (position, &(index, server)) in shown.iter().enumerate() {
        let (dot, state, color) = server_chip_state(server);
        let label = fit_cell(&server.label, 22);
        // VRAM of the box the server runs on, when a GPU source covers it.
        let vram = server
            .host_gpu
            .filter(|_| !is_offline(server))
            .map(|load| crate::remote_gpu::vram_text(&load));
        let chip_width = 1
            + 1
            + 1
            + (index + 1).to_string().len()
            + 1
            + label.chars().count()
            + 1
            + state.chars().count()
            + 2
            + vram.as_ref().map_or(0, |text| text.chars().count() + 1);
        let remaining = shown.len() - position;
        let reserve = remaining > 1 || collapsed > 0;
        if used + chip_width + if reserve { tail_reserve } else { 0 } > width {
            let offline = shown[position..]
                .iter()
                .filter(|(_, s)| is_offline(s))
                .count()
                + collapsed;
            let mut more = format!(" +{} more", remaining + collapsed);
            if offline > 0 {
                more.push_str(&format!(" ({offline} offline)"));
            }
            spans.push(Span::styled(more, Style::default().fg(MUTED)));
            truncated = true;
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
        if let Some(vram) = vram {
            spans.push(Span::styled(format!("{vram} "), bg.fg(MUTED)));
        }
        spans.push(Span::styled("│", Style::default().fg(BORDER)));
        used += chip_width;
    }
    if collapsed > 0 && !truncated {
        spans.push(Span::styled(" ○ ", Style::default().fg(RED)));
        spans.push(Span::styled(
            format!("{collapsed} offline "),
            Style::default().fg(MUTED),
        ));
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
