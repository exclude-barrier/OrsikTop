//! Multi-GPU overview table (mockup A, "GPUs · N detected").
//!
//! Shown above the dashboard when the host has two or more GPUs. One row per
//! GPU: utilization, VRAM and power meters, temperature and a short
//! utilization trend. The row the detail panel shows is marked `▸`; GPUs the
//! selected inference server is attributed to carry the `LLM` tag. A click
//! on a row switches the detail panel to that GPU. Single-GPU hosts never
//! see this panel; they keep the classic GPU panel only.
use ratatui::{
    layout::Rect,
    style::{Modifier, Style},
    text::{Line, Span},
    widgets::Paragraph,
    Frame,
};

use super::gpu_panel::{gpu_in_mapping, temperature_color};
use super::history::trend_lines_scaled;
use super::widgets::{fine_bar_spans, fit_cell, label_span, panel_block, percent};
use super::{UiState, CYAN, GPU_ACCENT, MUTED, PROCESS_SELECTED_BG, WHITE, YELLOW};
use crate::domain::{GpuMapping, GpuSelector, GpuStats};
use crate::remote_gpu::RemoteGpuHost;

/// Most GPU rows drawn; larger fleets show the first ones and say so.
pub(super) const MAX_TABLE_ROWS: usize = 8;

/// Width of the name column.
const NAME_WIDTH: usize = 18;
/// Cells outside the meters: marker+index (5), name, LLM tag (4),
/// `UTIL ` + ` 100%` (10), `  VRAM ` + ` 21.7/24.0 GiB` (21).
const FIXED_WIDTH: usize = 5 + NAME_WIDTH + 4 + 10 + 21;
/// `  PWR ` + ` 335W` + `  66°C` around the power meter.
const POWER_TEXT_WIDTH: usize = 6 + 6 + 7;

/// Rows the table panel needs for `count` GPUs (borders included), or 0 when
/// the table is not shown (fewer than two GPUs).
pub(super) fn gpu_table_height(count: usize) -> u16 {
    if count < 2 {
        0
    } else {
        count.min(MAX_TABLE_ROWS) as u16 + 2
    }
}

/// Column widths for one table row at a given inner width.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct TableColumns {
    pub util: usize,
    pub vram: usize,
    /// Power meter width; `None` drops the power and temperature columns.
    pub power: Option<usize>,
    /// Trend width; 0 drops the trend.
    pub trend: usize,
}

/// Distribute `width` over the meters: utilization and VRAM first, then
/// power/temperature, then the trend, then wider meters (mockup A widths:
/// 22/22/12 cells, a ~20 cell trend).
pub(super) fn table_columns(width: usize) -> TableColumns {
    let mut rem = width.saturating_sub(FIXED_WIDTH);
    let base = (rem / 2).min(6);
    let mut cols = TableColumns {
        util: base,
        vram: base,
        power: None,
        trend: 0,
    };
    rem -= base * 2;
    if rem >= POWER_TEXT_WIDTH + 6 {
        cols.power = Some(6);
        rem -= POWER_TEXT_WIDTH + 6;
    }
    let grow = (rem / 2).min(10);
    cols.util += grow;
    cols.vram += grow;
    rem -= grow * 2;
    if cols.power.is_some() && rem >= 12 {
        cols.trend = (rem - 2).min(20);
        rem -= cols.trend + 2;
    }
    let grow = (rem / 2).min(6);
    cols.util += grow;
    cols.vram += grow;
    rem -= grow * 2;
    if let Some(power) = cols.power.as_mut() {
        *power += rem.min(6);
    }
    cols
}

