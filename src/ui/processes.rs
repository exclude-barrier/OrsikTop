//! Extracted from the former monolithic `ui.rs`. Behavior-preserving split.
use std::collections::{HashMap, HashSet};

use ratatui::{
    layout::Rect,
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::Paragraph,
    Frame,
};

use super::widgets::panel_block;
use super::widgets::{compact_memory, fit_cell, gpu_cell, pad_cell, thread_cell};
use super::{
    ProcessDisplayRow, ProcessGroup, ProcessHeaderHit, ProcessRowTarget, ProcessRowsHit,
    ProcessSortKey, UiState, DIVIDER, GPU_ACCENT, MUTED, ORANGE, PROCESS_SELECTED_BG, PROC_ACCENT,
    WHITE, YELLOW,
};
use crate::domain::{ProcessIdentity, ProcessStats};

pub(super) fn process_row_target(row: &ProcessDisplayRow<'_>) -> ProcessRowTarget {
    match row {
        ProcessDisplayRow::Process { process, .. } => ProcessRowTarget::Process(process.identity()),
        ProcessDisplayRow::Group { program, .. } => ProcessRowTarget::Group((*program).to_string()),
    }
}

#[cfg(test)]
pub(super) fn grouped_process_rows<'a>(
    processes: &'a [ProcessStats],
    key: ProcessSortKey,
    descending: bool,
    pinned_pid: Option<ProcessIdentity>,
    expanded_groups: &HashSet<String>,
) -> (Option<&'a ProcessStats>, Vec<ProcessDisplayRow<'a>>) {
    grouped_process_rows_filtered(
        processes,
        key,
        descending,
        pinned_pid,
        expanded_groups,
        None,
    )
}

pub(super) fn grouped_process_rows_filtered<'a>(
    processes: &'a [ProcessStats],
    key: ProcessSortKey,
    descending: bool,
    pinned_pid: Option<ProcessIdentity>,
    expanded_groups: &HashSet<String>,
    search_query: Option<&str>,
) -> (Option<&'a ProcessStats>, Vec<ProcessDisplayRow<'a>>) {
    let (mut pinned, mut unpinned) =
        sorted_processes_with_pin(processes, key, descending, pinned_pid);
    if let Some(query) = search_query {
        if pinned.is_some_and(|process| !process_matches_search(process, query)) {
            pinned = None;
        }
        unpinned.retain(|process| process_matches_search(process, query));
    }
    let mut by_program = HashMap::<&str, Vec<&ProcessStats>>::new();
    for process in unpinned {
        by_program
            .entry(process_group_key(process, search_query))
            .or_default()
            .push(process);
    }

    let mut groups = by_program
        .into_iter()
        .map(|(program, members)| ProcessGroup {
            program,
            cpu_pct: members.iter().map(|process| process.cpu_pct).sum(),
            memory_bytes: members.iter().map(|process| process.memory_bytes).sum(),
            gpu_bytes: members
                .iter()
                .map(|process| process.gpu_bytes())
                .fold(0, u64::saturating_add),
            vram_bytes: members
                .iter()
                .filter_map(|process| process.vram_bytes())
                .reduce(u64::saturating_add),
            // Aggregate only when every member's thread count is known: a
            // partial sum would present an unknown as a verified total.
            threads: members
                .iter()
                .map(|process| process.threads)
                .collect::<Option<Vec<_>>>()
                .map(|counts| counts.into_iter().sum()),
            min_pid: members.iter().map(|process| process.pid).min().unwrap_or(0),
            members,
        })
        .collect::<Vec<_>>();

    groups.sort_by(|a, b| {
        let ordering = match key {
            ProcessSortKey::Pid => a.min_pid.cmp(&b.min_pid),
            ProcessSortKey::Program => a.program.cmp(b.program),
            ProcessSortKey::Cpu => a.cpu_pct.total_cmp(&b.cpu_pct),
            ProcessSortKey::Memory => a.memory_bytes.cmp(&b.memory_bytes),
            ProcessSortKey::Threads => a.threads.cmp(&b.threads),
        };
        let ordering = if descending {
            ordering.reverse()
        } else {
            ordering
        };
        ordering
            .then_with(|| a.program.cmp(b.program))
            .then_with(|| a.min_pid.cmp(&b.min_pid))
    });

    let mut rows = Vec::new();
    for group in groups {
        if group.members.len() == 1 {
            rows.push(ProcessDisplayRow::Process {
                process: group.members[0],
                child: false,
            });
            continue;
        }

        let expanded = expanded_groups.contains(group.program);
        rows.push(ProcessDisplayRow::Group {
            program: group.program,
            count: group.members.len(),
            cpu_pct: group.cpu_pct,
            memory_bytes: group.memory_bytes,
            gpu_bytes: group.gpu_bytes,
            vram_bytes: group.vram_bytes,
            threads: group.threads,
            expanded,
        });
        if expanded {
            rows.extend(
                group
                    .members
                    .into_iter()
                    .map(|process| ProcessDisplayRow::Process {
                        process,
                        child: true,
                    }),
            );
        }
    }

    (pinned, rows)
}

