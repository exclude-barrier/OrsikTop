//! Split of the former inline `mod tests` of `ui.rs`, grouped by unit under test.
//!
//! Shared test fixtures/helpers used by more than one theme file live here.
use super::*;

mod history;
mod layout_shell;
mod llm_panel;
mod process_table;
mod state;

fn render_dashboard(
    width: u16,
    height: u16,
    refresh_ms: u64,
    llm: &LlmStats,
    state: &mut UiState,
) -> String {
    let backend = ratatui::backend::TestBackend::new(width, height);
    let mut terminal = ratatui::Terminal::new(backend).unwrap();
    let system = SystemStats::default();
    let gpu = GpuStats::default();
    let servers = vec![summary("only", true, true, 1, 4)];
    terminal
        .draw(|frame| {
            draw(
                frame,
                &system,
                llm,
                &gpu,
                &GpuMapping::None,
                &servers,
                "only",
                &[],
                state,
                "http://127.0.0.1:8080",
                refresh_ms,
                false,
            )
        })
        .unwrap();
    terminal
        .backend()
        .buffer()
        .content
        .iter()
        .map(ratatui::buffer::Cell::symbol)
        .collect()
}

fn settings_for(server: &str) -> AppConfig {
    AppConfig {
        server: Some(server.to_string()),
        auto_discovery: false,
        ..AppConfig::default()
    }
}

fn press(state: &mut UiState, keys: &[KeyCode]) -> bool {
    let mut saved = false;
    for key in keys {
        saved |= state.settings_handle_key(*key);
    }
    saved
}

fn type_keys(state: &mut UiState, text: &str) {
    for ch in text.chars() {
        assert!(!state.settings_handle_key(KeyCode::Char(ch)));
    }
}

/// Focus the server list from a freshly opened dialog (Host field).
fn focus_server_list(state: &mut UiState) {
    assert!(!state.settings_handle_key(KeyCode::BackTab));
    assert!(state.settings_server_list_focused());
}

fn render_llm_panel(llm: &LlmStats, width: u16, height: u16) -> String {
    let area = Rect::new(0, 0, width, height);
    let backend = ratatui::backend::TestBackend::new(width, height);
    let mut terminal = ratatui::Terminal::new(backend).unwrap();
    terminal
        .draw(|frame| draw_llm(frame, area, llm, &UiState::default(), &GpuMapping::None))
        .unwrap();
    terminal
        .backend()
        .buffer()
        .content
        .iter()
        .map(ratatui::buffer::Cell::symbol)
        .collect()
}

fn summary(
    key: &str,
    connected: bool,
    slots_available: bool,
    busy: u64,
    total: u64,
) -> ServerSummary {
    ServerSummary {
        key: key.to_string(),
        endpoint: format!("http://127.0.0.1:{}", 8080 + key.len()),
        label: key.to_string(),
        connected,
        slots_available,
        busy_slots: busy,
        slot_count: total,
        ..Default::default()
    }
}

