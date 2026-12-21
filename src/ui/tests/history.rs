//! Rendered history headers must distinguish absent/stale values from zero.
use super::super::history::{
    draw_llm_rate_history_column, draw_single_history_lane, history_stats,
};
use super::super::*;

fn render_column(kind: u8, samples: &VecDeque<TimedSample>, observed: Option<Instant>) -> String {
    let mut terminal = ratatui::Terminal::new(ratatui::backend::TestBackend::new(60, 5)).unwrap();
    terminal
        .draw(|frame| {
            let area = frame.area();
            match kind {
                0 => draw_single_history_lane(frame, area, "GPU", samples, observed, CYAN, false),
                1 => draw_single_history_lane(frame, area, "DECODE", samples, observed, CYAN, true),
                _ => draw_llm_rate_history_column(
                    frame, area, "DECODE", samples, observed, CYAN, false,
                ),
            }
        })
        .unwrap();
    terminal
        .backend()
        .buffer()
        .content
        .iter()
        .take(120)
        .map(ratatui::buffer::Cell::symbol)
        .collect()
}

#[test]
fn empty_expired_and_nonfinite_history_headers_are_unavailable_not_zero_or_idle() {
    let now = Instant::now();
    for samples in [
        VecDeque::new(),
        VecDeque::from([TimedSample {
            at: now - HISTORY_WINDOW - Duration::from_secs(1),
            value: 42.0,
        }]),
        VecDeque::from([TimedSample {
            at: now,
            value: f64::NAN,
        }]),
        VecDeque::from([TimedSample {
            at: now,
            value: f64::INFINITY,
        }]),
    ] {
        for kind in 0..3 {
            let text = render_column(kind, &samples, None);
            assert!(text.contains('—'), "{text}");
            assert!(
                !text.contains("0%") && !text.contains("0.0 tok/s") && !text.contains("idle"),
                "{text}"
            );
        }
        assert!(!llm_rate_history_has_activity(&samples));
    }
}

#[test]
fn current_zero_history_is_a_real_measurement_but_a_later_gap_is_not() {
    let now = Instant::now();
    let samples = VecDeque::from([TimedSample {
        at: now,
        value: 0.0,
    }]);
    for kind in 0..3 {
        let text = render_column(kind, &samples, Some(now));
        // A measured zero stays a measured zero (`compact_rate(0.0)` -> "0").
        assert!(
            // The history lane shows bare rates under its `tok/s` unit.
            text.contains(match kind {
                0 => "0%",
                1 => " 0 ",
                _ => "0 tok/s",
            }),
            "{text}"
        );
        assert!(!text.contains('—'), "{text}");
        let missing = render_column(kind, &samples, Some(now + Duration::from_nanos(1)));
        assert!(
            missing.contains('—') && !missing.contains("idle"),
            "{missing}"
        );
    }
}

#[test]
fn llm_rate_header_reports_the_measured_window_max_below_one() {
    let now = Instant::now();
    let samples = VecDeque::from([
        TimedSample {
            at: now - Duration::from_secs(1),
            value: 0.5,
        },
        TimedSample {
            at: now,
            value: 0.2,
        },
    ]);
    let text = render_column(2, &samples, Some(now));
    assert!(text.contains("0.2 tok/s · max 0.5"), "{text}");
}

#[test]
fn missing_host_sensor_hides_current_header_without_erasing_valid_history() {
    let mut state = UiState::default();
    state.push_sample(
        &GpuStats {
            available: true,
            utilization: Some(42.0),
            ..Default::default()
        },
        &SystemStats::default(),
    );
    assert!(render_column(0, &state.gpu_history, state.last_host_sample_at).contains("42%"));
    state.push_sample(&GpuStats::default(), &SystemStats::default());
    assert_eq!(state.gpu_history.len(), 2);
    assert!(render_column(0, &state.gpu_history, state.last_host_sample_at).contains('—'));
}

#[test]
fn missing_or_held_llm_rates_are_not_presented_as_current_history_values() {
    let mut state = UiState::default();
    state.record_llm_sample(
        "a",
        "a",
        &LlmStats {
            connected: true,
            metrics_available: true,
            generation_tps: Some(42.0),
            ..Default::default()
        },
    );
    assert!(render_column(
        1,
        &state.llm_history.decode,
        state.llm_history.last_observed_at
    )
    .contains("42.0"));
    for llm in [
        LlmStats {
            connected: true,
            metrics_available: true,
            ..Default::default()
        },
        LlmStats {
            connected: true,
            metrics_available: true,
            reconnecting: true,
            generation_tps: Some(999.0),
            ..Default::default()
        },
        LlmStats::default(),
    ] {
        state.record_llm_sample("a", "a", &llm);
        assert_eq!(state.llm_history.decode.len(), 2);
        for kind in 1..3 {
            let text = render_column(
                kind,
                &state.llm_history.decode,
                state.llm_history.last_observed_at,
            );
            assert!(
                text.contains('—') && !text.contains("42.0 tok/s") && !text.contains("idle"),
                "{text}"
            );
        }
    }
}