/// Name of the folded group that collects operating-system daemons.
pub(super) const OS_SERVICES_GROUP: &str = "system services";

/// The group a process is listed under: its program name, or the shared
/// system-services group for an OS daemon. A search lists every match under
/// its own name, so nothing it found hides in a folded group.
pub(super) fn process_group_key<'a>(
    process: &'a ProcessStats,
    search_query: Option<&str>,
) -> &'a str {
    let searching = search_query.is_some_and(|query| !query.trim().is_empty());
    if !searching && is_os_service(&process.program) {
        OS_SERVICES_GROUP
    } else {
        process.program.as_str()
    }
}

/// Init, session and logging daemons of Linux (and WSL) and the core
/// services of Windows: processes a user rarely looks for, which otherwise
/// fill the list around the programs that matter. Names are matched as the
/// kernel reports them (Linux truncates to 15 characters), Windows names
/// case-insensitively and with or without `.exe`.
pub(super) fn is_os_service(program: &str) -> bool {
    const LINUX_PREFIXES: &[&str] = &["init-systemd(", "systemd", "Relay(", "(sd-pam)"];
    const LINUX: &[&str] = &[
        "init",
        "agetty",
        "login",
        "cron",
        "crond",
        "atd",
        "dbus-daemon",
        "dbus-broker",
        "dbus-broker-lau",
        "polkitd",
        "rsyslogd",
        "SessionLeader",
        "snapd",
        "udisksd",
        "upowerd",
        "unattended-upgr",
        "packagekitd",
        "ModemManager",
        "NetworkManager",
        "wpa_supplicant",
        "avahi-daemon",
        "accounts-daemon",
        "irqbalance",
        "chronyd",
        "kthreadd",
        "plan9",
    ];
    const WINDOWS: &[&str] = &[
        "system",
        "registry",
        "system idle process",
        "secure system",
        "memory compression",
        "smss",
        "csrss",
        "wininit",
        "winlogon",
        "services",
        "lsass",
        "lsaiso",
        "svchost",
        "fontdrvhost",
        "dwm",
        "spoolsv",
        "sihost",
        "ctfmon",
        "taskhostw",
        "runtimebroker",
        "dllhost",
        "conhost",
        "wmiprvse",
        "searchindexer",
        "audiodg",
        "wudfhost",
        "msmpeng",
        "nissrv",
        "securityhealthservice",
        "lsm",
    ];
    if LINUX_PREFIXES
        .iter()
        .any(|prefix| program.starts_with(prefix))
        || LINUX.contains(&program)
    {
        return true;
    }
    // Windows reports its kernel pseudo-processes without `.exe` and every
    // service with it; a bare `dwm` or `system` is a Linux program.
    const WINDOWS_KERNEL: &[&str] = &[
        "System",
        "Registry",
        "System Idle Process",
        "Secure System",
        "Memory Compression",
    ];
    if WINDOWS_KERNEL.contains(&program) {
        return true;
    }
    let lower = program.to_ascii_lowercase();
    lower
        .strip_suffix(".exe")
        .is_some_and(|stem| WINDOWS.contains(&stem))
}