#[test]
fn capture_release_ui_fixture() {
    use crate::domain::{DeviceId, HostGpuLoad, ServerBackend};
    use crate::llama::RateSource;
    use crate::remote_gpu::RemoteGpuHost;
    use std::io::Write;

    let llm = LlmStats {
        connected: true,
        metrics_available: true,
        model: "Qwen4-35B-A3B".to_string(),
        backend: ServerBackend::Vllm,
        context_size: 262_144,
        context_used: Some(164_320),
        context_is_kv_pool: true,
        prompt_total: Some(834_592.0),
        prompt_cached_total: Some(204_800.0),
        generated_total: Some(61_420.0),
        request_avg_prompt_tokens: Some(24_840.0),
        request_avg_generated_tokens: Some(2_481.0),
        prompt_tps: Some(1250.0),
        prompt_rate_source: Some(RateSource::VllmCompute),
        generation_tps: Some(112.6),
        generation_rate_source: Some(RateSource::VllmGenerated),
        prompt_avg_tps: Some(1840.0),
        generation_avg_tps: Some(108.4),
        active_requests: Some(3.0),
        deferred_requests: Some(1.0),
        ..Default::default()
    };
    let gpu = GpuStats {
        available: true,
        device: DeviceId::new(Some("0000:01:00.0".to_string()), None),
        name: "NVIDIA GeForce RTX 4090".to_string(),
        utilization: Some(12.0),
        memory_utilization: Some(6.0),
        memory_used_mib: Some(4096.0),
        memory_total_mib: Some(24576.0),
        temperature_c: Some(43.0),
        power_w: Some(65.0),
        power_limit_w: Some(450.0),
        pstate: "P2".to_string(),
        graphics_clock_mhz: Some(2100.0),
        memory_clock_mhz: Some(10501.0),
        fan_percent: Some(28.0),
        pcie_rx_mb_s: Some(23.0),
        pcie_tx_mb_s: Some(11.0),
        ..Default::default()
    };
    let mut system = SystemStats {
        cpu_usage: 23.5,
        per_cpu_usage: (0..24).map(|i| f64::from((i * 13 + 7) % 70)).collect(),
        cpu_topology: CpuTopology {
            model: "Intel Core i9-12900K".to_string(),
            logical_cpus: 24,
            physical_cores: Some(16),
            online: vec![true; 24],
            ..Default::default()
        },
        cpu_frequency_mhz: Some(4200.0),
        cpu_temperature_c: Some(56.0),
        cpu_power_w: Some(52.0),
        io_wait_pct: Some(0.3),
        load_one: Some(2.4),
        load_five: Some(2.1),
        load_fifteen: Some(1.5),
        memory_used_bytes: 19 * 1024 * 1024 * 1024,
        memory_total_bytes: 64 * 1024 * 1024 * 1024,
        swap_total_bytes: 8 * 1024 * 1024 * 1024,
        ..Default::default()
    };
    system.processes = [
        (1234, "llama-server", 31.7, 1820),
        (1789, "orsiktop", 1.3, 24),
        (2435, "python", 4.8, 640),
        (3781, "firefox", 12.6, 980),
        (4242, "code", 8.6, 420),
    ]
    .into_iter()
    .map(|(pid, name, cpu, mib)| ProcessStats {
        pid,
        program: name.to_string(),
        command: name.to_string(),
        cpu_pct: cpu,
        memory_bytes: mib * 1024 * 1024,
        threads: Some(8),
        start_time: 1,
        gpu: Vec::new(),
    })
    .collect::<Vec<_>>()
    .into();
    let remote_gpu = |index, bdf: &str, usage, memory| GpuStats {
        index,
        device: DeviceId::new(Some(bdf.to_string()), None),
        utilization: Some(usage),
        memory_used_mib: Some(memory),
        temperature_c: Some(67.0),
        power_w: Some(312.0),
        ..gpu.clone()
    };
    let now = Instant::now();
    let mut host = RemoteGpuHost {
        key: "fixture".to_string(),
        host: "192.0.2.20".to_string(),
        label: "192.0.2.20".to_string(),
        via: "SSH",
        gpus: vec![
            remote_gpu(0, "0000:21:00.0", 91.0, 21800.0),
            remote_gpu(1, "0000:41:00.0", 87.0, 20900.0),
        ],
        error: String::new(),
        updated: Some(now),
    };
    let servers = vec![
        ServerSummary {
            key: "remote".to_string(),
            endpoint: "http://192.0.2.20:8000".to_string(),
            label: llm.model.clone(),
            connected: true,
            phase: Some(ActivityPhase::Generating),
            backend: llm.backend,
            sample_interval_ms: Some(1000.0),
            context_used: llm.context_used,
            context_size: llm.context_size,
            context_is_kv_pool: true,
            generation_tps: llm.generation_tps,
            host_gpu: Some(HostGpuLoad {
                vram_used_mib: 42700.0,
                vram_total_mib: 49152.0,
                utilization: Some(91.0),
                gpu_count: 2,
                remote: true,
            }),
            ..Default::default()
        },
        ServerSummary {
            backend: ServerBackend::LlamaCpp,
            phase: Some(ActivityPhase::Idle),
            host_gpu: Some(HostGpuLoad {
                vram_used_mib: 4096.0,
                vram_total_mib: 24576.0,
                utilization: Some(12.0),
                gpu_count: 1,
                remote: false,
            }),
            ..summary("llama.cpp", true, true, 0, 1)
        },
        ServerSummary {
            backend: ServerBackend::Sglang,
            phase: Some(ActivityPhase::Prefill),
            ..summary("SGLang", true, false, 0, 0)
        },
        ServerSummary {
            backend: ServerBackend::Strata,
            phase: Some(ActivityPhase::Idle),
            ..summary("Strata", true, true, 0, 1)
        },
    ];
    let mut state = UiState::default();
    for i in 0..60 {
        let at = now - Duration::from_secs(59 - i);
        let mut sample = llm.clone();
        let varied = ((i * 17) % 31) as f64;
        sample.prompt_tps = Some(if i % 12 < 3 {
            900.0 + varied * 16.0
        } else {
            0.0
        });
        sample.generation_tps = Some(95.0 + varied * 0.7);
        state.record_llm_sample_at("remote", "remote", &sample, at);
        for remote in &mut host.gpus {
            remote.utilization = Some(75.0 + varied * 0.6);
        }
        state.push_remote_gpu_sample(&host, at);
        state.gpu_history.push_back(TimedSample {
            at,
            value: 8.0 + varied,
        });
        state
            .vram_history
            .push_back(TimedSample { at, value: 16.7 });
        state.cpu_history.push_back(TimedSample {
            at,
            value: 8.0 + varied,
        });
        state.ram_history.push_back(TimedSample { at, value: 29.7 });
    }
    state.record_llm_sample_at("remote", "remote", &llm, now);
    state.push_sample(&gpu, &system);
    host.gpus[0].utilization = Some(91.0);
    host.gpus[1].utilization = Some(87.0);
    state.set_remote_gpu(Some(host));

    let width = 160;
    let height = 48;
    let backend = ratatui::backend::TestBackend::new(width, height);
    let mut terminal = ratatui::Terminal::new(backend).unwrap();
    terminal
        .draw(|frame| {
            draw(
                frame,
                &system,
                &llm,
                &gpu,
                &GpuMapping::None,
                &servers,
                "remote",
                &[],
                &mut state,
                "http://192.0.2.20:8000",
                1000,
                false,
            )
        })
        .unwrap();
    let mut stdout = std::io::stdout().lock();
    for (i, row) in terminal
        .backend()
        .buffer()
        .content
        .chunks(width as usize)
        .enumerate()
    {
        let cells = row
            .iter()
            .map(|cell| {
                (
                    cell.symbol(),
                    format!("{:?}", cell.fg),
                    format!("{:?}", cell.bg),
                    cell.modifier.bits(),
                )
            })
            .collect::<Vec<_>>();
        let json = serde_json::to_string(&cells).unwrap();
        writeln!(stdout, "UIROW {i:02} {json}").unwrap();
    }
}