/// The selector that pins the detail panel to `gpu`: BDF first, then UUID,
/// then the vendor index. `None` when the row has no identity at all.
pub(super) fn selector_for(gpu: &GpuStats) -> Option<GpuSelector> {
    if let Some(bdf) = gpu.device.pci_bdf.as_deref().filter(|v| !v.is_empty()) {
        return Some(GpuSelector::PciBusId(bdf.to_string()));
    }
    if let Some(uuid) = gpu.device.uuid.as_deref().filter(|v| !v.is_empty()) {
        return Some(GpuSelector::Uuid(uuid.to_string()));
    }
    gpu.available.then_some(GpuSelector::Index(gpu.index))
}

/// True when `row` is the GPU the detail panel currently shows.
pub(super) fn is_detail_gpu(row: &GpuStats, detail: &GpuStats) -> bool {
    let key = row.device.key();
    !key.is_empty() && key == detail.device.key()
}

/// Model name without brand fillers, so the model number fits the column:
/// `NVIDIA GeForce RTX 4090` → `NVIDIA RTX 4090`, `AMD Radeon RX 7900 XTX` →
/// `AMD RX 7900 XTX` (mockup A).
pub(super) fn short_gpu_name(name: &str) -> String {
    let short = name
        .split_whitespace()
        .filter(|word| !matches!(*word, "GeForce" | "Radeon" | "(TM)" | "(R)"))
        .collect::<Vec<_>>()
        .join(" ");
    if short.is_empty() {
        "GPU".to_string()
    } else {
        short
    }
}

/// One table row as a line. `position` is the row's place in the fleet.
pub(super) fn gpu_row_line(
    position: usize,
    row: &GpuStats,
    selected: bool,
    llm: bool,
    cols: TableColumns,
) -> Line<'static> {
    let name_style = if selected {
        Style::default().fg(WHITE).add_modifier(Modifier::BOLD)
    } else {
        Style::default().fg(WHITE)
    };
    let name = short_gpu_name(&row.name);
    let mut spans = vec![
        Span::styled(
            if selected { " ▸" } else { "  " },
            Style::default().fg(GPU_ACCENT).add_modifier(Modifier::BOLD),
        ),
        Span::styled(format!("{position:>2} "), Style::default().fg(MUTED)),
        Span::styled(
            format!(
                "{:<width$}",
                fit_cell(&name, NAME_WIDTH - 1),
                width = NAME_WIDTH
            ),
            name_style,
        ),
        Span::styled(
            if llm { "LLM " } else { "    " },
            Style::default().fg(CYAN).add_modifier(Modifier::BOLD),
        ),
        label_span("UTIL "),
    ];

    let vram_pct = match (row.memory_used_mib, row.memory_total_mib) {
        (Some(used), Some(total)) if total > 0.0 => Some(percent(used, total)),
        _ => None,
    };
    let util = row.utilization.filter(|_| row.available);
    spans.extend(fine_bar_spans(
        "GPU",
        util.unwrap_or(0.0),
        cols.util,
        GPU_ACCENT,
    ));
    spans.push(match util {
        Some(value) => Span::styled(
            format!(" {value:>3.0}%"),
            Style::default().fg(WHITE).add_modifier(Modifier::BOLD),
        ),
        None => Span::styled("    —", Style::default().fg(MUTED)),
    });
    spans.push(label_span("  VRAM "));
    let vram = vram_pct.filter(|_| row.available);
    spans.extend(fine_bar_spans(
        "VRAM",
        vram.unwrap_or(0.0),
        cols.vram,
        GPU_ACCENT,
    ));

    // A GPU without any reading gets one explanatory note instead of a row
    // of dashes (e.g. Intel Arc: the driver exposes no busy/VRAM counters).
    let no_metrics = row.utilization.is_none()
        && vram.is_none()
        && row.power_w.is_none()
        && row.temperature_c.is_none();
    if !row.available || no_metrics {
        let note = if !row.available && !row.error.is_empty() {
            row.error.clone()
        } else {
            "no telemetry (driver lacks metrics)".to_string()
        };
        spans.push(Span::styled(
            format!(" {}", fit_cell(&note, 48)),
            Style::default().fg(YELLOW),
        ));
        return Line::from(spans);
    }

    let vram_text = match (row.memory_used_mib, row.memory_total_mib) {
        (Some(used), Some(total)) => {
            format!("{:.1}/{:.1} GiB", used / 1024.0, total / 1024.0)
        }
        _ => "—".to_string(),
    };
    spans.push(Span::styled(
        format!(" {vram_text:>13}"),
        Style::default().fg(WHITE).add_modifier(Modifier::BOLD),
    ));

    if let Some(power_width) = cols.power {
        spans.push(label_span("  PWR "));
        let power_pct = match (row.power_w, row.power_limit_w) {
            (Some(power), Some(limit)) if limit > 0.0 => Some(percent(power, limit)),
            _ => None,
        };
        spans.extend(fine_bar_spans(
            "PWR",
            power_pct.unwrap_or(0.0),
            power_width,
            GPU_ACCENT,
        ));
        spans.push(Span::styled(
            match row.power_w {
                Some(power) => format!(" {:>4}W", format!("{power:.0}")),
                None => "     —".to_string(),
            },
            Style::default().fg(WHITE),
        ));
        spans.push(match row.temperature_c {
            Some(celsius) => Span::styled(
                format!("  {:>3}°C", format!("{celsius:.0}")),
                Style::default().fg(temperature_color(celsius)),
            ),
            None => Span::styled("      —", Style::default().fg(MUTED)),
        });
    }
    Line::from(spans)
}

