//! Extracted from the former monolithic `ui.rs`. Behavior-preserving split.
use ratatui::{
    layout::Rect,
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::Paragraph,
    Frame,
};

use super::history::trend_lines_scaled;
use super::widgets::panel_block;
use super::widgets::{
    drop_overflowing_fields, fine_bar_spans, fit_cell, fixed_data_pair, gpu_bar_width, label_span,
    optional_number, percent,
};
use super::{TimedSample, CYAN, GPU_ACCENT, MUTED, ORANGE, RED, WHITE, YELLOW};
use crate::domain::{GpuMapping, GpuStats, MappedGpu};
use crate::gpu;
use std::collections::VecDeque;

/// True when the shown GPU is one the inference server is attributed to.
///
/// Identity is `DeviceId::key()` (BDF, then UUID), extended by the MIG
/// parent/child relationship: a server attributed to a MIG child belongs to
/// its physical GPU panel, and a server attributed to the physical parent
/// belongs to its MIG children's panels. `None`/`Unknown` mappings and GPUs
/// without a stable key never match — no fake "LLM".
pub(super) fn gpu_in_mapping(gpu: &GpuStats, map: &GpuMapping) -> bool {
    let key = gpu.device.key();
    if key.is_empty() {
        return false;
    }
    let matches = |mapped: &MappedGpu| {
        if mapped.key() == key {
            return true;
        }
        // MIG parent↔child relationship. Guarded with `is_some` on the
        // derived parent so two BDF-only non-MIG identities (both `None`)
        // never match.
        let gpu_parent = gpu.device.mig_parent_uuid();
        let mapped_parent = mapped.device.mig_parent_uuid();
        (gpu_parent.is_some() && gpu_parent.as_deref() == mapped.device.uuid.as_deref())
            || (mapped_parent.is_some() && mapped_parent.as_deref() == gpu.device.uuid.as_deref())
    };
    match map {
        GpuMapping::Single(m) => matches(m),
        GpuMapping::Multi(ms) => ms.iter().any(matches),
        GpuMapping::None | GpuMapping::Unknown => false,
    }
}

/// Text shown for the selected server's GPU attribution in the LLM panel.
///
/// `None` means no attribution (not computed or unknown) — the caller renders
/// `—`. A single device shows its stable key. Multiple devices show the first
/// key plus a visible `+N` count, so a tensor-parallel server is never mistaken
/// for a single-GPU one.
pub(super) fn gpu_attribution_label(map: &GpuMapping) -> Option<String> {
    match map {
        GpuMapping::Single(m) => Some(fit_cell(m.key(), 16)),
        GpuMapping::Multi(ms) => {
            let first = ms.first().map_or("<unkeyed>", MappedGpu::key);
            Some(format!(
                "{} +{}",
                fit_cell(first, 13),
                ms.len().saturating_sub(1)
            ))
        }
        GpuMapping::None | GpuMapping::Unknown => None,
    }
}