pub(super) fn take_pinned_group_rows<'a>(
    rows: &mut Vec<ProcessDisplayRow<'a>>,
    pinned_group: Option<&str>,
) -> Vec<ProcessDisplayRow<'a>> {
    let Some(group_name) = pinned_group else {
        return Vec::new();
    };
    let Some(index) = rows.iter().position(|row| {
        matches!(
            row,
            ProcessDisplayRow::Group { program, .. } if *program == group_name
        )
    }) else {
        return Vec::new();
    };

    let mut pinned = vec![rows.remove(index)];
    while index < rows.len() {
        let is_child = matches!(
            rows.get(index),
            // Children directly follow their expanded group row.
            Some(ProcessDisplayRow::Process { child: true, .. })
        );
        if !is_child {
            break;
        }
        pinned.push(rows.remove(index));
    }
    pinned
}

pub(super) fn draw_processes(
    frame: &mut Frame,
    area: Rect,
    processes: &[ProcessStats],
    state: &mut UiState,
) {
    state.process_pane = Some(area);
    let search_query = state.process_search_query().map(str::to_string);
    let (pinned, mut rows) = grouped_process_rows_filtered(
        processes,
        state.process_sort_key,
        state.process_sort_desc,
        state.process_pinned_pid,
        &state.expanded_process_groups,
        search_query.as_deref(),
    );
    let pinned_group_name = state.process_pinned_group.clone();
    let pinned_group_rows = take_pinned_group_rows(&mut rows, pinned_group_name.as_deref());
    state.process_display_total = rows.len();

    let visible = area.height.saturating_sub(3) as usize;
    let pinned_rows =
        usize::from(pinned.is_some() && visible > 0).saturating_add(pinned_group_rows.len());
    let scroll_visible = visible.saturating_sub(pinned_rows);
    state.process_scroll_visible = scroll_visible;
    let max_start = rows.len().saturating_sub(scroll_visible);
    let start = state.process_scroll.min(max_start);
    state.process_scroll = start;
    let end = start.saturating_add(scroll_visible).min(rows.len());

    let sort_name = process_sort_name(state.process_sort_key);
    let sort_arrow = if state.process_sort_desc {
        "↓"
    } else {
        "↑"
    };
    let process_total = processes.len();
    let matched_process_total = search_query
        .as_deref()
        .map(|query| {
            processes
                .iter()
                .filter(|process| process_matches_search(process, query))
                .count()
        })
        .unwrap_or(process_total);
    let process_count = if search_query.is_some() {
        format!("{matched_process_total}/{process_total} PROC")
    } else {
        format!("{process_total} PROC")
    };
    let search_title = if state.process_search_open || search_query.is_some() {
        format!(" · /{}", fit_cell(&state.process_search_query, 18))
    } else {
        String::new()
    };
    let row_total = rows.len();
    let range = if scroll_visible == 0 || rows.is_empty() {
        "0".to_string()
    } else {
        format!("{}–{}", start + 1, end)
    };
    let title = if process_total == 0 {
        format!(" PROCESSES{search_title} · SORT {sort_name} {sort_arrow} · 0 ")
    } else if let Some(process) = pinned {
        format!(
            " PROCESSES{search_title} · PIN {} · SORT {sort_name} {sort_arrow} · {range}/{row_total} · {process_count} ",
            process.pid
        )
    } else if let Some(program) = state
        .process_pinned_group
        .as_deref()
        .filter(|_| !pinned_group_rows.is_empty())
    {
        format!(
            " PROCESSES{search_title} · PIN GROUP {program} · SORT {sort_name} {sort_arrow} · {range}/{row_total} · {process_count} "
        )
    } else {
        format!(
            " PROCESSES{search_title} · SORT {sort_name} {sort_arrow} · {range}/{row_total} · {process_count} "
        )
    };

    let block = panel_block(title.clone(), PROC_ACCENT);
    let inner = block.inner(area);
    frame.render_widget(block, area);

    if inner.width < 30 || inner.height < 2 {
        return;
    }

    let has_scrollbar = rows.len() > scroll_visible && scroll_visible > 0;
    let table_width = inner.width.saturating_sub(u16::from(has_scrollbar));
    let wide = table_width >= 96;
    let columns = ProcessGpuColumns::for_table(table_width, processes);
    let header = if wide {
        process_header_wide(
            table_width as usize,
            state.process_sort_key,
            state.process_sort_desc,
            columns,
        )
    } else {
        process_header_compact(
            table_width as usize,
            state.process_sort_key,
            state.process_sort_desc,
            columns,
        )
    };
    frame.render_widget(
        Paragraph::new(header),
        Rect::new(inner.x, inner.y, table_width, 1),
    );
    state.process_header_hits = process_header_hits(inner, table_width, wide, columns);

    let body = Rect::new(
        inner.x,
        inner.y.saturating_add(1),
        table_width,
        inner.height.saturating_sub(1),
    );

    let mut visible_rows = Vec::with_capacity(visible);
    if let Some(process) = pinned {
        visible_rows.push(ProcessDisplayRow::Process {
            process,
            child: false,
        });
    }
    visible_rows.extend(pinned_group_rows.iter().cloned());
    visible_rows.extend(rows.iter().skip(start).take(scroll_visible).cloned());

    state.process_rows = Some(ProcessRowsHit {
        rect: body,
        targets: visible_rows.iter().map(process_row_target).collect(),
    });

    let mut lines = Vec::with_capacity(visible);
    for row in visible_rows {
        match row {
            ProcessDisplayRow::Process { process, child } => {
                let is_selected = state.process_selected_pid == Some(process.identity())
                    || state.process_pinned_pid == Some(process.identity());
                lines.push(if wide {
                    process_line_wide(process, table_width as usize, is_selected, child, columns)
                } else {
                    process_line_compact(process, table_width as usize, is_selected, child, columns)
                });
            }
            ProcessDisplayRow::Group {
                program,
                count,
                cpu_pct,
                memory_bytes,
                gpu_bytes,
                vram_bytes,
                threads,
                expanded,
            } => {
                let is_selected = state.process_selected_group.as_deref() == Some(program)
                    || state.process_pinned_group.as_deref() == Some(program);
                lines.push(if wide {
                    process_group_line_wide(
                        program,
                        count,
                        cpu_pct,
                        memory_bytes,
                        gpu_bytes,
                        vram_bytes,
                        threads,
                        expanded,
                        is_selected,
                        table_width as usize,
                        columns,
                    )
                } else {
                    process_group_line_compact(
                        program,
                        count,
                        cpu_pct,
                        memory_bytes,
                        vram_bytes,
                        threads,
                        expanded,
                        is_selected,
                        table_width as usize,
                        columns,
                    )
                });
            }
        }
    }

    if lines.is_empty() {
        let message = search_query
            .as_deref()
            .map(|query| format!(" no processes match /{query}"))
            .unwrap_or_else(|| " waiting for process samples…".to_string());
        lines.push(Line::from(Span::styled(
            message,
            Style::default().fg(MUTED),
        )));
    }

    frame.render_widget(Paragraph::new(lines), body);

    if has_scrollbar {
        draw_process_scrollbar(
            frame,
            Rect::new(
                inner.x.saturating_add(inner.width.saturating_sub(1)),
                body.y.saturating_add(pinned_rows as u16),
                1,
                body.height.saturating_sub(pinned_rows as u16),
            ),
            start,
            scroll_visible,
            rows.len(),
        );
    }
}

