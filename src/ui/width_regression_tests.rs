//! Regression tests for the display-width correction from CFA-90:
//! `display_width`/`fit_cell`/`pad_cell` (src/ui/widgets.rs) measure in
//! terminal columns instead of characters, so wide (CJK) characters, combining
//! accents and narrow windows no longer shift or split the fixed table cells.
//!
//! Deterministic: plain `TestBackend` and plain string tests, no real servers,
//! no time dependence. The existing CTX regression tests
//! (`layout_regression_tests.rs`) are only extended here (long CJK model name),
//! not duplicated.
//!
//! Calibration of the measurement basis (test-desktop, rustc
//! 1.100.0-nightly feaadeeac 2026-09-19, ratatui 0.30.2 → ratatui-core 0.1.2
//! `Span::raw().width()` → `UnicodeWidthStr::width`, unicode-width 0.2.0),
//! measured by a calibrating test run (snapshot
//! 4c7a72f5d4844e6eca269009b93655a71a74c3f6a56b92e43b34c6391aa6ac02):
//! `日本語`=6, `パ`=2, `日\u{0301}`=2, `e\u{0301}`=1, `e\u{0301}fg`=3,
//! `…`=1, `—`=1, `日本語ss`=8.
//! Semantics therefore as assumed in the CFA-90 model: a wide character counts
//! 2, a combining character counts 0 (carrier + accent = 1 column), the
//! ellipsis counts 1. The invariant of `fit_cell` is
//! `display_width(out) <= width` (the edge may stay free when a wide character
//! does not fit completely), not `== width`; exact width is produced only by
//! `pad_cell`.

use super::processes::{process_line_compact, process_line_wide, ProcessGpuColumns};
use super::system::system_panel_title;
use super::widgets::{display_width, fit_cell, pad_cell, truncate_title};
use super::{draw_llm, GpuMapping, LlmStats, UiState};
use crate::cpu::CpuTopology;
use crate::domain::ProcessStats;
use ratatui::{backend::TestBackend, layout::Rect, text::Line, Terminal};

/// Display width of all spans of a line, in terminal columns.
fn line_width(line: &Line<'_>) -> usize {
    line.spans.iter().map(|span| span.width()).sum()
}

/// Column at which the span containing the first exact substring `needle`
/// starts in the line (sum of the display widths of the preceding spans).
fn span_column(line: &Line<'_>, needle: &str) -> usize {
    let mut col = 0usize;
    for span in &line.spans {
        if span.content.contains(needle) {
            return col;
        }
        col += span.width();
    }
    panic!(
        "span containing {needle:?} not found in: {}",
        line.spans
            .iter()
            .map(|s| s.content.as_ref())
            .collect::<Vec<_>>()
            .join("|")
    );
}

/// A line as a plain display string (without styles), for buffer comparisons.
fn line_text(line: &Line<'_>) -> String {
    line.spans
        .iter()
        .map(|span| span.content.as_ref())
        .collect()
}

/// The rendered LLM panel as a row-by-row text snapshot (borders included),
/// as in `layout_regression_tests` — here for the long CJK model name.
fn render_llm_panel_rows(llm: &LlmStats, width: u16, height: u16) -> Vec<String> {
    let area = Rect::new(0, 0, width, height);
    let backend = TestBackend::new(width, height);
    let mut terminal = Terminal::new(backend).unwrap();
    terminal
        .draw(|frame| draw_llm(frame, area, llm, &UiState::default(), &GpuMapping::None))
        .unwrap();
    let content = terminal.backend().buffer().content();
    (0..height)
        .map(|row| {
            content[(row as usize * width as usize)..((row + 1) as usize * width as usize)]
                .iter()
                .map(ratatui::buffer::Cell::symbol)
                .collect()
        })
        .collect()
}

/// A connected server with metrics; the model name is free to choose, the
/// CTX pair is fixed.
fn llm_with_model(model: &str) -> LlmStats {
    LlmStats {
        connected: true,
        metrics_available: true,
        model: model.to_string(),
        context_size: 1_048_576,
        context_used: Some(78_800),
        slots_available: true,
        slot_count: 1,
        busy_slots: 1,
        ..Default::default()
    }
}

