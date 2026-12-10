//! TestBackend tests for the multi-GPU table (mockup A, "GPUs · N detected").
//!
//! Pins: the table appears only with two or more GPUs (single-GPU hosts keep
//! the old view), every GPU gets one row in discovery order, the detail GPU
//! is marked, the LLM tag follows the server mapping, GPUs without metrics
//! get a note instead of fake zeroes, rows never overflow the panel, and a
//! click on a row yields the selector of that GPU.

use super::gpu_table::{
    gpu_row_line, gpu_table_height, selector_for, short_gpu_name, table_columns, MAX_TABLE_ROWS,
};
use super::{draw, GpuMapping, GpuSelector, GpuStats, LlmStats, SystemStats, UiState};
use crate::domain::{DeviceId, GpuEvidence, GpuVendor, MappedGpu};
use ratatui::{backend::TestBackend, Terminal};

fn nvidia(bdf: &str, util: f64, used_gib: f64) -> GpuStats {
    GpuStats {
        available: true,
        device: DeviceId::new(Some(bdf.to_string()), None),
        name: "NVIDIA GeForce RTX 4090".to_string(),
        utilization: Some(util),
        memory_used_mib: Some(used_gib * 1024.0),
        memory_total_mib: Some(24.0 * 1024.0),
        temperature_c: Some(66.0),
        power_w: Some(335.0),
        power_limit_w: Some(450.0),
        ..Default::default()
    }
}

fn intel_without_metrics(bdf: &str) -> GpuStats {
    GpuStats {
        available: true,
        device: DeviceId::new(Some(bdf.to_string()), None),
        name: "Intel Arc B580".to_string(),
        ..Default::default()
    }
}

fn fleet() -> Vec<GpuStats> {
    vec![
        nvidia("0000:01:00.0", 91.0, 21.7),
        nvidia("0000:41:00.0", 88.0, 20.9),
        GpuStats {
            name: "AMD Radeon RX 7900 XTX".to_string(),
            utilization: Some(4.0),
            temperature_c: Some(41.0),
            power_w: Some(38.0),
            power_limit_w: Some(355.0),
            memory_used_mib: Some(1.1 * 1024.0),
            ..nvidia("0000:61:00.0", 4.0, 1.1)
        },
        intel_without_metrics("0000:81:00.0"),
    ]
}

fn mapped(bdf: &str) -> MappedGpu {
    MappedGpu {
        device: DeviceId::new(Some(bdf.to_string()), None),
        name: String::new(),
        vendor: GpuVendor::Nvidia,
        evidence: GpuEvidence::NvmlCompute,
    }
}

/// Render the whole dashboard and return it row by row.
fn render(
    width: u16,
    height: u16,
    gpu: &GpuStats,
    gpu_map: &GpuMapping,
    state: &mut UiState,
) -> Vec<String> {
    let backend = TestBackend::new(width, height);
    let mut terminal = Terminal::new(backend).unwrap();
    let llm = LlmStats::default();
    let system = SystemStats::default();
    terminal
        .draw(|frame| {
            draw(
                frame,
                &system,
                &llm,
                gpu,
                gpu_map,
                &[],
                "",
                &[],
                state,
                "http://127.0.0.1:8080",
                1000,
                false,
            )
        })
        .unwrap();
    terminal
        .backend()
        .buffer()
        .content
        .chunks(width as usize)
        .map(|row| row.iter().map(ratatui::buffer::Cell::symbol).collect())
        .collect()
}

fn row_containing<'a>(rows: &'a [String], needle: &str) -> &'a str {
    rows.iter()
        .find(|row| row.contains(needle))
        .unwrap_or_else(|| panic!("no row contains {needle:?}:\n{}", rows.join("\n")))
}

#[test]
fn table_height_is_zero_below_two_gpus_and_capped_above() {
    assert_eq!(gpu_table_height(0), 0);
    assert_eq!(gpu_table_height(1), 0);
    assert_eq!(gpu_table_height(2), 4);
    assert_eq!(
        gpu_table_height(MAX_TABLE_ROWS + 5),
        MAX_TABLE_ROWS as u16 + 2
    );
}

#[test]
fn single_gpu_host_keeps_the_classic_view() {
    let gpu = nvidia("0000:01:00.0", 50.0, 10.0);
    let mut state = UiState::default();
    // A single-GPU host publishes an empty fleet.
    state.push_fleet(&[]);
    let rows = render(200, 60, &gpu, &GpuMapping::None, &mut state);
    assert!(!rows.iter().any(|row| row.contains("detected")));
    assert!(rows
        .iter()
        .any(|row| row.contains("GPU0 · NVIDIA GeForce RTX 4090")));
    assert_eq!(state.click_gpu_row(5, 3), None);
}