pub(super) fn sorted_processes(
    processes: &[ProcessStats],
    key: ProcessSortKey,
    descending: bool,
) -> Vec<&ProcessStats> {
    let mut sorted = processes.iter().collect::<Vec<_>>();
    sorted.sort_by(|a, b| {
        let ordering = match key {
            ProcessSortKey::Pid => a.pid.cmp(&b.pid),
            ProcessSortKey::Program => a.program.cmp(&b.program),
            ProcessSortKey::Cpu => a.cpu_pct.total_cmp(&b.cpu_pct),
            ProcessSortKey::Memory => a.memory_bytes.cmp(&b.memory_bytes),
            ProcessSortKey::Threads => a.threads.cmp(&b.threads),
        };
        let ordering = if descending {
            ordering.reverse()
        } else {
            ordering
        };
        ordering.then_with(|| a.pid.cmp(&b.pid))
    });
    sorted
}

pub(super) fn sorted_processes_with_pin(
    processes: &[ProcessStats],
    key: ProcessSortKey,
    descending: bool,
    pinned_pid: Option<ProcessIdentity>,
) -> (Option<&ProcessStats>, Vec<&ProcessStats>) {
    let mut sorted = sorted_processes(processes, key, descending);
    let pinned = pinned_pid.and_then(|identity| {
        let index = sorted
            .iter()
            .position(|process| process.identity() == identity)?;
        Some(sorted.remove(index))
    });
    (pinned, sorted)
}