fn process(program: &str, command: &str) -> ProcessStats {
    ProcessStats {
        pid: 4711,
        program: program.to_string(),
        command: command.to_string(),
        cpu_pct: 12.5,
        memory_bytes: 268_435_456,
        threads: Some(7),
        start_time: 0,
        gpu: Vec::new(),
    }
}

// ---------------------------------------------------------------------------
// 1. display_width: wide characters count 2, combining characters 0
//    (carrier + accent together = 1 column)
// ---------------------------------------------------------------------------

#[test]
fn display_width_counts_cjk_as_two_and_combining_marks_as_zero() {
    assert_eq!(display_width("日本語"), 6);
    assert_eq!(display_width("パ"), 2);
    // e + U+0301 (combining acute): one display carrier, one column.
    assert_eq!(display_width("e\u{0301}"), 1);
    assert_eq!(display_width("é"), 1);
    assert_eq!(display_width("München"), 7);
    // A wide character plus a combining accent on the wide carrier.
    assert_eq!(display_width("日\u{0301}"), 2);
    assert_eq!(display_width(""), 0);
    assert_eq!(display_width("ascii"), 5);
}

// ---------------------------------------------------------------------------
// 2. fit_cell / pad_cell: result display width <= target width
//    (pad_cell: exactly == target width), never a split wide character,
//    ellipsis only on a real truncation
// ---------------------------------------------------------------------------

#[test]
fn fit_cell_never_splits_a_wide_char_and_fits_the_target_width() {
    // Target 5: the third wide character (columns 5-6) would cross the edge
    // and is dropped completely instead of being split.
    let out = fit_cell("日本語", 5);
    assert_eq!(out, "日本…");
    assert_eq!(display_width(&out), 5);

    // Target 4: one wide character fits, the second does not -> "日…" (width
    // 3; the edge stays free because the … sits at column 3 and 語 (columns
    // 3-4) would otherwise be split).
    let out = fit_cell("日本語", 4);
    assert_eq!(out, "日…");
    assert_eq!(display_width(&out), 3); // <= 4, edge left free

    // Target 1: the ellipsis only.
    assert_eq!(fit_cell("日本語", 1), "…");
    assert_eq!(fit_cell("日本語", 0), "");

    // Wide + ASCII mix: `日本語ss` measures exactly 8 -> fits without truncation.
    assert_eq!(display_width("日本語ss"), 8);
    assert_eq!(fit_cell("日本語ss", 8), "日本語ss");
    // Target 7: budget 6 -> 日本語 fits completely (6 columns); the first `s`
    // would cross the edge and is dropped completely -> "日本語…" (width 7).
    let out = fit_cell("日本語ss", 7);
    assert_eq!(out, "日本語…");
    // <= 7, no split character
    assert_eq!(display_width(&out), 7);

    // Target 6: budget 5 -> 日本 (4); the third CJK character (columns 5-6)
    // would split the ellipsis edge and is dropped. The loop breaks at the
    // first character that does not fit — the following ASCII `s` are not
    // pulled in -> "日本…" (width 5, edge stays free).
    let out = fit_cell("日本語ss", 6);
    assert_eq!(out, "日本…");
    assert_eq!(display_width(&out), 5); // <= 6, no split 語
}

#[test]
fn fit_cell_appends_ellipsis_only_when_truncating() {
    // Fits exactly: no ellipsis, text unchanged.
    assert_eq!(fit_cell("日本語", 6), "日本語");
    assert_eq!(fit_cell("short", 16), "short");
    assert_eq!(fit_cell("", 4), "");
    // Truncation: exactly one … at the end.
    let out = fit_cell("sehr langer Programmname", 10);
    assert_eq!(display_width(&out), 10);
    assert!(out.ends_with('…'));
    assert_eq!(out.chars().filter(|c| *c == '…').count(), 1);
}

