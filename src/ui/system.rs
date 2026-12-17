//! Extracted from the former monolithic `ui.rs`. Behavior-preserving split.
use ratatui::{
    layout::Rect,
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::Paragraph,
    Frame,
};

use super::gpu_panel::temperature_color;

use super::widgets::panel_block;
use super::widgets::{
    bytes_to_gib, clamp_percent, compact_cpu_model, display_width, interpolate_stops, label_span,
    meter_line, percent, truncate_title, unavailable_meter_line, value_span,
};
use super::{BAR_EMPTY, MUTED, ORANGE, RED, SYS_ACCENT, WHITE, YELLOW};
use crate::cpu::{CpuCoreKind, CpuPhysicalCore, CpuTopology};
use crate::domain::SystemStats;

/// The `1 / 5 / 15` load-average row. All three come from one `/proc/loadavg`
/// read, so they are either all known or all unknown; an unknown read renders
/// `—` rather than three fake zeros.
pub(super) fn load_average_text(system: &SystemStats) -> String {
    match (system.load_one, system.load_five, system.load_fifteen) {
        (Some(one), Some(five), Some(fifteen)) => {
            format!("{one:.2} / {five:.2} / {fifteen:.2}")
        }
        _ => "—".to_string(),
    }
}

pub(super) fn system_panel_height(system: &SystemStats) -> u16 {
    if system.cpu_topology.is_hybrid() && !system.cpu_topology.physical_core_groups.is_empty() {
        let groups = &system.cpu_topology.physical_core_groups;
        let count = |kind: CpuCoreKind| groups.iter().filter(|core| core.kind == kind).count();
        let rows = count(CpuCoreKind::Performance)
            .max(count(CpuCoreKind::Efficiency))
            .max(1);
        return (rows as u16 + 10).max(13);
    }
    // Fixed rows (3 meters, load line, spacer) plus the core strip, a
    // second strip row for wide boxes and the busiest-threads line.
    12
}

/// Whether the SYSTEM panel renders the full view (fixed telemetry rows + the
/// per-core section: the P/E minibar on hybrid boxes, the per-core heatmap
/// otherwise) rather than the 4-line compact fallback. The width floor is what
/// the minibar columns need; the height floor is the minimum full-view content
/// (7 fixed rows + the minibar header + one core row). It must stay at or
/// below the smallest full-view allocation so short hybrid boxes — e.g. a
/// 4P+4E Core Ultra with `inner.height` 12 — still get the P/E minibar instead
/// of silently collapsing to the compact view.
pub(super) fn system_full_view(width: u16, height: u16) -> bool {
    width >= 35 && height >= 9
}

