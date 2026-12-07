//! CFA-58 (CFA-39-U1): TestBackend baseline of the current state of the
//! multi-server selector (`draw_server_selector`) for evaluation points 3.3
//! (sample age / "stale data") and 3.1 (displaying the server limit) in
//! `docs/UX_EVALUATION.md`.
//!
//! Pure test work: these tests change no product behavior and rate no UX —
//! they pin only what is *actually rendered today*, so the current-state
//! claims of the CFA-39 evaluation are backed by real, deterministic gates.
//!
//! Covered proofs:
//! 1. A server that is not answering (offline) shows its sample age as
//!    "… ago" (column check of the detail row), never an invented number.
//! 2. A server that never answered invents no freshness: no "0 ms", no
//!    "S 0/0" — the age and slot cells stay "—".
//! 3. With more than 16 configured endpoints the selector shows the block
//!    "NOT MONITORED · server limit reached (N)" with the exact count, names
//!    every unmonitored endpoint, and the monitored part (all 16 servers)
//!    stays fully visible.
//!
//! Existing coverage (referenced, not duplicated, all in `src/ui/` tests):
//! - `server_selector_shows_measurement_age_and_interval`:
//!   "2.4 s ago" for a stale server, "—" for a never-measured server.
//! - `server_selector_renders_unavailable_slots_without_a_fake_zero`:
//!   "S —/—" instead of an invented "S 0/0" for a connected,
//!   metrics-only server.
//! - `server_selector_keeps_the_not_monitored_block_visible_when_scrolled` and
//!   `server_selector_overflow_continuation_counts_missing_entries_exactly`:
//!   the overflow block stays visible while scrolling; the continuation count
//!   "… N more not monitored" is exact.
//!
//! Deterministic: plain `ratatui::backend::TestBackend`, no network access, no
//! real inference servers, no time dependence (every age is written into the
//! fixture as a fixed `age_ms`).

use super::{draw_server_selector, ServerSummary};
use crate::domain::ServerSpec;
use ratatui::{backend::TestBackend, layout::Rect, Terminal};

/// Render the selector and return the buffer row by row, so each server's
/// concrete detail row (slots, CTX, tok/s, sample age) can be checked — not
/// just "somewhere in the popup".
fn render_selector_rows(servers: &[ServerSummary], selected: &str, area: Rect) -> Vec<String> {
    let backend = TestBackend::new(area.width, area.height);
    let mut terminal = Terminal::new(backend).unwrap();
    terminal
        .draw(|frame| draw_server_selector(frame, area, servers, selected, 0, &[]))
        .unwrap();
    let width = area.width as usize;
    terminal
        .backend()
        .buffer()
        .content
        .chunks(width)
        .map(|row| row.iter().map(ratatui::buffer::Cell::symbol).collect())
        .collect()
}

/// Render the selector with the overflow list as one contiguous string.
fn render_selector_text(
    servers: &[ServerSummary],
    selected: &str,
    overflow: &[ServerSpec],
    area: Rect,
) -> String {
    let backend = TestBackend::new(area.width, area.height);
    let mut terminal = Terminal::new(backend).unwrap();
    terminal
        .draw(|frame| draw_server_selector(frame, area, servers, selected, 0, overflow))
        .unwrap();
    terminal
        .backend()
        .buffer()
        .content
        .iter()
        .map(ratatui::buffer::Cell::symbol)
        .collect()
}

/// Fixture: a server with a fixed sample age (`age_ms`) and no interval EMA,
/// so the "not answering -> age ago" branch is hit deterministically.
fn offline_with_age(key: &str, age_ms: u64) -> ServerSummary {
    ServerSummary {
        key: key.to_string(),
        endpoint: format!("http://127.0.0.1:{}", 8100 + key.len()),
        label: key.to_string(),
        connected: false,
        age_ms: Some(age_ms),
        ..Default::default()
    }
}

/// The detail row of the selector entry labelled `label` (the row after the
/// header row that carries the label in the marker/label column).
fn detail_row<'a>(rows: &'a [String], label: &str) -> &'a str {
    let pos = rows
        .iter()
        .position(|row| {
            row.find(label).is_some_and(|byte| {
                let start = row[..byte].chars().count();
                let chars: Vec<char> = row.chars().collect();
                start >= 3
                    && matches!(chars[start - 3], '>' | ' ')
                    && matches!(chars[start - 2], '*' | ' ')
                    && chars[start - 1] == ' '
            })
        })
        .unwrap_or_else(|| panic!("no selector entry for {label}: {rows:?}"));
    rows.get(pos + 1)
        .map(String::as_str)
        .unwrap_or_else(|| panic!("detail row for {label} is missing: {rows:?}"))
}

/// The content of a detail row without the popup border (`│`) and padding, so
/// an end-of-row check hits the last cell actually printed instead of the
/// border line.
fn detail_tail(row: &str) -> String {
    row.trim_end().trim_end_matches('│').trim_end().to_string()
}