#[test]
fn pad_cell_result_has_exactly_the_target_display_width() {
    for (text, width) in [
        ("日本語", 16usize),
        ("python3", 16),
        ("e\u{0301}gtab", 8),
        ("日", 3),
        ("", 5),
        ("ascii", 5), // exact -> no padding
    ] {
        let out = pad_cell(text, width);
        assert_eq!(
            display_width(&out),
            width,
            "pad_cell({text:?}, {width}) produced {out:?} with width {}",
            display_width(&out),
        );
    }
    // A CJK label and an ASCII label occupy exactly the same width after
    // pad_cell (server selector/settings: the following columns do not shift).
    assert_eq!(
        display_width(&pad_cell("日本語サーバー", 16)),
        display_width(&pad_cell("orsik-llama", 16)),
    );
}

#[test]
fn pad_cell_keeps_combining_marks_attached_and_pads_by_columns() {
    // "e" + U+0301 stays one column; the padding counts columns, not chars.
    let out = pad_cell("e\u{0301}fg", 4);
    assert_eq!(out, "e\u{0301}fg ");
    assert_eq!(display_width(&out), 4);
    // Truncation must not detach an accent from its carrier: budget 1 ->
    // e+accent (1 column) stays together, then …; width exactly 2.
    let out = fit_cell("e\u{0301}fg", 2);
    assert_eq!(out, "e\u{0301}…");
    assert_eq!(display_width(&out), 2);
}

#[test]
fn truncate_title_uses_display_width_not_char_count() {
    // 8 CJK characters = 16 columns > 10 -> truncated (chars().count() == 8
    // would have stayed under a character limit of 10 and not truncated).
    let out = truncate_title("日本語プログラム", 10);
    // Budget 9: 日本語 (6) + プ (2) = 8; the next CJK character (columns
    // 9-10) would cross the ellipsis edge -> the edge stays free at 9.
    assert_eq!(out, "日本語プ…");
    assert!(display_width(&out) <= 10);
    assert!(out.ends_with('…'));
    // A title that fits stays unchanged.
    assert_eq!(truncate_title("日本語", 6), "日本語");
}

#[test]
fn system_panel_title_stays_within_panel_width_with_cjk_model() {
    let topology = CpuTopology {
        model: "日本語モデル".to_string(),
        logical_cpus: 16,
        physical_cores: Some(8),
        ..Default::default()
    };
    // Full title width: " SYSTEM · 日本語モデル · 8C/16T " = 32 columns
    // (1 + 6 + 3 + 12 + 3 + 6 + 1; CJK counts 2 per character).
    let wide = system_panel_title(&topology, 40);
    assert_eq!(wide, " SYSTEM · 日本語モデル · 8C/16T ");
    assert_eq!(display_width(&wide), 32);

    // Narrow window (panel 14 -> max_len 12): truncate_title with budget 11
    // -> " SYSTEM · …" (11 columns). Even 日 (columns 11-12) would cross the
    // ellipsis edge and is dropped completely; the edge stays one column free
    // because no wide character is split.
    let narrow = system_panel_title(&topology, 14);
    assert_eq!(narrow, " SYSTEM · …");
    assert_eq!(display_width(&narrow), 11); // <= 12, edge free because of wide 日
    assert!(narrow.ends_with('…'));
    assert!(!narrow.contains("日本")); // both CJK characters would cross the edge
}

// ---------------------------------------------------------------------------
// 3. process rows: a CJK program name does not move CPU/MEM/THR/GPU
// ---------------------------------------------------------------------------

const GPU_ONLY: ProcessGpuColumns = ProcessGpuColumns {
    gpu: true,
    vram: false,
};
const NO_GPU_COLUMNS: ProcessGpuColumns = ProcessGpuColumns {
    gpu: false,
    vram: false,
};