#[test]
fn resampling_breaks_the_line_until_the_metric_returns() {
    let now = Instant::now();
    let mut history = VecDeque::new();
    push_history_at(&mut history, 10.0, now - Duration::from_secs(30));
    crate::ui::history::mark_history_gap(&mut history, now - Duration::from_secs(20));
    push_history_at(&mut history, 25.0, now);
    let columns = super::super::history::resample_history(&history, 7, now);
    assert_eq!(&columns[3..], &[Some(10.0), None, None, Some(25.0)]);
}

#[test]
fn http_outage_and_partial_recovery_leave_a_gap_without_a_decode_spike() {
    use crate::app::stabilize_llm_sample;
    use crate::domain::ActivityPhase;
    use crate::llama::{activity_phase, LlamaMonitor};
    use crate::testutil::spawn_backend;

    let backend = spawn_backend(|path, poll| {
        if path != "/metrics" {
            return (404, "text/plain", String::new());
        }
        let body = match poll {
            0 => "llamacpp:tokens_predicted_total 10\n".to_string(),
            1 => "llamacpp:tokens_predicted_total 20\n".to_string(),
            2 => {
                // Outlast the monitor's 1.2 s HTTP read deadline.
                std::thread::sleep(Duration::from_millis(1_400));
                "llamacpp:tokens_predicted_total 3000\n".to_string()
            }
            3 => String::new(),
            4 => "llamacpp:requests_processing 1\n".to_string(),
            5 => "llamacpp:tokens_predicted_total 10000\n".to_string(),
            6 => "llamacpp:tokens_predicted_total 10001\n".to_string(),
            _ => panic!("unexpected metrics poll"),
        };
        (200, "text/plain", body)
    });
    let mut monitor = LlamaMonitor::new(backend.base()).unwrap();
    let mut history = LlmHistory::default();
    let mut last_good = None;
    let start = Instant::now();
    let at = |poll: u64| start + Duration::from_secs(5 * poll);
    let mut samples = Vec::new();
    for poll in 0..7 {
        let raw = monitor.sample();
        if poll == 2 {
            assert!(raw.error.contains("timed out"), "{}", raw.error);
        }
        let stats = stabilize_llm_sample(raw, &mut last_good, at(poll), Duration::from_secs(5));
        observe_llm_into(&mut history, &stats, at(poll));
        samples.push(stats);
    }

    assert!(samples[1].generation_tps.is_some_and(|rate| rate > 0.0));
    assert_eq!(
        activity_phase(&samples[2]),
        Some(ActivityPhase::Reconnecting)
    );
    assert_eq!(activity_phase(&samples[3]), None);
    assert_eq!(activity_phase(&samples[4]), Some(ActivityPhase::Processing));
    assert!(samples[5].connected && !samples[5].reconnecting);
    assert_eq!(samples[5].generation_tps, None);
    assert!(samples[6].generation_tps.is_some_and(|rate| rate > 0.0));

    let columns = super::super::history::resample_history(&history.decode, 13, at(6));
    assert_eq!(columns[7], samples[1].generation_tps);
    assert!(columns[8..12].iter().all(Option::is_none));
    assert_eq!(columns[12], samples[6].generation_tps);
}

#[test]
fn zoom_range_spans_the_window_in_whole_tens() {
    use super::super::history::zoom_range;
    let now = Instant::now();
    let series = |values: &[f64]| {
        values
            .iter()
            .map(|&value| TimedSample { at: now, value })
            .collect::<VecDeque<_>>()
    };
    // A flat 10 % RAM line gets 0–20 %, not a 0–100 % sliver.
    assert_eq!(zoom_range(&series(&[10.0, 10.2])), Some((0.0, 20.0)));
    // Near the top the range stays inside 100 %.
    assert_eq!(zoom_range(&series(&[96.0])), Some((80.0, 100.0)));
    assert_eq!(zoom_range(&series(&[40.0, 62.0])), Some((30.0, 70.0)));
    assert_eq!(zoom_range(&VecDeque::new()), None);
}

#[test]
fn last_active_rate_skips_trailing_zeros() {
    use super::super::history::last_active_rate;
    let now = Instant::now();
    let history: VecDeque<_> = [3100.0, 0.0, 0.0]
        .into_iter()
        .map(|value| TimedSample { at: now, value })
        .collect();
    assert_eq!(last_active_rate(&history), Some(3100.0));
    let idle: VecDeque<_> = [TimedSample {
        at: now,
        value: 0.0,
    }]
    .into();
    assert_eq!(last_active_rate(&idle), None);
}