pub(super) fn draw_system(frame: &mut Frame, area: Rect, system: &SystemStats) {
    let block = panel_block(
        system_panel_title(&system.cpu_topology, area.width),
        SYS_ACCENT,
    );
    let inner = block.inner(area);
    frame.render_widget(block, area);

    if inner.width < 16 || inner.height == 0 {
        return;
    }

    let bar_width = inner.width.saturating_sub(16).max(8) as usize;

    // Same validity semantics as VRAM/POWER: an unavailable or zero total
    // means the RAM meter renders as unavailable ("—"), never a fabricated
    // 0.0 % / 0.0 GiB.
    let ram_pct = if system.memory_total_bytes > 0 {
        Some(percent(
            system.memory_used_bytes as f64,
            system.memory_total_bytes as f64,
        ))
    } else {
        None
    };
    let ram_meter = match ram_pct {
        Some(pct) => meter_line(
            "RAM",
            pct,
            bar_width,
            SYS_ACCENT,
            format!("{:>4.1}%", pct),
            vec![],
        ),
        None => unavailable_meter_line("RAM", bar_width, vec![]),
    };
    let ram_used_text = match ram_pct {
        Some(_) => format!("{:.1} GiB", bytes_to_gib(system.memory_used_bytes)),
        None => "—".to_string(),
    };
    let ram_total_text = match ram_pct {
        Some(_) => format!("{:.1} GiB", bytes_to_gib(system.memory_total_bytes)),
        None => "—".to_string(),
    };
    let ram_pair_text = match ram_pct {
        Some(_) => format!(
            "{:.1} / {:.1} GiB",
            bytes_to_gib(system.memory_used_bytes),
            bytes_to_gib(system.memory_total_bytes)
        ),
        None => "—".to_string(),
    };

    if !system_full_view(inner.width, inner.height) {
        let mut lines = vec![
            meter_line(
                "CPU",
                system.cpu_usage,
                bar_width,
                SYS_ACCENT,
                format!("{:>4.1}%", clamp_percent(system.cpu_usage)),
                vec![],
            ),
            ram_meter.clone(),
            Line::from(vec![
                label_span(" USED     "),
                value_span(&ram_used_text, WHITE),
            ]),
            Line::from(vec![
                label_span(" TOTAL    "),
                value_span(&ram_total_text, WHITE),
            ]),
        ];
        lines.truncate(inner.height as usize);
        frame.render_widget(Paragraph::new(lines), inner);
        return;
    }

    let frequency = system
        .cpu_frequency_mhz
        .filter(|value| value.is_finite() && *value > 0.0)
        .map(|value| format!("{:.2} GHz", value / 1000.0))
        .unwrap_or_else(|| "—".to_string());
    let temperature = system
        .cpu_temperature_c
        .filter(|value| value.is_finite())
        .map(|value| format!("{value:.0}°C"))
        .unwrap_or_else(|| "—".to_string());
    let temperature_tint = system
        .cpu_temperature_c
        .map(temperature_color)
        .unwrap_or(MUTED);
    let io_wait = system
        .io_wait_pct
        .filter(|value| value.is_finite())
        .map(|value| format!("{value:.1}%"))
        .unwrap_or_else(|| "—".to_string());
    let power = system
        .cpu_power_w
        .filter(|value| value.is_finite() && *value >= 0.0)
        .map(|value| format!("{value:.1} W"))
        .unwrap_or_else(|| "—".to_string());

    let busiest = system
        .per_cpu_usage
        .iter()
        .enumerate()
        .max_by(|(_, a), (_, b)| a.total_cmp(b))
        .map(|(index, _)| index);

    // Mockup A: three thin meters with their values to the right, one line of
    // load / power / temperature, then the per-core list.
    let meter_width = inner.width.saturating_sub(6 + 9 + 17).max(8) as usize;
    let swap_pct = if system.swap_total_bytes > 0 {
        Some(percent(
            system.swap_used_bytes as f64,
            system.swap_total_bytes as f64,
        ))
    } else {
        None
    };
    let swap_text = format!(
        "{:.1} / {:.1} GiB",
        bytes_to_gib(system.swap_used_bytes),
        bytes_to_gib(system.swap_total_bytes)
    );
    let mut lines = vec![
        meter_line(
            "CPU",
            system.cpu_usage,
            meter_width,
            SYS_ACCENT,
            format!("{:>4.1}%", clamp_percent(system.cpu_usage)),
            // WSL2 and most VMs have no live clock: leave the slot empty
            // rather than show a lone dash.
            if system
                .cpu_frequency_mhz
                .is_some_and(|value| value.is_finite() && value > 0.0)
            {
                vec![value_span(&frequency, MUTED)]
            } else {
                vec![]
            },
        ),
        match ram_pct {
            Some(pct) => meter_line(
                "RAM",
                pct,
                meter_width,
                SYS_ACCENT,
                format!("{:>4.1}%", pct),
                vec![value_span(&ram_pair_text, WHITE)],
            ),
            None => unavailable_meter_line("RAM", meter_width, vec![]),
        },
        match swap_pct {
            Some(pct) => meter_line(
                "SWAP",
                pct,
                meter_width,
                SYS_ACCENT,
                format!("{:>4.1}%", pct),
                vec![value_span(
                    &swap_text,
                    if system.swap_used_bytes > 0 {
                        YELLOW
                    } else {
                        MUTED
                    },
                )],
            ),
            None => unavailable_meter_line("SWAP", meter_width, vec![]),
        },
        load_line(system, &power, &temperature, temperature_tint, &io_wait),
        Line::from(""),
    ];
    // The LOAD row drops whole trailing `LABEL value` pairs (IOW first) rather
    // than running into the frame.
    if let Some(load) = lines.get_mut(3) {
        while load.width() > inner.width as usize && load.spans.len() > 2 {
            load.spans.truncate(load.spans.len() - 2);
        }
    }

    let core_rows = (inner.height as usize).saturating_sub(lines.len() + 1);
    if system.cpu_topology.is_hybrid() && !system.cpu_topology.physical_core_groups.is_empty() {
        lines.extend(physical_core_minibar_rows(
            &system.per_cpu_usage,
            &system.cpu_topology.online,
            &system.cpu_topology.physical_core_groups,
            inner.width,
        ));
    } else if let Some(strips) = core_strip_rows(
        &system.per_cpu_usage,
        &system.cpu_topology.core_kinds,
        &system.cpu_topology.online,
        inner.width,
    )
    .filter(|strips| strips.len() <= core_rows + 1)
    {
        lines.extend(strips);
    } else {
        // The heatmap encodes load as glyph and tint; name the steps.
        let legend = core_rows > 1;
        if legend {
            lines.push(core_heatmap_legend());
        }
        lines.extend(core_heatmap_rows(
            &system.per_cpu_usage,
            &system.cpu_topology.core_kinds,
            &system.cpu_topology.online,
            inner.width,
            busiest,
            system.cpu_topology.is_hybrid(),
            core_rows + usize::from(!legend),
        ));
    }

    lines.truncate(inner.height as usize);
    frame.render_widget(Paragraph::new(lines), inner);
}