pub(super) fn draw_gpu(
    frame: &mut Frame,
    area: Rect,
    gpu: &GpuStats,
    gpu_map: &GpuMapping,
    util_history: Option<&VecDeque<TimedSample>>,
) {
    // Mockup A: `GPU0 · NVIDIA GeForce RTX 4090 · 24 GiB · PCIe Gen4 x16`,
    // the panel name in the accent, the card in white, the specs muted.
    let mut title = vec![Span::raw(format!(" GPU{} ", gpu.index))];
    if gpu.available {
        if !gpu.name.is_empty() {
            title.push(Span::styled("· ", Style::default().fg(MUTED)));
            title.push(Span::styled(gpu.name.clone(), Style::default().fg(WHITE)));
        }
        let mut specs = Vec::new();
        if let Some(total) = gpu.memory_total_mib.filter(|total| *total > 0.0) {
            specs.push(format!("{:.0} GiB", total / 1024.0));
        }
        if let (Some(gen), Some(lanes)) = (
            gpu.pcie_link_speed_gts.and_then(pcie_generation),
            gpu.pcie_link_width,
        ) {
            specs.push(format!("PCIe Gen{gen} x{lanes}"));
        }
        for spec in specs {
            let lead = if title.len() > 1 { " · " } else { "· " };
            title.push(Span::styled(
                format!("{lead}{spec}"),
                Style::default().fg(MUTED),
            ));
        }
        if title.len() > 1 {
            title.push(Span::raw(" "));
        }
    } else if gpu.error.is_empty() {
        title.push(Span::raw("· unavailable "));
    } else {
        title.push(Span::raw(format!("· {} ", gpu.error)));
    }
    if gpu_in_mapping(gpu, gpu_map) {
        title.push(Span::styled(
            "LLM ",
            Style::default().fg(CYAN).add_modifier(Modifier::BOLD),
        ));
    }
    let title = Line::from(title);

    let block = panel_block(title.clone(), GPU_ACCENT);
    let inner = block.inner(area);
    frame.render_widget(block, area);

    if inner.width < 28 || inner.height == 0 {
        return;
    }

    if !gpu.available {
        frame.render_widget(
            Paragraph::new(" GPU telemetry unavailable")
                .style(Style::default().fg(RED).add_modifier(Modifier::BOLD)),
            inner,
        );
        return;
    }

    let vram_pct = match (gpu.memory_used_mib, gpu.memory_total_mib) {
        (Some(used), Some(total)) if total > 0.0 => Some(percent(used, total)),
        _ => None,
    };
    let power_pct = match (gpu.power_w, gpu.power_limit_w) {
        (Some(power), Some(limit)) if limit > 0.0 => Some(percent(power, limit)),
        _ => None,
    };
    let bar_width = gpu_bar_width(inner.width);
    let power_tint = power_pct.map(power_color).unwrap_or(MUTED);
    let vram_tint = vram_pct.map(vram_color).unwrap_or(WHITE);

    let used_text = match (gpu.memory_used_mib, gpu.memory_total_mib) {
        (Some(used), Some(total)) => format!("{:.1} / {:.1} GiB", used / 1024.0, total / 1024.0),
        _ => "—".to_string(),
    };
    let draw_text = match (gpu.power_w, gpu.power_limit_w) {
        (Some(power), Some(limit)) => format!("{power:.0} / {limit:.0} W"),
        (Some(power), None) => format!("{power:.0} W"),
        _ => "—".to_string(),
    };
    let util_text = gpu
        .utilization
        .map_or_else(|| "—".to_string(), |value| format!("{value:.0} %"));
    let io_pct = gpu::pcie_utilization_pct(
        gpu.pcie_rx_mb_s,
        gpu.pcie_tx_mb_s,
        gpu.pcie_link_speed_gts,
        gpu.pcie_link_width,
    );
    let io_text = match (gpu.pcie_rx_mb_s, gpu.pcie_tx_mb_s) {
        (Some(rx), Some(tx)) => format!("{} / {} MB/s", compact_mb(rx), compact_mb(tx)),
        _ => "—".to_string(),
    };
    let enc_dec = |value: Option<f64>| match value {
        Some(value) if value >= 1.0 => format!("{value:.0} %"),
        Some(_) => "idle".to_string(),
        None => "—".to_string(),
    };
    let temp_color = gpu.temperature_c.map(temperature_color).unwrap_or(MUTED);

    let mut lines = vec![
        gpu_meter(
            " UTIL  ",
            "GPU",
            gpu.utilization,
            bar_width,
            util_text,
            WHITE,
            vec![
                fixed_data_pair(
                    "TEMP",
                    optional_number(gpu.temperature_c, 0, " °C"),
                    temp_color,
                    20,
                ),
                fixed_data_pair("FAN", optional_number(gpu.fan_percent, 0, " %"), WHITE, 18),
            ],
        ),
        gpu_meter(
            " VRAM  ",
            "VRAM",
            vram_pct,
            bar_width,
            used_text,
            vram_tint,
            vec![
                fixed_data_pair(
                    "CLOCK",
                    optional_number(gpu.graphics_clock_mhz, 0, " MHz"),
                    WHITE,
                    20,
                ),
                fixed_data_pair(
                    "MEM",
                    optional_number(gpu.memory_clock_mhz, 0, " MHz"),
                    WHITE,
                    18,
                ),
            ],
        ),
        gpu_meter(
            " POWER ",
            "PWR",
            power_pct,
            bar_width,
            draw_text,
            power_tint,
            vec![
                fixed_data_pair("ENC", enc_dec(gpu.encoder_utilization), MUTED, 20),
                fixed_data_pair("DEC", enc_dec(gpu.decoder_utilization), MUTED, 18),
            ],
        ),
        gpu_meter(
            " PCIe  ",
            "I/O",
            io_pct,
            bar_width,
            io_text,
            WHITE,
            vec![
                fixed_data_pair("PSTATE", gpu.pstate.clone(), WHITE, 20),
                fixed_data_pair(
                    "LIMIT",
                    gpu.limit_reason.clone(),
                    limit_reason_color(&gpu.limit_reason),
                    18,
                ),
                fixed_data_pair(
                    "MEMCTRL",
                    optional_number(gpu.memory_utilization, 0, " %"),
                    WHITE,
                    18,
                ),
            ],
        ),
    ];

    lines.truncate(inner.height as usize);
    let lines: Vec<Line<'static>> = lines
        .into_iter()
        .map(|line| drop_overflowing_fields(line, inner.width as usize))
        .collect();
    let content_width = lines.iter().map(Line::width).max().unwrap_or(0) as u16;
    frame.render_widget(Paragraph::new(lines), inner);

    // Mockup A: a small utilization trend to the right of the readings.
    if let Some(history) = util_history {
        let x = inner.x + content_width + 3;
        let right = inner.x + inner.width;
        if inner.height >= 3 && right > x + 20 {
            let width = (right - x - 1).min(40);
            let x = right - 1 - width;
            frame.render_widget(
                Paragraph::new(Line::from(label_span(" util 60 s"))),
                Rect::new(x, inner.y, width, 1),
            );
            let graph = Rect::new(x + 1, inner.y + 1, width - 1, inner.height - 1);
            frame.render_widget(
                Paragraph::new(trend_lines_scaled(
                    history,
                    graph.width as usize,
                    graph.height as usize,
                    GPU_ACCENT,
                    100.0,
                )),
                graph,
            );
        }
    }
}