/// Draw the table into `area` and return the clickable row areas with the
/// selector each one pins.
pub(super) fn draw_gpu_table(
    frame: &mut Frame,
    area: Rect,
    gpus: &[GpuStats],
    detail: &GpuStats,
    gpu_map: &GpuMapping,
    state: &UiState,
) -> Vec<(Rect, GpuSelector)> {
    let shown = gpus.len().min(MAX_TABLE_ROWS);
    let mut title = vec![
        Span::styled(" GPUs ", Style::default().fg(GPU_ACCENT)),
        Span::styled(
            if shown < gpus.len() {
                format!("· {} detected, {shown} shown · ", gpus.len())
            } else {
                format!("· {} detected · ", gpus.len())
            },
            Style::default().fg(MUTED).remove_modifier(Modifier::BOLD),
        ),
    ];
    title.push(Span::styled("LLM", Style::default().fg(CYAN)));
    title.push(Span::styled(
        " = used by selected server ",
        Style::default().fg(MUTED).remove_modifier(Modifier::BOLD),
    ));
    let block = panel_block(Line::from(title), GPU_ACCENT).title(
        Line::from(Span::styled(
            " click: details ",
            Style::default().fg(MUTED).remove_modifier(Modifier::BOLD),
        ))
        .right_aligned(),
    );
    let inner = block.inner(area);
    frame.render_widget(block, area);
    if inner.width < 30 || inner.height == 0 {
        return Vec::new();
    }

    let cols = table_columns(inner.width as usize);
    let mut hits = Vec::new();
    for (position, row) in gpus.iter().take(shown).enumerate() {
        if position as u16 >= inner.height {
            break;
        }
        let rect = Rect::new(inner.x, inner.y + position as u16, inner.width, 1);
        let selected = is_detail_gpu(row, detail);
        let line = gpu_row_line(position, row, selected, gpu_in_mapping(row, gpu_map), cols);
        let line_width = line.width() as u16;
        let mut paragraph = Paragraph::new(line);
        if selected {
            paragraph = paragraph.style(Style::default().bg(PROCESS_SELECTED_BG));
        }
        frame.render_widget(paragraph, rect);

        if cols.trend > 0 && row.available {
            if let Some(history) = state.gpu_fleet_history.get(row.device.key()) {
                let x = inner.x + line_width + 2;
                if x + cols.trend as u16 <= inner.x + inner.width {
                    let trend = Rect::new(x, rect.y, cols.trend as u16, 1);
                    frame.render_widget(
                        Paragraph::new(trend_lines_scaled(
                            history, cols.trend, 1, GPU_ACCENT, 100.0,
                        )),
                        trend,
                    );
                }
            }
        }
        if let Some(selector) = selector_for(row) {
            hits.push((rect, selector));
        }
    }
    hits
}