/// `LOAD 1/5/15  POWER 118 W 58°C  IOW 0.4%`. A pair whose reading the host
/// does not provide (no RAPL under WSL2, no iowait on Windows) is left out
/// instead of printing a dash that the frame then cuts in half.
fn load_line(
    system: &SystemStats,
    power: &str,
    temperature: &str,
    temperature_tint: Color,
    io_wait: &str,
) -> Line<'static> {
    let mut spans = vec![
        label_span(" LOAD "),
        value_span(
            &load_average_text(system),
            if system.load_one.is_some() {
                WHITE
            } else {
                MUTED
            },
        ),
    ];
    let has_power = system
        .cpu_power_w
        .is_some_and(|w| w.is_finite() && w >= 0.0);
    let has_temp = system.cpu_temperature_c.is_some_and(f64::is_finite);
    if has_power {
        spans.push(label_span("  POWER "));
        spans.push(value_span(power, WHITE));
    }
    if has_temp {
        spans.push(label_span(if has_power { "  " } else { "  TEMP " }));
        spans.push(value_span(temperature, temperature_tint));
    }
    if system.io_wait_pct.is_some_and(f64::is_finite) {
        spans.push(label_span("  IOW "));
        spans.push(value_span(
            io_wait,
            if system.io_wait_pct.unwrap_or(0.0) >= 10.0 {
                YELLOW
            } else {
                MUTED
            },
        ));
    }
    Line::from(spans)
}