/// One GPU reading: label, thin meter (`—` when the driver reports none),
/// the value in a fixed column and the trailing data pairs.
fn gpu_meter(
    label: &'static str,
    key: &str,
    percent: Option<f64>,
    width: usize,
    value: String,
    value_color: Color,
    suffix: Vec<Span<'static>>,
) -> Line<'static> {
    let mut spans = vec![label_span(label)];
    match percent {
        Some(pct) => spans.extend(fine_bar_spans(key, pct, width, GPU_ACCENT)),
        None => spans.push(Span::styled(
            format!("{:<width$}", " —"),
            Style::default().fg(MUTED),
        )),
    }
    spans.push(Span::styled(
        format!("  {value:<17}"),
        Style::default().fg(value_color),
    ));
    spans.extend(suffix);
    Line::from(spans)
}

/// MB/s with one decimal below 100, whole numbers above.
fn compact_mb(value: f64) -> String {
    if value < 100.0 {
        format!("{value:.1}")
    } else {
        format!("{value:.0}")
    }
}

/// PCIe generation from the link speed in GT/s (2.5 → Gen1 … 64 → Gen6).
pub(super) fn pcie_generation(speed_gts: f64) -> Option<u32> {
    [
        (2.5, 1),
        (5.0, 2),
        (8.0, 3),
        (16.0, 4),
        (32.0, 5),
        (64.0, 6),
    ]
    .iter()
    .find(|(gts, _)| (speed_gts - gts).abs() < 0.5)
    .map(|(_, gen)| *gen)
}

pub(super) fn temperature_color(celsius: f64) -> Color {
    match celsius {
        v if v >= 85.0 => RED,
        v if v >= 80.0 => ORANGE,
        v if v >= 70.0 => YELLOW,
        _ => WHITE,
    }
}

pub(super) fn power_color(percent: f64) -> Color {
    match percent {
        v if v >= 99.0 => RED,
        v if v >= 95.0 => ORANGE,
        v if v >= 85.0 => YELLOW,
        _ => WHITE,
    }
}

pub(super) fn vram_color(percent: f64) -> Color {
    match percent {
        v if v >= 99.0 => RED,
        v if v >= 98.0 => ORANGE,
        v if v >= 95.0 => YELLOW,
        _ => WHITE,
    }
}

pub(super) fn limit_reason_color(reason: &str) -> Color {
    if reason == "none" || reason == "idle" || reason == "—" {
        MUTED
    } else if reason.contains("thermal") || reason.contains("power-brake") || reason.contains("hw")
    {
        RED
    } else if reason.contains("power") {
        ORANGE
    } else {
        YELLOW
    }
}