pub(super) fn process_sort_name(key: ProcessSortKey) -> &'static str {
    match key {
        ProcessSortKey::Pid => "PID",
        ProcessSortKey::Program => "PROGRAM",
        ProcessSortKey::Cpu => "CPU",
        ProcessSortKey::Memory => "RAM",
        ProcessSortKey::Threads => "THR",
    }
}

pub(super) fn process_header_button(
    label: &str,
    key: ProcessSortKey,
    active: ProcessSortKey,
    descending: bool,
    width: usize,
    right_align: bool,
) -> Span<'static> {
    let is_active = key == active;
    let arrow = if is_active {
        if descending {
            "↓"
        } else {
            "↑"
        }
    } else {
        "↕"
    };
    let button = if is_active {
        format!("{label}{arrow}")
    } else {
        label.to_string()
    };
    let cell = if right_align {
        format!("{button:>width$}")
    } else {
        format!("{button:<width$}")
    };
    let mut style = Style::default()
        .fg(if is_active { WHITE } else { MUTED })
        .add_modifier(Modifier::BOLD);
    if is_active {
        style = style
            .bg(PROCESS_SELECTED_BG)
            .add_modifier(Modifier::UNDERLINED);
    }
    Span::styled(cell, style)
}

#[derive(Clone, Copy)]
pub(super) struct ProcessGpuColumns {
    pub(super) gpu: bool,
    pub(super) vram: bool,
}

impl ProcessGpuColumns {
    fn for_table(width: u16, processes: &[ProcessStats]) -> Self {
        let vram = width >= 64
            && processes
                .iter()
                .any(|process| process.vram_bytes().is_some());
        // Retain the general GPU memory column for DRM-only and mixed systems.
        let gpu = width >= 96
            && (!vram
                || processes
                    .iter()
                    .flat_map(|process| &process.gpu)
                    .any(|device| device.nvml_used_bytes.is_none() && device.resident_bytes > 0));
        Self { gpu, vram }
    }

    fn width(self) -> usize {
        7 * (usize::from(self.gpu) + usize::from(self.vram))
    }

    fn program_width(self, width: usize) -> usize {
        width.saturating_sub(7 + 7 + 9 + 6 + self.width()).max(8)
    }

    fn command_width(self, width: usize) -> usize {
        width
            .saturating_sub(7 + 17 + 7 + 9 + 6 + self.width())
            .max(12)
    }

    fn add_headers(self, line: &mut Line<'static>) {
        for (visible, label) in [(self.gpu, "GPU"), (self.vram, "VRAM")] {
            if visible {
                line.spans.push(Span::styled(
                    format!(" {label:>6}"),
                    Style::default().fg(MUTED).add_modifier(Modifier::BOLD),
                ));
            }
        }
    }

    fn add_values(
        self,
        line: &mut Line<'static>,
        gpu_bytes: u64,
        vram_bytes: Option<u64>,
        selected: bool,
    ) {
        let style = process_cell_style(GPU_ACCENT, selected, false);
        if self.gpu {
            line.spans
                .push(Span::styled(format!(" {:>6}", gpu_cell(gpu_bytes)), style));
        }
        if self.vram {
            let vram = vram_bytes.map_or_else(|| "—".to_string(), compact_memory);
            line.spans.push(Span::styled(format!(" {vram:>6}"), style));
        }
    }
}