pub(super) fn system_panel_title(topology: &CpuTopology, width: u16) -> String {
    let model = compact_cpu_model(topology);
    let topology_text = if topology.is_hybrid() {
        let mut text = match (topology.performance_cores, topology.efficiency_cores) {
            (Some(p), Some(e)) => format!("{p}P+{e}E/{}T", topology.logical_cpus),
            _ => format!(
                "P{}T+E{}T",
                topology.performance_threads(),
                topology.efficiency_threads()
            ),
        };
        if let Some(low) = topology.low_power_cores.filter(|low| *low > 0) {
            text.push_str(&format!("+{low}L"));
        }
        text
    } else if let Some(cores) = topology.physical_cores {
        format!("{cores}C/{}T", topology.logical_cpus)
    } else if topology.logical_cpus > 0 {
        format!("{}T", topology.logical_cpus)
    } else {
        String::new()
    };

    let mut title = if topology_text.is_empty() {
        format!(" SYSTEM · {model} ")
    } else {
        format!(" SYSTEM · {model} · {topology_text} ")
    };

    let max_len = width.saturating_sub(2) as usize;
    if display_width(&title) > max_len && max_len > 4 {
        title = truncate_title(&title, max_len);
    }
    title
}

pub(super) fn physical_core_minibar_rows(
    usages: &[f64],
    online: &[bool],
    cores: &[CpuPhysicalCore],
    width: u16,
) -> Vec<Line<'static>> {
    let performance = cores
        .iter()
        .filter(|core| core.kind == CpuCoreKind::Performance)
        .collect::<Vec<_>>();
    let efficiency = cores
        .iter()
        .filter(|core| core.kind == CpuCoreKind::Efficiency)
        .collect::<Vec<_>>();

    if performance.is_empty() || efficiency.is_empty() || width < 30 {
        return Vec::new();
    }

    let rows = performance.len().max(efficiency.len());
    let mut lines = Vec::with_capacity(rows + 1);
    lines.push(Line::from(vec![
        Span::styled(
            " P-CORES",
            Style::default().fg(SYS_ACCENT).add_modifier(Modifier::BOLD),
        ),
        Span::raw("            "),
        Span::styled(
            "E-CORES",
            Style::default().fg(MUTED).add_modifier(Modifier::BOLD),
        ),
    ]));

    for row in 0..rows {
        let mut spans = Vec::new();

        if let Some(core) = performance.get(row) {
            let usage = physical_core_average(core, usages, online);
            let color = physical_core_color(usage, SYS_ACCENT);
            spans.push(Span::styled(
                format!(" P{row}  "),
                Style::default().fg(color).add_modifier(Modifier::BOLD),
            ));
            spans.extend(mini_core_bar_spans(usage, 4, color));
            spans.push(Span::styled(
                format!(" {:>3.0}%", clamp_percent(usage)),
                Style::default().fg(color),
            ));
        } else {
            spans.push(Span::raw("              "));
        }

        let current_width = spans.iter().map(Span::width).sum::<usize>();
        let e_column = 20usize;
        if current_width < e_column {
            spans.push(Span::raw(" ".repeat(e_column - current_width)));
        } else {
            spans.push(Span::raw("  "));
        }

        if let Some(core) = efficiency.get(row) {
            let usage = physical_core_average(core, usages, online);
            let color = physical_core_color(usage, E_CORE);
            spans.push(Span::styled(
                format!("E{row}  "),
                Style::default().fg(color).add_modifier(Modifier::BOLD),
            ));
            spans.extend(mini_core_bar_spans(usage, 3, color));
            spans.push(Span::styled(
                format!(" {:>3.0}%", clamp_percent(usage)),
                Style::default().fg(color),
            ));
        }

        lines.push(Line::from(spans));
    }

    lines
}

pub(super) fn physical_core_average(
    core: &CpuPhysicalCore,
    usages: &[f64],
    online: &[bool],
) -> f64 {
    let mut sum = 0.0;
    let mut count = 0usize;
    for &cpu in &core.logical_cpus {
        // Skip offline SMT siblings: their usage slot is a placeholder 0.0 and
        // would otherwise halve the core's average.
        if !online.get(cpu).copied().unwrap_or(true) {
            continue;
        }
        if let Some(usage) = usages.get(cpu).copied() {
            sum += usage;
            count += 1;
        }
    }
    if count == 0 {
        0.0
    } else {
        clamp_percent(sum / count as f64)
    }
}