fn render_pane(state: &UiState, width: u16, height: u16) -> Vec<String> {
    let area = Rect::new(0, 0, width, height);
    let mut terminal =
        ratatui::Terminal::new(ratatui::backend::TestBackend::new(width, height)).unwrap();
    terminal
        .draw(|frame| draw_history(frame, area, state, true))
        .unwrap();
    let buffer = terminal.backend().buffer().clone();
    (0..height)
        .map(|y| {
            (0..width)
                .map(|x| buffer[(x, y)].symbol().to_string())
                .collect()
        })
        .collect()
}

fn samples(values: &[f64]) -> VecDeque<TimedSample> {
    let now = Instant::now();
    let count = values.len() as u32;
    values
        .iter()
        .enumerate()
        .map(|(index, value)| TimedSample {
            // Spread over the whole window so the graph is measured edge to edge.
            at: now
                - Duration::from_secs(u64::from(55 * (count - 1 - index as u32) / count.max(2))),
            value: *value,
        })
        .collect()
}

#[test]
fn history_stats_average_only_active_rate_samples() {
    let rates = samples(&[0.0, 0.0, 300.0, 200.0]);
    assert_eq!(history_stats(&rates, true), Some((250.0, 300.0)));
    assert_eq!(history_stats(&rates, false), Some((125.0, 300.0)));
    // A measured idle window is a real zero, not unknown.
    assert_eq!(history_stats(&samples(&[0.0, 0.0]), true), Some((0.0, 0.0)));
    assert_eq!(history_stats(&samples(&[f64::NAN]), true), None);
    assert_eq!(history_stats(&VecDeque::new(), false), None);
}

#[test]
fn history_pane_names_now_avg_max_and_the_time_axis() {
    let mut state = UiState::default();
    state.gpu_history = samples(&[20.0, 60.0, 10.0]);
    state.last_host_sample_at = state.gpu_history.back().map(|sample| sample.at);
    let rows = render_pane(&state, 90, 20);
    let text = rows.join("\n");
    let header = rows.iter().find(|row| row.contains("NOW")).expect(&text);
    assert!(header.contains("AVG") && header.contains("MAX"), "{text}");
    let gpu = rows.iter().find(|row| row.contains(" GPU")).expect(&text);
    for needle in ["10%", "30%", "60%"] {
        assert!(gpu.contains(needle), "{needle} missing in {gpu:?}\n{text}");
    }
    let axis = rows.iter().find(|row| row.contains("now")).expect(&text);
    assert!(axis.contains("−60 s"), "{text}");
}

#[test]
fn idle_and_unknown_lanes_draw_a_baseline_instead_of_blank_space() {
    let mut state = UiState::default();
    state.gpu_history = samples(&[0.0, 0.0, 0.0]);
    state.last_host_sample_at = state.gpu_history.back().map(|sample| sample.at);
    state.llm_history.decode = samples(&[f64::NAN]);
    let rows = render_pane(&state, 90, 20);
    let text = rows.join("\n");
    let lane_rows = |title: &str| -> String {
        let start = rows
            .iter()
            .position(|row| row.contains(title))
            .expect(&text);
        rows[start..(start + 3).min(rows.len())].join("\n")
    };
    // A measured zero is a solid floor, an unknown reading a dotted one.
    assert!(lane_rows(" GPU").contains("▁▁▁▁"), "{text}");
    assert!(lane_rows(" DECODE").contains("····"), "{text}");
}

#[test]
fn narrow_history_pane_drops_avg_and_max_before_the_graph() {
    let mut state = UiState::default();
    state.gpu_history = samples(&[20.0, 60.0, 10.0]);
    state.last_host_sample_at = state.gpu_history.back().map(|sample| sample.at);
    let rows = render_pane(&state, 40, 16);
    let text = rows.join("\n");
    assert!(!text.contains("AVG"), "{text}");
    let start = rows
        .iter()
        .position(|row| row.contains(" GPU"))
        .expect(&text);
    assert!(rows[start].contains("10%"), "{text}");
    // The graph keeps drawing beside the NOW column.
    let graph = rows[start..start + 2].join("");
    assert!(graph.contains('█') || graph.contains('▁'), "{text}");
}

#[test]
fn short_prefill_burst_survives_a_later_zero_in_the_same_column() {
    use super::super::history::{resample_history, resample_history_with_peaks};
    let now = Instant::now();
    let mut history = VecDeque::from([
        TimedSample {
            at: now - Duration::from_secs(3),
            value: 1950.0,
        },
        TimedSample {
            at: now - Duration::from_secs(2),
            value: 0.0,
        },
    ]);
    // 7 columns cover 60 seconds; both observations fall inside the last
    // column. Latest-only sampling erased the entire prompt burst.
    assert_eq!(resample_history(&history, 7, now)[6], Some(0.0));
    assert_eq!(
        resample_history_with_peaks(&history, 7, now, true)[6],
        Some(1950.0)
    );
    // A real outage still breaks the line rather than holding the peak.
    history.push_back(TimedSample {
        at: now - Duration::from_secs(1),
        value: f64::NAN,
    });
    assert_eq!(resample_history_with_peaks(&history, 7, now, true)[6], None);
}