pub(super) fn process_header_hits(
    inner: Rect,
    table_width: u16,
    wide: bool,
    columns: ProcessGpuColumns,
) -> Vec<ProcessHeaderHit> {
    let width = table_width as usize;
    let mut hits = Vec::with_capacity(5);
    let mut x = inner.x;

    hits.push(ProcessHeaderHit {
        rect: Rect::new(x, inner.y, 7, 1),
        key: ProcessSortKey::Pid,
    });
    x = x.saturating_add(7);

    if wide {
        hits.push(ProcessHeaderHit {
            rect: Rect::new(x, inner.y, 16, 1),
            key: ProcessSortKey::Program,
        });
        x = x.saturating_add(16);
        let command_width = columns.command_width(width) as u16;
        x = x.saturating_add(command_width);
    } else {
        let program_width = columns.program_width(width) as u16;
        hits.push(ProcessHeaderHit {
            rect: Rect::new(x, inner.y, program_width, 1),
            key: ProcessSortKey::Program,
        });
        x = x.saturating_add(program_width);
    }

    hits.push(ProcessHeaderHit {
        rect: Rect::new(x, inner.y, 6, 1),
        key: ProcessSortKey::Cpu,
    });
    x = x.saturating_add(6);
    hits.push(ProcessHeaderHit {
        rect: Rect::new(x, inner.y, 9, 1),
        key: ProcessSortKey::Memory,
    });
    x = x.saturating_add(9);
    hits.push(ProcessHeaderHit {
        rect: Rect::new(x, inner.y, 6, 1),
        key: ProcessSortKey::Threads,
    });

    hits
}

pub(super) fn draw_process_scrollbar(
    frame: &mut Frame,
    area: Rect,
    start: usize,
    visible: usize,
    total: usize,
) {
    if area.height == 0 || visible == 0 || total <= visible {
        return;
    }

    let track = area.height as usize;
    let thumb_len = ((visible as f64 / total as f64) * track as f64)
        .round()
        .max(1.0)
        .min(track as f64) as usize;
    let max_start = total.saturating_sub(visible).max(1);
    let thumb_start = ((start as f64 / max_start as f64) * track.saturating_sub(thumb_len) as f64)
        .round() as usize;

    let lines = (0..track)
        .map(|row| {
            let in_thumb = row >= thumb_start && row < thumb_start + thumb_len;
            Line::from(Span::styled(
                if in_thumb { "█" } else { "│" },
                Style::default().fg(if in_thumb { PROC_ACCENT } else { DIVIDER }),
            ))
        })
        .collect::<Vec<_>>();
    frame.render_widget(Paragraph::new(lines), area);
}

pub(super) fn process_header_compact(
    width: usize,
    active: ProcessSortKey,
    descending: bool,
    columns: ProcessGpuColumns,
) -> Line<'static> {
    let program_width = columns.program_width(width);
    let mut line = Line::from(vec![
        Span::raw(" "),
        process_header_button("PID", ProcessSortKey::Pid, active, descending, 6, false),
        process_header_button(
            "PROGRAM",
            ProcessSortKey::Program,
            active,
            descending,
            program_width,
            false,
        ),
        process_header_button("CPU", ProcessSortKey::Cpu, active, descending, 6, true),
        Span::raw(" "),
        process_header_button("RAM", ProcessSortKey::Memory, active, descending, 8, true),
        Span::raw(" "),
        process_header_button("THR", ProcessSortKey::Threads, active, descending, 5, true),
    ]);
    columns.add_headers(&mut line);
    line
}

pub(super) fn process_header_wide(
    width: usize,
    active: ProcessSortKey,
    descending: bool,
    columns: ProcessGpuColumns,
) -> Line<'static> {
    let command_width = columns.command_width(width);
    let mut line = Line::from(vec![
        Span::raw(" "),
        process_header_button("PID", ProcessSortKey::Pid, active, descending, 6, false),
        process_header_button(
            "PROGRAM",
            ProcessSortKey::Program,
            active,
            descending,
            16,
            false,
        ),
        Span::styled(
            format!("{:<command_width$}", "COMMAND"),
            Style::default().fg(MUTED).add_modifier(Modifier::BOLD),
        ),
        process_header_button("CPU", ProcessSortKey::Cpu, active, descending, 6, true),
        Span::raw(" "),
        process_header_button("RAM", ProcessSortKey::Memory, active, descending, 8, true),
        Span::raw(" "),
        process_header_button("THR", ProcessSortKey::Threads, active, descending, 5, true),
    ]);
    columns.add_headers(&mut line);
    line
}