pub(super) fn physical_core_color(usage: f64, base: Color) -> Color {
    // Keep the P/E identity color at normal load, then smoothly heat up as a
    // physical core approaches saturation: base -> yellow -> orange -> red.
    interpolate_stops(
        usage,
        &[
            (0.0, base),
            (55.0, base),
            (80.0, YELLOW),
            (92.0, ORANGE),
            (100.0, RED),
        ],
    )
}

pub(super) fn mini_core_bar_spans(percent: f64, width: usize, color: Color) -> Vec<Span<'static>> {
    let percent = clamp_percent(percent);
    let scaled = percent / 100.0 * width as f64;
    let (full, half) = if percent < 5.0 {
        (0usize, false)
    } else if scaled < 0.5 {
        (0usize, true)
    } else {
        (scaled.ceil().min(width as f64) as usize, false)
    };

    let mut spans = Vec::with_capacity(width);
    for cell in 0..width {
        if cell < full {
            spans.push(Span::styled("━", Style::default().fg(color)));
        } else if cell == full && half {
            spans.push(Span::styled("╸", Style::default().fg(color)));
        } else {
            spans.push(Span::styled("━", Style::default().fg(BAR_EMPTY)));
        }
    }
    spans
}

/// Variant 1 core view: one thin strip of threads per core kind (P, E, or a
/// single strip when the box does not report kinds) with the thread range,
/// then a line naming the busiest threads. Each thread is one `█` cell tinted
/// by load (`core_usage_color`); an offline thread is a `—` hole. Long
/// strips wrap. Returns `None` when not even a short strip fits; the caller
/// then falls back to the denser heatmap.
pub(super) fn core_strip_rows(
    usages: &[f64],
    kinds: &[CpuCoreKind],
    online: &[bool],
    width: u16,
) -> Option<Vec<Line<'static>>> {
    if usages.is_empty() {
        return None;
    }
    const PREFIX: &str = " CORES  ";
    let digits = usages.len().saturating_sub(1).to_string().len().max(2);
    let split = kinds
        .iter()
        .any(|kind| matches!(kind, CpuCoreKind::Efficiency | CpuCoreKind::LowPower));
    let kind_of = |index: usize| kinds.get(index).copied().unwrap_or_default();
    let mut groups: Vec<(&'static str, Vec<usize>)> = Vec::new();
    if split {
        for (label, wanted) in [
            ("P ", CpuCoreKind::Performance),
            ("E ", CpuCoreKind::Efficiency),
            ("L ", CpuCoreKind::LowPower),
            ("? ", CpuCoreKind::Unknown),
        ] {
            let members: Vec<usize> = (0..usages.len())
                .filter(|index| kind_of(*index) == wanted)
                .collect();
            if !members.is_empty() {
                groups.push((label, members));
            }
        }
    } else {
        groups.push(("", (0..usages.len()).collect()));
    }
    let label_width = if split { 2 } else { 0 };
    // ` 00–15`: a space, two thread numbers and the dash.
    let suffix_width = 2 * digits + 2;
    let cells_per_row = (width as usize).saturating_sub(PREFIX.len() + label_width + suffix_width);
    if cells_per_row < 4 {
        return None;
    }

    let mut lines = Vec::new();
    for (label, members) in &groups {
        for (chunk_index, chunk) in members.chunks(cells_per_row).enumerate() {
            let lead = if lines.is_empty() {
                label_span(PREFIX)
            } else {
                Span::raw(" ".repeat(PREFIX.len()))
            };
            let mut spans = vec![lead];
            if split {
                let text = if chunk_index == 0 { *label } else { "  " };
                spans.push(Span::styled(text, Style::default().fg(MUTED)));
            }
            for &index in chunk {
                let usage = usages[index];
                if online.get(index).copied().unwrap_or(true) {
                    spans.push(Span::styled(
                        "█",
                        Style::default().fg(core_usage_color(usage)),
                    ));
                } else {
                    spans.push(Span::styled("—", Style::default().fg(MUTED)));
                }
            }
            let (first, last) = (chunk[0], chunk[chunk.len() - 1]);
            // The range only names a strip whose threads are consecutive.
            if last - first + 1 == chunk.len() {
                spans.push(Span::styled(
                    format!(" {first:0digits$}–{last:0digits$}"),
                    Style::default().fg(super::DIM_TEXT),
                ));
            }
            lines.push(Line::from(spans));
        }
    }

    // `busiest  02 41%  07 12%  01 2%`: the three busiest online threads.
    let mut ranked: Vec<(usize, f64)> = usages
        .iter()
        .copied()
        .enumerate()
        .filter(|(index, usage)| usage.is_finite() && online.get(*index).copied().unwrap_or(true))
        .collect();
    ranked.sort_by(|a, b| b.1.total_cmp(&a.1).then(a.0.cmp(&b.0)));
    if !ranked.is_empty() {
        let mut spans = vec![
            Span::raw(" ".repeat(PREFIX.len())),
            Span::styled("busiest", Style::default().fg(MUTED)),
        ];
        for (index, usage) in ranked.into_iter().take(3) {
            spans.push(Span::styled(
                format!("  {index:0digits$}"),
                Style::default().fg(WHITE),
            ));
            spans.push(Span::styled(
                format!(" {:.0}%", clamp_percent(usage)),
                Style::default().fg(MUTED),
            ));
        }
        let mut line = Line::from(spans);
        while line.width() > width as usize && line.spans.len() > 4 {
            line.spans.truncate(line.spans.len() - 2);
        }
        lines.push(line);
    }
    Some(lines)
}