/// Rows the REMOTE GPUs panel needs (borders included), or 0 when the
/// selected server has no remote GPU source. A failed source keeps one row
/// for its error, so a broken SSH login is visible instead of silent.
pub(super) fn remote_gpu_table_height(remote: Option<&RemoteGpuHost>) -> u16 {
    match remote {
        Some(host) => host.gpus.len().clamp(1, MAX_TABLE_ROWS) as u16 + 2,
        None => 0,
    }
}

/// Draw the GPUs of the selected server's remote host, read from its GPU
/// source. Same row layout as the local table; rows are not clickable (the
/// detail panel stays on this machine's GPU).
pub(super) fn draw_remote_gpu_table(
    frame: &mut Frame,
    area: Rect,
    remote: &RemoteGpuHost,
    state: &UiState,
) {
    let shown = remote.gpus.len().min(MAX_TABLE_ROWS);
    let count = if remote.gpus.is_empty() {
        String::new()
    } else if shown < remote.gpus.len() {
        format!("· {} GPUs, {shown} shown ", remote.gpus.len())
    } else {
        format!(
            "· {} GPU{} ",
            remote.gpus.len(),
            if shown == 1 { "" } else { "s" }
        )
    };
    let title = vec![
        Span::styled(" REMOTE GPUs ", Style::default().fg(GPU_ACCENT)),
        Span::styled(
            format!("· {} {count}", fit_cell(&remote.host, 40)),
            Style::default().fg(WHITE).remove_modifier(Modifier::BOLD),
        ),
    ];
    let block = panel_block(Line::from(title), GPU_ACCENT).title(
        Line::from(Span::styled(
            format!(" via {} ", remote.via),
            Style::default().fg(MUTED).remove_modifier(Modifier::BOLD),
        ))
        .right_aligned(),
    );
    let inner = block.inner(area);
    frame.render_widget(block, area);
    if inner.width < 30 || inner.height == 0 {
        return;
    }
    if remote.gpus.is_empty() {
        let note = if remote.error.is_empty() {
            "waiting for data…".to_string()
        } else {
            remote.error.clone()
        };
        let line = Line::from(vec![
            Span::styled(
                format!("  {} ", fit_cell(&remote.label, 32)),
                Style::default().fg(MUTED),
            ),
            Span::styled(
                fit_cell(&note, (inner.width as usize).saturating_sub(36)),
                Style::default().fg(YELLOW),
            ),
        ]);
        frame.render_widget(
            Paragraph::new(line),
            Rect::new(inner.x, inner.y, inner.width, 1),
        );
        return;
    }

    let cols = table_columns(inner.width as usize);
    for (position, row) in remote.gpus.iter().take(shown).enumerate() {
        if position as u16 >= inner.height {
            break;
        }
        let rect = Rect::new(inner.x, inner.y + position as u16, inner.width, 1);
        let line = gpu_row_line(row.index as usize, row, false, false, cols);
        let line_width = line.width() as u16;
        frame.render_widget(Paragraph::new(line), rect);
        if cols.trend > 0 {
            let key = super::state_shell::remote_history_key(&remote.key, row);
            if let Some(history) = state.remote_gpu_history.get(&key) {
                let x = inner.x + line_width + 2;
                if x + cols.trend as u16 <= inner.x + inner.width {
                    frame.render_widget(
                        Paragraph::new(trend_lines_scaled(
                            history, cols.trend, 1, GPU_ACCENT, 100.0,
                        )),
                        Rect::new(x, rect.y, cols.trend as u16, 1),
                    );
                }
            }
        }
    }
}