#[allow(clippy::too_many_arguments)]
pub(super) fn process_group_line_compact(
    program: &str,
    count: usize,
    cpu_pct: f64,
    memory_bytes: u64,
    vram_bytes: Option<u64>,
    threads: Option<usize>,
    expanded: bool,
    selected: bool,
    width: usize,
    columns: ProcessGpuColumns,
) -> Line<'static> {
    let program_width = columns.program_width(width);
    let arrow = if expanded { "▾" } else { "▸" };
    // Mockup A: `▸ bash ×6`. The count is never cut; a long name is.
    let count_text = format!(" ×{count}");
    let name_width = program_width.saturating_sub(2 + count_text.chars().count());
    let program = fit_cell(
        &format!(
            "{arrow} {}{count_text}",
            fit_cell(program, name_width).trim_end()
        ),
        program_width,
    );
    let cpu = process_cpu_color(cpu_pct);
    let marker = if selected { "›" } else { " " };

    let mut line = Line::from(vec![
        Span::styled(
            format!("{marker}{:<6}", "—"),
            process_cell_style(MUTED, selected, false),
        ),
        Span::styled(
            pad_cell(&program, program_width),
            process_cell_style(PROC_ACCENT, selected, true),
        ),
        Span::styled(
            format!("{:>6.1}", cpu_pct),
            process_cell_style(cpu, selected, false),
        ),
        Span::styled(
            format!(" {:>8}", compact_memory(memory_bytes)),
            process_cell_style(WHITE, selected, false),
        ),
        Span::styled(
            format!(" {:>5}", thread_cell(threads)),
            process_cell_style(MUTED, selected, false),
        ),
    ]);
    columns.add_values(&mut line, 0, vram_bytes, selected);
    line
}

pub(super) fn process_line_compact(
    process: &ProcessStats,
    width: usize,
    selected: bool,
    child: bool,
    columns: ProcessGpuColumns,
) -> Line<'static> {
    let program_width = columns.program_width(width);
    let program = fit_cell(&process.program, program_width);
    let cpu = process_cpu_color(process.cpu_pct);
    let program_bold = is_llm_process(&process.program, &process.command);
    let marker = if selected {
        "›"
    } else if child {
        "↳"
    } else {
        " "
    };

    let mut line = Line::from(vec![
        Span::styled(
            format!("{marker}{:<6}", process.pid),
            process_cell_style(MUTED, selected, false),
        ),
        Span::styled(
            pad_cell(&program, program_width),
            process_cell_style(
                if program_bold { WHITE } else { MUTED },
                selected,
                program_bold,
            ),
        ),
        Span::styled(
            format!("{:>6.1}", process.cpu_pct),
            process_cell_style(cpu, selected, false),
        ),
        Span::styled(
            format!(" {:>8}", compact_memory(process.memory_bytes)),
            process_cell_style(WHITE, selected, false),
        ),
        Span::styled(
            format!(" {:>5}", thread_cell(process.threads)),
            process_cell_style(MUTED, selected, false),
        ),
    ]);
    columns.add_values(&mut line, 0, process.vram_bytes(), selected);
    line
}