pub(super) fn core_heatmap_rows(
    usages: &[f64],
    kinds: &[CpuCoreKind],
    online: &[bool],
    width: u16,
    busiest: Option<usize>,
    show_kind: bool,
    max_rows: usize,
) -> Vec<Line<'static>> {
    if usages.is_empty() || max_rows == 0 {
        return vec![Line::from(vec![
            label_span(" CORES "),
            value_span("—", MUTED),
        ])];
    }

    let digits = usages.len().saturating_sub(1).to_string().len().max(2);
    let cell_width = digits + usize::from(show_kind) + 2;
    let max_cols = (width.saturating_sub(2) as usize / cell_width).max(1);
    let preferred_cols = 6.min(max_cols);
    let cols_for_row_limit = usages.len().div_ceil(max_rows);
    let cols = preferred_cols.max(cols_for_row_limit);

    if cols <= max_cols {
        let row_count = usages.len().div_ceil(cols).min(max_rows);
        return (0..row_count)
            .map(|row| {
                core_heatmap_numbered_line(
                    usages,
                    kinds,
                    online,
                    row * cols,
                    ((row + 1) * cols).min(usages.len()),
                    busiest,
                    show_kind,
                    digits,
                )
            })
            .collect();
    }

    compact_core_heatmap_rows(usages, online, busiest, max_rows, digits)
}

// A rendering helper with explicit layout parameters; grouping them into a
// struct would not read better.
#[allow(clippy::too_many_arguments)]
pub(super) fn core_heatmap_numbered_line(
    usages: &[f64],
    kinds: &[CpuCoreKind],
    online: &[bool],
    start: usize,
    end: usize,
    busiest: Option<usize>,
    show_kind: bool,
    digits: usize,
) -> Line<'static> {
    let mut spans = vec![Span::raw(" ")];

    for (index, usage) in usages.iter().copied().enumerate().take(end).skip(start) {
        if index > start {
            spans.push(Span::raw(" "));
        }

        let kind = kinds.get(index).copied().unwrap_or_default();
        let suffix = if show_kind {
            match kind {
                CpuCoreKind::Performance => "P",
                CpuCoreKind::Efficiency => "E",
                CpuCoreKind::LowPower => "L",
                CpuCoreKind::Unknown => "?",
            }
        } else {
            ""
        };
        // An offline hole is not an idle 0% core: show a muted dash.
        if !online.get(index).copied().unwrap_or(true) {
            spans.push(Span::styled(
                format!("{index:0digits$}{suffix}"),
                Style::default().fg(MUTED),
            ));
            spans.push(Span::styled(
                "\u{2014}".to_string(),
                Style::default().fg(MUTED),
            ));
            continue;
        }
        let mut label_style = Style::default().fg(MUTED);
        let mut heat_style = Style::default().fg(core_usage_color(usage));
        if busiest == Some(index) {
            label_style = label_style.add_modifier(Modifier::BOLD);
            heat_style = heat_style.add_modifier(Modifier::BOLD);
        }

        spans.push(Span::styled(
            format!("{index:0digits$}{suffix}"),
            label_style,
        ));
        spans.push(Span::styled(
            core_usage_glyph(usage).to_string(),
            heat_style,
        ));
    }

    Line::from(spans)
}