/// Proof 1: an offline server (last successful measurement known, currently
/// not answering) shows its sample age as "… ago" in the detail row — in both
/// the seconds and the minutes format — and never an invented value like
/// "0 ms".
#[test]
fn baseline_offline_server_shows_age_as_ago_never_a_fabricated_value() {
    let area = Rect::new(0, 0, 80, 20);
    let servers = vec![
        offline_with_age("offsec", 45_000), // -> "45.0 s ago"
        offline_with_age("offmin", 75_000), // -> "1m 15s ago"
    ];
    let rows = render_selector_rows(&servers, "offsec", area);

    let offsec_detail = detail_row(&rows, "offsec");
    assert!(
        offsec_detail.contains("45.0 s ago"),
        "an offline server must show its sample age as '45.0 s ago': {rows:?}"
    );
    assert!(
        detail_tail(offsec_detail).ends_with("ago"),
        "the age cell must end with 'ago' (no invented value behind it): {offsec_detail:?}"
    );

    let offmin_detail = detail_row(&rows, "offmin");
    assert!(
        offmin_detail.contains("1m 15s ago"),
        "the minutes format of the sample age is missing: {rows:?}"
    );
    assert!(
        detail_tail(offmin_detail).ends_with("ago"),
        "the age cell must end with 'ago': {offmin_detail:?}"
    );

    let text: String = rows.join("\n");
    assert!(
        !text.contains("0 ms"),
        "an offline server must not show an invented '0 ms': {text}"
    );
}

/// Proof 2: a server that never answered (`age_ms = None`, no `/slots`, no
/// telemetry) invents neither freshness nor capacity: age cell "—", slots
/// "—/—", no "0 ms" and no "S 0/0" anywhere. (The phase cell "—" instead of a
/// guessed "IDLE" is already pinned by
/// `server_selector_shows_activity_phase_per_server`.)
#[test]
fn baseline_never_answering_server_fabricates_no_freshness_or_counts() {
    let area = Rect::new(0, 0, 80, 20);
    let never = ServerSummary {
        key: "never".to_string(),
        endpoint: "http://10.0.0.99:8080".to_string(),
        label: "never".to_string(),
        connected: false,
        ..Default::default()
    };
    let rows = render_selector_rows(&[never], "never", area);
    let detail = detail_row(&rows, "never");

    assert!(
        detail.contains("S —/—"),
        "unknown slots must stay '—/—', not '0/0': {rows:?}"
    );
    assert!(
        detail_tail(detail).ends_with('—'),
        "the age cell of a server that never answered must be '—': {detail:?}"
    );

    let text: String = rows.join("\n");
    assert!(!text.contains("0 ms"), "invented '0 ms': {text}");
    assert!(!text.contains("S 0/0"), "invented slots 'S 0/0': {text}");
}

/// Proof 3: 16 monitored servers plus 4 configured-but-unmonitored endpoints
/// (`MAX_MONITORED_SERVERS = 16`): the selector shows the block "NOT MONITORED
/// · server limit reached (4)" with the exact count, names every unmonitored
/// endpoint, and all 16 monitored servers stay fully visible. (That the block
/// stays pinned while scrolling and that the continuation count is exact is
/// already pinned by
/// `server_selector_keeps_the_not_monitored_block_visible_when_scrolled` and
/// `server_selector_overflow_continuation_counts_missing_entries_exactly`.)
#[test]
fn baseline_overflow_shows_server_limit_block_with_exact_count_and_keeps_monitored_list() {
    let servers: Vec<ServerSummary> = (0..16)
        .map(|i| ServerSummary {
            key: format!("s{i:02}"),
            endpoint: format!("http://127.0.0.1:{}", 8080 + i),
            label: format!("s{i:02}"),
            connected: true,
            slots_available: true,
            busy_slots: 1,
            slot_count: 4,
            ..Default::default()
        })
        .collect();
    let overflow: Vec<ServerSpec> = (11..15)
        .map(|i| ServerSpec {
            key: format!("o{i}"),
            endpoint: format!("http://10.0.0.{i}:8080"),
            identity: None,
        })
        .collect();

    // 80x44: popup height 40, inner 38; the overflow block (5 rows) is pinned
    // and the server list (32 rows) fits the viewport completely, so the
    // monitored part stays fully visible.
    let area = Rect::new(0, 0, 80, 44);
    let text = render_selector_text(&servers, "s00", &overflow, area);

    assert!(
        text.contains("NOT MONITORED · server limit reached (4)"),
        "the overflow header with the exact count is missing:\n{text}"
    );
    for i in 11..15 {
        let endpoint = format!("10.0.0.{i}:8080");
        assert!(
            text.contains(&endpoint),
            "unmonitored endpoint {endpoint} must be listed by name:\n{text}"
        );
    }
    assert_eq!(
        text.matches("not monitored — limit reached").count(),
        4,
        "each of the 4 overflow endpoints must be marked as unmonitored:\n{text}"
    );
    for i in 0..16 {
        let label = format!("s{i:02}");
        assert!(
            text.contains(&label),
            "monitored server {label} must remain visible:\n{text}"
        );
    }
    assert!(
        text.contains("1/16"),
        "the position indicator must report the 16 monitored servers:\n{text}"
    );
}