#[allow(clippy::too_many_arguments)]
pub(super) fn process_group_line_wide(
    program: &str,
    count: usize,
    cpu_pct: f64,
    memory_bytes: u64,
    gpu_bytes: u64,
    vram_bytes: Option<u64>,
    threads: Option<usize>,
    expanded: bool,
    selected: bool,
    width: usize,
    columns: ProcessGpuColumns,
) -> Line<'static> {
    let command_width = columns.command_width(width);
    let arrow = if expanded { "▾" } else { "▸" };
    let program = fit_cell(&format!("{arrow} {program}"), 16);
    let command = fit_cell(&format!("×{count} · {count} processes"), command_width);
    let cpu = process_cpu_color(cpu_pct);
    let marker = if selected { "›" } else { " " };

    let mut line = Line::from(vec![
        Span::styled(
            format!("{marker}{:<6}", "—"),
            process_cell_style(MUTED, selected, false),
        ),
        Span::styled(
            pad_cell(&program, 16),
            process_cell_style(PROC_ACCENT, selected, true),
        ),
        Span::styled(
            pad_cell(&command, command_width),
            process_cell_style(MUTED, selected, false),
        ),
        Span::styled(
            format!("{:>6.1}", cpu_pct),
            process_cell_style(cpu, selected, false),
        ),
        Span::styled(
            format!(" {:>8}", compact_memory(memory_bytes)),
            process_cell_style(WHITE, selected, false),
        ),
        Span::styled(
            format!(" {:>5}", thread_cell(threads)),
            process_cell_style(MUTED, selected, false),
        ),
    ]);
    columns.add_values(&mut line, gpu_bytes, vram_bytes, selected);
    line
}

pub(super) fn process_line_wide(
    process: &ProcessStats,
    width: usize,
    selected: bool,
    child: bool,
    columns: ProcessGpuColumns,
) -> Line<'static> {
    let command_width = columns.command_width(width);
    let program = fit_cell(&process.program, 16);
    let command = fit_cell(&process.command, command_width);
    let cpu = process_cpu_color(process.cpu_pct);
    let program_bold = is_llm_process(&process.program, &process.command);
    let marker = if selected {
        "›"
    } else if child {
        "↳"
    } else {
        " "
    };

    let mut line = Line::from(vec![
        Span::styled(
            format!("{marker}{:<6}", process.pid),
            process_cell_style(MUTED, selected, false),
        ),
        Span::styled(
            pad_cell(&program, 16),
            process_cell_style(
                if program_bold { WHITE } else { MUTED },
                selected,
                program_bold,
            ),
        ),
        Span::styled(
            pad_cell(&command, command_width),
            process_cell_style(MUTED, selected, false),
        ),
        Span::styled(
            format!("{:>6.1}", process.cpu_pct),
            process_cell_style(cpu, selected, false),
        ),
        Span::styled(
            format!(" {:>8}", compact_memory(process.memory_bytes)),
            process_cell_style(WHITE, selected, false),
        ),
        Span::styled(
            format!(" {:>5}", thread_cell(process.threads)),
            process_cell_style(MUTED, selected, false),
        ),
    ]);
    columns.add_values(
        &mut line,
        process.gpu_bytes(),
        process.vram_bytes(),
        selected,
    );
    line
}

pub(super) fn process_cell_style(color: Color, selected: bool, bold: bool) -> Style {
    let mut style = Style::default().fg(color);
    if selected {
        style = style.bg(PROCESS_SELECTED_BG).add_modifier(Modifier::BOLD);
    } else if bold {
        style = style.add_modifier(Modifier::BOLD);
    }
    style
}

pub(super) fn process_cpu_color(cpu_pct: f64) -> Color {
    if cpu_pct >= 100.0 {
        ORANGE
    } else if cpu_pct >= 50.0 {
        YELLOW
    } else if cpu_pct >= 10.0 {
        WHITE
    } else {
        MUTED
    }
}

pub(super) fn process_matches_search(process: &ProcessStats, query: &str) -> bool {
    let query = query.trim().to_ascii_lowercase();
    if query.is_empty() {
        return true;
    }
    process.program.to_ascii_lowercase().contains(&query)
        || process.command.to_ascii_lowercase().contains(&query)
        || process.pid.to_string().contains(&query)
}

pub(super) fn is_llm_process(program: &str, command: &str) -> bool {
    let program = program.to_ascii_lowercase();
    let command = command.to_ascii_lowercase();
    program.contains("llama")
        || program.contains("orsiktop")
        || command.contains("llama")
        || command.contains("orsiktop")
}