pub(super) fn compact_core_heatmap_rows(
    usages: &[f64],
    online: &[bool],
    busiest: Option<usize>,
    max_rows: usize,
    digits: usize,
) -> Vec<Line<'static>> {
    let rows = usages.len().min(max_rows).max(1);
    let per_row = usages.len().div_ceil(rows);
    let mut lines = Vec::with_capacity(rows);

    for row in 0..rows {
        let start = row * per_row;
        let end = ((row + 1) * per_row).min(usages.len());
        if start >= end {
            break;
        }

        let mut spans = vec![Span::styled(
            format!(" {start:0digits$}-{:0digits$} ", end - 1),
            Style::default().fg(MUTED),
        )];
        for (index, usage) in usages.iter().copied().enumerate().take(end).skip(start) {
            if !online.get(index).copied().unwrap_or(true) {
                spans.push(Span::styled(
                    "\u{2014}".to_string(),
                    Style::default().fg(MUTED),
                ));
                continue;
            }
            let mut style = Style::default().fg(core_usage_color(usage));
            if busiest == Some(index) {
                style = style.add_modifier(Modifier::BOLD);
            }
            spans.push(Span::styled(core_usage_glyph(usage).to_string(), style));
        }
        lines.push(Line::from(spans));
    }

    lines
}

/// `CORES  ░≥2 ▒≥25 ▓≥50 █≥75 %` above the per-thread heatmap.
pub(super) fn core_heatmap_legend() -> Line<'static> {
    let mut spans = vec![label_span(" CORES ")];
    for (glyph, threshold, sample) in [
        ('░', "2", 10.0),
        ('▒', "25", 30.0),
        ('▓', "50", 60.0),
        ('█', "75", 80.0),
    ] {
        spans.push(Span::styled(
            format!(" {glyph}"),
            Style::default().fg(core_usage_color(sample)),
        ));
        spans.push(Span::styled(
            format!("≥{threshold}"),
            Style::default().fg(super::DIM_TEXT),
        ));
    }
    spans.push(Span::styled(" %", Style::default().fg(super::DIM_TEXT)));
    Line::from(spans)
}

/// E-cores keep a softer tint of the system accent so P/E stay distinct.
const E_CORE: Color = Color::Rgb(205, 170, 130);
const SYS_DIM: Color = Color::Rgb(120, 95, 60);

pub(super) fn core_usage_color(usage: f64) -> Color {
    match clamp_percent(usage) {
        value if value >= 90.0 => ORANGE,
        value if value >= 75.0 => YELLOW,
        value if value >= 25.0 => SYS_ACCENT,
        value if value >= 2.0 => SYS_DIM,
        _ => BAR_EMPTY,
    }
}

pub(super) fn core_usage_glyph(usage: f64) -> char {
    match clamp_percent(usage) {
        value if value >= 75.0 => '█',
        value if value >= 50.0 => '▓',
        value if value >= 25.0 => '▒',
        value if value >= 2.0 => '░',
        _ => '·',
    }
}