#[test]
fn multi_gpu_host_shows_one_row_per_gpu_with_detail_and_llm_marks() {
    let gpus = fleet();
    let mut state = UiState::default();
    state.push_fleet(&gpus);
    let map = GpuMapping::Multi(vec![mapped("0000:01:00.0"), mapped("0000:41:00.0")]);
    let rows = render(200, 60, &gpus[0], &map, &mut state);

    let title = row_containing(&rows, "detected");
    assert!(title.contains("GPUs · 4 detected · LLM = used by selected server"));
    assert!(title.contains("click: details"));

    let first = row_containing(&rows, " 0 NVIDIA RTX 4090 ");
    assert!(first.contains("▸"), "detail GPU is marked: {first}");
    assert!(first.contains("LLM"));
    assert!(first.contains("91%"));
    assert!(first.contains("21.7/24.0 GiB"));
    assert!(first.contains("335W"));
    assert!(first.contains("66°C"));

    let second = row_containing(&rows, " 1 NVIDIA");
    assert!(!second.contains("▸"));
    assert!(second.contains("LLM"));
    assert!(second.contains("88%"));

    let third = row_containing(&rows, " 2 AMD RX 7900 XTX ");
    assert!(!third.contains("LLM"), "unmapped GPU has no tag: {third}");
    assert!(third.contains("  4%"));
    assert!(third.contains("1.1/24.0 GiB"));

    let fourth = row_containing(&rows, " 3 Intel Arc B580");
    assert!(fourth.contains("no telemetry (driver lacks metrics)"));
    assert!(!fourth.contains("0%"), "no fake zero: {fourth}");

    // The detail panel for the selected GPU is still drawn below.
    assert!(rows
        .iter()
        .any(|row| row.contains("GPU0 · NVIDIA GeForce RTX 4090")));
}

#[test]
fn names_drop_brand_fillers() {
    assert_eq!(short_gpu_name("NVIDIA GeForce RTX 4090"), "NVIDIA RTX 4090");
    assert_eq!(short_gpu_name("AMD Radeon RX 7900 XTX"), "AMD RX 7900 XTX");
    assert_eq!(short_gpu_name("Intel Arc B580"), "Intel Arc B580");
    assert_eq!(short_gpu_name(""), "GPU");
}

#[test]
fn unavailable_gpu_row_shows_its_own_error() {
    let row = GpuStats {
        available: false,
        name: "card2".to_string(),
        error: "cannot access NVIDIA GPU 2: Unknown Error".to_string(),
        ..Default::default()
    };
    let line = gpu_row_line(2, &row, false, false, table_columns(150)).to_string();
    assert!(line.contains("cannot access NVIDIA GPU 2"));
    assert!(line.contains("    —"));
}

#[test]
fn rows_fit_every_width_and_drop_columns_from_the_right() {
    let row = nvidia("0000:01:00.0", 100.0, 24.0);
    for width in 30..=220usize {
        let cols = table_columns(width);
        let line = gpu_row_line(7, &row, true, true, cols);
        let trend = if cols.trend > 0 { cols.trend + 2 } else { 0 };
        if width >= 70 {
            assert!(
                line.width() + trend <= width,
                "width {width}: row {} + trend {trend}",
                line.width()
            );
        }
    }
    assert_eq!(table_columns(70).power, None);
    assert!(table_columns(110).power.is_some());
    let wide = table_columns(200);
    assert_eq!(wide.util, 22);
    assert_eq!(wide.vram, 22);
    assert!(wide.trend >= 12);
}

#[test]
fn click_on_a_row_selects_that_gpu_for_the_detail_panel() {
    let gpus = fleet();
    let mut state = UiState::default();
    state.push_fleet(&gpus);
    let rows = render(200, 60, &gpus[0], &GpuMapping::None, &mut state);
    let y = rows
        .iter()
        .position(|row| row.contains(" 1 NVIDIA"))
        .unwrap() as u16;
    assert_eq!(
        state.click_gpu_row(10, y),
        Some(GpuSelector::PciBusId("0000:41:00.0".to_string()))
    );
    // The panel border is not a row.
    assert_eq!(state.click_gpu_row(0, y), None);
}

#[test]
fn selector_prefers_bdf_then_uuid_then_index() {
    let by_bdf = nvidia("0000:01:00.0", 1.0, 1.0);
    assert_eq!(
        selector_for(&by_bdf),
        Some(GpuSelector::PciBusId("0000:01:00.0".to_string()))
    );
    let by_uuid = GpuStats {
        device: DeviceId::new(None, Some("GPU-abc".to_string())),
        ..by_bdf.clone()
    };
    assert_eq!(
        selector_for(&by_uuid),
        Some(GpuSelector::Uuid("GPU-abc".to_string()))
    );
    let by_index = GpuStats {
        index: 3,
        device: DeviceId::default(),
        ..by_bdf
    };
    assert_eq!(selector_for(&by_index), Some(GpuSelector::Index(3)));
    assert_eq!(selector_for(&GpuStats::default()), None);
}

#[test]
fn fleet_history_follows_the_gpu_list() {
    let mut state = UiState::default();
    let gpus = fleet();
    state.push_fleet(&gpus);
    assert_eq!(state.gpu_fleet_history.len(), 4);
    state.push_fleet(&gpus[..2]);
    assert_eq!(state.gpu_fleet_history.len(), 2);
    assert_eq!(state.gpu_fleet.len(), 2);
}

#[test]
fn table_is_dropped_before_the_layout_when_the_terminal_is_short() {
    let gpus = fleet();
    let mut state = UiState::default();
    state.push_fleet(&gpus);
    // Tall enough for the dashboard, too short for the table on top.
    let rows = render(200, 34, &gpus[0], &GpuMapping::None, &mut state);
    assert!(!rows.iter().any(|row| row.contains("detected")));
    assert!(rows.iter().any(|row| row.contains("GPU0 · NVIDIA")));
}