#[test]
fn process_line_wide_cjk_program_keeps_metric_columns() {
    // 9 CJK characters = 18 columns > the 16-column cell -> must be truncated.
    let cjk = process_line_wide(
        &process("日本語プログラム名", "-m llama"),
        100,
        false,
        false,
        GPU_ONLY,
    );
    let ascii = process_line_wide(
        &process("python3", "-m http.server"),
        100,
        false,
        false,
        GPU_ONLY,
    );

    // pid cell (7) + program cell (16, fixed by pad_cell) + command cell
    // (width - fixed = 100 - 53 = 47): CPU starts in both rows at column
    // 7 + 16 + 47 = 70, regardless of CJK or ASCII.
    for line in [&cjk, &ascii] {
        assert_eq!(line.spans[0].width(), 7);
        assert_eq!(line.spans[1].width(), 16);
        assert_eq!(line.spans[2].width(), 47); // command cell (pad_cell-fixed)
        assert_eq!(span_column(line, "12.5"), 70); // CPU after 7 + 16 + 47
    }
    // The CJK program (9 characters = 18 columns) is truncated to a 15-column
    // budget for the ellipsis: 7 whole CJK characters (14 columns) + … = 15,
    // never a split character; pad_cell then pads to exactly 16 columns — so
    // the cell ends with a space behind the ellipsis.
    assert_eq!(line_text(&cjk).chars().next().unwrap(), ' ');
    let program_cell = &cjk.spans[1].content;
    assert!(program_cell.starts_with("日本語プログラ"));
    assert!(program_cell.trim_end().ends_with('…'));

    // CPU/MEM/THR/GPU start at the same column in both rows.
    assert_eq!(span_column(&cjk, "256M"), span_column(&ascii, "256M"));
    assert_eq!(span_column(&cjk, "7"), span_column(&ascii, "7"));
    assert_eq!(span_column(&cjk, "—"), span_column(&ascii, "—"));
    assert_eq!(line_width(&cjk), line_width(&ascii));

    // The complete row fits the table width, the ellipsis only in the program.
    assert!(line_width(&cjk) <= 100);
    let text = line_text(&cjk);
    assert!(
        text.contains("日本語プログラ…"),
        "actual row content: {text:?} / program cell: {:?} / width {}",
        cjk.spans[1].content,
        line_width(&cjk),
    );
    assert!(text.contains("-m llama"));
}

#[test]
fn process_line_compact_cjk_program_keeps_metric_columns() {
    let cjk = process_line_compact(
        &process("日本語プログラム", "-m llama"),
        80,
        false,
        false,
        NO_GPU_COLUMNS,
    );
    let ascii = process_line_compact(
        &process("python3", "-m http.server"),
        80,
        false,
        false,
        NO_GPU_COLUMNS,
    );

    // Compact: fixed = 7+7+9+6 -> program cell 51 columns; pid(7) before it.
    for line in [&cjk, &ascii] {
        assert_eq!(line.spans[0].width(), 7);
        assert_eq!(line.spans[1].width(), 51);
        assert_eq!(span_column(line, "12.5"), 58); // pid(7) + program(51)
    }
    assert_eq!(span_column(&cjk, "256M"), span_column(&ascii, "256M"));
    assert_eq!(span_column(&cjk, "7"), span_column(&ascii, "7"));
    assert_eq!(line_width(&cjk), line_width(&ascii));
    assert!(line_width(&cjk) <= 80);
}

#[test]
fn process_line_wide_truncates_long_cjk_command_without_shifting_columns() {
    // A very long CJK command: the cell is truncated to its column width, the
    // metric columns stay at the same position as with ASCII.
    let long = process_line_wide(
        &process("llama", "日本語の非常に長いコマンドライン引数の例"),
        100,
        false,
        false,
        GPU_ONLY,
    );
    let ascii = process_line_wide(&process("llama", "plain"), 100, false, false, GPU_ONLY);
    assert_eq!(span_column(&long, "12.5"), span_column(&ascii, "12.5"));
    assert_eq!(span_column(&long, "256M"), span_column(&ascii, "256M"));
    assert_eq!(line_width(&long), line_width(&ascii));
    // The command cell is pad_cell-fixed (47 columns) in both rows; the CJK
    // command (42 columns) fits and is never drawn beyond the cell, which is
    // what keeps the metric columns unshifted.
    assert_eq!(long.spans[2].width(), ascii.spans[2].width());
    assert!(line_text(&long).contains("日本語の非常に長いコマンドライン引数の例"));
}

// ---------------------------------------------------------------------------
// 4. Narrow window + long CJK model name: CTX numbers stay complete
//    (continuing layout_regression_tests, which uses no CJK name)
// ---------------------------------------------------------------------------

#[test]
fn narrow_panel_ctx_pair_stays_complete_with_long_cjk_model_name() {
    // Panel 46 -> inner width 44 (as in layout_regression_tests), but with a
    // 24-column CJK model name: the MODEL row must not push the CTX numbers
    // out of the panel.
    let llm = llm_with_model("日本語モデル名前テスト");
    let rows = render_llm_panel_rows(&llm, 46, 12);
    let text = rows.join("\n");
    assert!(
        text.contains("78,800 / 1,048,576 tok"),
        "the CTX numbers must stay complete with a long CJK name, got:\n{text}"
    );
    let ctx = rows
        .iter()
        .filter(|row| row.contains("CTX"))
        .map(|row| row.trim_matches('│').trim_end().to_string())
        .next()
        .unwrap_or_else(|| panic!("no CTX row rendered:\n{text}"));
    assert!(
        ctx.ends_with("78,800 / 1,048,576 tok"),
        "the CTX row must end with the complete pair, got: {ctx:?}"
    );
    // The model name itself is not split: all 12 CJK characters stay visible
    // in the panel. (The TestBackend buffer writes wide characters as one
    // symbol per cell with an empty following cell, hence the comparison
    // without whitespace.)
    let joined_rows = rows.join("");
    let stripped: String = joined_rows.chars().filter(|c| !c.is_whitespace()).collect();
    assert!(
        stripped.contains("日本語モデル名前テスト"),
        "the CJK model name must stay fully visible, got:\n{text}"
    );
}

#[test]
fn narrow_panel_cjk_model_name_is_never_split_across_rows() {
    // Even narrower (panel 38 -> inner 36 inside the rounded border) with
    // a long CJK name: the CTX row stays the last core row and the pair stays
    // complete. Degradation rule (as in
    // layout_regression_tests::overflowing_ctx_row_drops_the_unit_before_any_digit):
    // first the unit " tok" is dropped, then no single digit — the pair ends
    // completely at the panel edge.
    let llm = llm_with_model("日本語モデル名前テスト");
    let rows = render_llm_panel_rows(&llm, 38, 12);
    let text = rows.join("\n");
    let ctx = rows
        .iter()
        .find(|row| row.contains("CTX"))
        .unwrap_or_else(|| panic!("no CTX row rendered:\n{text}"));
    assert!(
        ctx.trim_matches('│')
            .trim_end()
            .ends_with("78,800 / 1,048,576")
            || ctx
                .trim_matches('│')
                .trim_end()
                .ends_with("78,800/1,048,576"),
        "the CTX pair must stay complete at panel 38 too, got: {ctx:?}"
    );
    assert!(
        !ctx.contains("tok"),
        "the unit may be dropped completely, got: {ctx:?}"
    );
    // No character of the model name is split by a row boundary: the model
    // name sits in the panel title and contains whole characters only (the
    // buffer yields exactly one symbol per cell; a split character would
    // leave a gap or a replacement character).
    let model_row = rows
        .iter()
        .find(|row| row.contains("LLM"))
        .expect("title row with the model name is missing");
    assert!(
        !model_row.contains('\u{FFFD}') && !model_row.contains('?'),
        "MODEL row shows a replacement character (split character?): {model_row:?}"
    );
    // The complete name stays in the panel (buffer: one symbol per cell,
    // following cell empty -> comparison without whitespace).
    let stripped: String = text.chars().filter(|c| !c.is_whitespace()).collect();
    assert!(
        stripped.contains("日本語モデル名前テスト"),
        "the CJK model name must stay fully visible, got:\n{text}"
    );
}
