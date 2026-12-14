use std::{collections::HashSet, path::PathBuf};

#[cfg(not(windows))]
use crate::system::RealSys;
use crate::system::Sys;

#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub enum CpuVendor {
    Intel,
    Amd,
    Other,
    #[default]
    Unknown,
}

impl CpuVendor {
    pub fn label(self) -> &'static str {
        match self {
            Self::Intel => "Intel",
            Self::Amd => "AMD",
            Self::Other => "CPU",
            Self::Unknown => "CPU",
        }
    }
}

#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub enum CpuCoreKind {
    Performance,
    Efficiency,
    /// Intel low-power E-core (LP-E), a distinct low-power class below
    /// regular E-cores. Exposed by the kernel's `cpu_lowpower` mask.
    LowPower,
    #[default]
    Unknown,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CpuPhysicalCore {
    pub kind: CpuCoreKind,
    pub logical_cpus: Vec<usize>,
}

#[derive(Clone, Debug, Default)]
pub struct CpuTopology {
    pub vendor: CpuVendor,
    pub model: String,
    pub logical_cpus: usize,
    pub physical_cores: Option<usize>,
    pub performance_cores: Option<usize>,
    pub efficiency_cores: Option<usize>,
    /// Physical low-power E-cores (LP-E); `None` when the kernel does not
    /// expose a distinct low-power class.
    pub low_power_cores: Option<usize>,
    pub core_kinds: Vec<CpuCoreKind>,
    pub physical_core_groups: Vec<CpuPhysicalCore>,
    /// Which CPU ids are actually online, indexed by kernel CPU id (same length
    /// as `core_kinds`). Offline holes are `false` so the UI never renders them
    /// as idle 0% cores.
    pub online: Vec<bool>,
}

impl CpuTopology {
    /// True when both Performance and Efficiency classes are present. This is
    /// the UI routing gate for the two-class P/E minibar; a P-only-with-LP-E or
    /// E-only-with-LP-E layout is heterogeneous but renders via the heatmap.
    pub fn is_hybrid(&self) -> bool {
        self.core_kinds
            .iter()
            .any(|kind| matches!(kind, CpuCoreKind::Performance))
            && self
                .core_kinds
                .iter()
                .any(|kind| matches!(kind, CpuCoreKind::Efficiency))
    }

    pub fn performance_threads(&self) -> usize {
        count_kind(&self.core_kinds, CpuCoreKind::Performance)
    }

    pub fn efficiency_threads(&self) -> usize {
        count_kind(&self.core_kinds, CpuCoreKind::Efficiency)
    }
}

fn count_kind(kinds: &[CpuCoreKind], target: CpuCoreKind) -> usize {
    kinds.iter().filter(|kind| **kind == target).count()
}

#[cfg(not(windows))]
pub fn detect_cpu_topology(logical_cpus: usize) -> CpuTopology {
    detect_topology(logical_cpus, &RealSys)
}

#[cfg(windows)]
pub(crate) fn windows_cpu_topology(system: &sysinfo::System) -> CpuTopology {
    let logical_cpus = system.cpus().len();
    let (vendor, model) = system.cpus().first().map_or_else(
        || (CpuVendor::Unknown, "unknown".to_string()),
        |cpu| (cpu_vendor(cpu.vendor_id()), clean_model_name(cpu.brand())),
    );
    CpuTopology {
        vendor,
        model,
        logical_cpus,
        physical_cores: sysinfo::System::physical_core_count().ok(),
        core_kinds: vec![CpuCoreKind::Unknown; logical_cpus],
        online: vec![true; logical_cpus],
        ..Default::default()
    }
}

pub fn detect_topology<S: Sys>(logical_cpus: usize, sys: &S) -> CpuTopology {
    let cpuinfo = sys
        .read_to_string(&PathBuf::from("/proc/cpuinfo"))
        .unwrap_or_default();
    let (vendor, model) = parse_cpu_identity(&cpuinfo);

    // Use the actual online CPU ids, not `0..logical_cpus`: under affinity, a
    // cpuset or `isolcpus` the online set is not a prefix of the CPU index
    // space, and reading `cpu0..cpuN` would classify the wrong CPUs. The
    // per-CPU vectors stay indexed by CPU id (size `span`), with offline holes
    // left as `Unknown`.
    let indices = online_cpu_indices(logical_cpus, sys);
    let span = indices.iter().copied().max().map_or(0, |max| max + 1);
    let mut online = vec![false; span];
    for &cpu in &indices {
        if let Some(slot) = online.get_mut(cpu) {
            *slot = true;
        }
    }

    let core_groups = read_core_groups(&indices, span, sys);
    let mut physical_cores = count_unique_groups(&core_groups);

    let mut core_kinds = detect_kernel_core_groups(span, sys);

    // cpu_capacity is architecture-neutral Linux scheduler information. Prefer it
    // over model-name tables so future heterogeneous CPUs can work without an
    // OrsikTop update when the kernel exposes distinct capacities.
    if !has_multiple_core_kinds(&core_kinds) {
        if let Some(capacity_kinds) = detect_capacity_classes(&indices, span, sys) {
            core_kinds = capacity_kinds;
        }
    }

    // Older Intel hybrid kernels may not expose cpu_core/cpu_atom or capacity.
    // SMT topology is a conservative fallback: P-cores have more sibling
    // threads than E-cores on the Intel generations this fallback targets.
    if !has_multiple_core_kinds(&core_kinds) && vendor == CpuVendor::Intel {
        if let Some(topology_kinds) = detect_smt_classes(&indices, span, sys) {
            core_kinds = topology_kinds;
        }
    }

    if !has_multiple_core_kinds(&core_kinds) {
        core_kinds.fill(CpuCoreKind::Unknown);
    }

    // A hypervisor (WSL2, Hyper-V) hides the hybrid layout and presents
    // `threads / 2` symmetric cores: an i9-12900K reads 12C/24T. For known
    // Intel hybrid desktop parts the real core count is taken from the model
    // when the guest sees all of its threads.
    if !has_multiple_core_kinds(&core_kinds) && cpuinfo_has_flag(&cpuinfo, "hypervisor") {
        if let Some((p, e)) = known_hybrid_layout(&model) {
            if indices.len() == 2 * p + e {
                physical_cores = Some(p + e);
            }
        }
    }

    let performance_cores = count_kind_groups(&core_groups, &core_kinds, CpuCoreKind::Performance);
    let efficiency_cores = count_kind_groups(&core_groups, &core_kinds, CpuCoreKind::Efficiency);
    let low_power_cores = count_kind_groups(&core_groups, &core_kinds, CpuCoreKind::LowPower);
    let physical_core_groups = build_physical_core_groups(&core_groups, &core_kinds);

    CpuTopology {
        vendor,
        model,
        logical_cpus: indices.len(),
        physical_cores,
        performance_cores,
        efficiency_cores,
        low_power_cores,
        core_kinds,
        physical_core_groups,
        online,
    }
}

fn cpuinfo_has_flag(cpuinfo: &str, flag: &str) -> bool {
    cpuinfo
        .lines()
        .find(|line| line.starts_with("flags"))
        .and_then(|line| line.split_once(':'))
        .is_some_and(|(_, flags)| flags.split_whitespace().any(|f| f == flag))
}

/// P- and E-core counts of Intel hybrid desktop CPUs (12th–14th gen), by the
/// SKU in the cleaned model name. Only used when a hypervisor hides the
/// hybrid layout; suffixes (K, KF, KS, F) share the layout of their base SKU.
pub(crate) fn known_hybrid_layout(model: &str) -> Option<(usize, usize)> {
    // (SKU number, P-cores, E-cores, only the K/KF parts are hybrid)
    const LAYOUTS: &[(&str, usize, usize, bool)] = &[
        ("12900", 8, 8, false),
        ("12700", 8, 4, false),
        ("12600", 6, 4, true),
        ("13900", 8, 16, false),
        ("13700", 8, 8, false),
        ("13600", 6, 8, false),
        ("13500", 6, 8, false),
        ("13400", 6, 4, false),
        ("14900", 8, 16, false),
        ("14700", 8, 12, false),
        ("14600", 6, 8, false),
        ("14500", 6, 8, false),
        ("14400", 6, 4, false),
    ];
    let sku = model.split_whitespace().find_map(|word| {
        word.strip_prefix("i9-")
            .or_else(|| word.strip_prefix("i7-"))
            .or_else(|| word.strip_prefix("i5-"))
    })?;
    let digits_end = sku.find(|c: char| !c.is_ascii_digit()).unwrap_or(sku.len());
    let (number, suffix) = sku.split_at(digits_end);
    // Desktop suffixes only: mobile parts (H, HX, P, U) share SKU numbers but
    // not the layout (an i7-12700H is 6P+8E).
    if !matches!(suffix, "" | "F" | "T" | "K" | "KF" | "KS") {
        return None;
    }
    LAYOUTS
        .iter()
        .find(|(sku_number, ..)| *sku_number == number)
        .filter(|(.., k_only)| !k_only || suffix.starts_with('K'))
        .map(|(_, p, e, _)| (*p, *e))
}

/// The CPUs to inspect: the kernel's online set when it can be read, otherwise
/// the caller-provided `0..logical_cpus` prefix.
fn online_cpu_indices<S: Sys>(logical_cpus: usize, sys: &S) -> Vec<usize> {
    read_cpu_list_file(sys, "/sys/devices/system/cpu/online")
        .filter(|cpus| !cpus.is_empty())
        .unwrap_or_else(|| (0..logical_cpus).collect())
}

fn parse_cpu_identity(cpuinfo: &str) -> (CpuVendor, String) {
    let mut vendor = CpuVendor::Unknown;
    let mut model = String::new();

    for line in cpuinfo.lines() {
        let Some((key, value)) = line.split_once(':') else {
            continue;
        };
        let key = key.trim();
        let value = value.trim();

        if key == "vendor_id" && vendor == CpuVendor::Unknown {
            vendor = cpu_vendor(value);
        }

        if model.is_empty() && matches!(key, "model name" | "Processor" | "Hardware") {
            model = clean_model_name(value);
        }

        if vendor != CpuVendor::Unknown && !model.is_empty() {
            break;
        }
    }

    (vendor, model)
}

fn cpu_vendor(id: &str) -> CpuVendor {
    match id {
        "GenuineIntel" => CpuVendor::Intel,
        "AuthenticAMD" => CpuVendor::Amd,
        "" => CpuVendor::Unknown,
        _ => CpuVendor::Other,
    }
}

fn clean_model_name(value: &str) -> String {
    value
        .replace("(R)", "")
        .replace("(TM)", "")
        .replace(" CPU", "")
        .replace(" Processor", "")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

fn detect_kernel_core_groups<S: Sys>(logical_cpus: usize, sys: &S) -> Vec<CpuCoreKind> {
    let mut kinds = vec![CpuCoreKind::Unknown; logical_cpus];

    if let Some(cpus) = read_cpu_list_file(sys, "/sys/devices/cpu_core/cpus") {
        apply_kind(&mut kinds, &cpus, CpuCoreKind::Performance);
    }
    if let Some(cpus) = read_cpu_list_file(sys, "/sys/devices/cpu_atom/cpus") {
        apply_kind(&mut kinds, &cpus, CpuCoreKind::Efficiency);
    }
    // `cpu_core` / `cpu_atom` / `cpu_lowpower` are the Intel x86 *perf
    // hybrid-PMU* groups (arch/x86/events/intel/core.c), each a cpumask of the
    // logical CPUs assigned to that PMU. A CPU is assigned to exactly one PMU,
    // so the three masks are mutually disjoint: applying all three (in any
    // order) classifies each core exactly once. `cpu_lowpower` is the LP-E
    // uarch and exists only on parts with a third "tiny" PMU.
    if let Some(cpus) = read_cpu_list_file(sys, "/sys/devices/cpu_lowpower/cpus") {
        apply_kind(&mut kinds, &cpus, CpuCoreKind::LowPower);
    }

    kinds
}

fn apply_kind(kinds: &mut [CpuCoreKind], cpus: &[usize], kind: CpuCoreKind) {
    for &cpu in cpus {
        if let Some(slot) = kinds.get_mut(cpu) {
            *slot = kind;
        }
    }
}

fn detect_capacity_classes<S: Sys>(
    indices: &[usize],
    span: usize,
    sys: &S,
) -> Option<Vec<CpuCoreKind>> {
    let mut capacities = vec![None; span];
    for &cpu in indices {
        if let Some(slot) = capacities.get_mut(cpu) {
            *slot = read_u64(
                sys,
                &PathBuf::from(format!("/sys/devices/system/cpu/cpu{cpu}/cpu_capacity")),
            );
        }
    }

    classify_capacity_values(&capacities)
}

fn classify_capacity_values(capacities: &[Option<u64>]) -> Option<Vec<CpuCoreKind>> {
    // Classify only over the CPUs that reported a capacity; an offline hole
    // (`None`) is left `Unknown` instead of disabling the whole fallback.
    let present = capacities
        .iter()
        .filter_map(|value| *value)
        .collect::<Vec<_>>();
    let min = *present.iter().min()?;
    let max = *present.iter().max()?;

    // Ignore tiny differences. Scheduler capacities are static capabilities,
    // but a 5% floor keeps this from turning minor calibration differences into
    // fake P/E classes.
    if max == 0 || min.saturating_mul(100) > max.saturating_mul(95) {
        return None;
    }

    let split = min.saturating_add(max).div_ceil(2);
    let kinds = capacities
        .iter()
        .map(|value| match value {
            Some(value) if *value >= split => CpuCoreKind::Performance,
            Some(_) => CpuCoreKind::Efficiency,
            None => CpuCoreKind::Unknown,
        })
        .collect::<Vec<_>>();

    has_both_core_kinds(&kinds).then_some(kinds)
}

fn detect_smt_classes<S: Sys>(indices: &[usize], span: usize, sys: &S) -> Option<Vec<CpuCoreKind>> {
    let mut sibling_counts: Vec<Option<usize>> = vec![None; span];
    for &cpu in indices {
        if let Some(slot) = sibling_counts.get_mut(cpu) {
            *slot = read_cpu_list_file(
                sys,
                format!("/sys/devices/system/cpu/cpu{cpu}/topology/core_cpus_list"),
            )
            .map(|cpus| cpus.len());
        }
    }

    classify_sibling_counts(&sibling_counts)
}

fn classify_sibling_counts(counts: &[Option<usize>]) -> Option<Vec<CpuCoreKind>> {
    // Classify only over the CPUs that reported sibling counts; an offline hole
    // stays `Unknown` and does not disable the fallback.
    let present = counts.iter().filter_map(|value| *value).collect::<Vec<_>>();
    let min = *present.iter().min()?;
    let max = *present.iter().max()?;
    if min == 0 || min == max {
        return None;
    }

    let mut in_between = false;
    let kinds = counts
        .iter()
        .map(|value| match value {
            Some(value) if *value == max => CpuCoreKind::Performance,
            Some(value) if *value == min => CpuCoreKind::Efficiency,
            Some(_) => {
                in_between = true;
                CpuCoreKind::Unknown
            }
            None => CpuCoreKind::Unknown,
        })
        .collect::<Vec<_>>();

    (!in_between && has_both_core_kinds(&kinds)).then_some(kinds)
}

fn read_core_groups<S: Sys>(indices: &[usize], span: usize, sys: &S) -> Vec<Option<String>> {
    let mut groups: Vec<Option<String>> = vec![None; span];
    for &cpu in indices {
        if let Some(slot) = groups.get_mut(cpu) {
            *slot = read_core_group(cpu, sys);
        }
    }
    groups
}

/// The core identity string for one CPU: the `core_cpus_list` set when present,
/// otherwise `package:core` from the topology attributes.
fn read_core_group<S: Sys>(cpu: usize, sys: &S) -> Option<String> {
    let list_path = format!("/sys/devices/system/cpu/cpu{cpu}/topology/core_cpus_list");
    if let Some(cpus) = read_cpu_list_file(sys, &list_path) {
        return Some(
            cpus.into_iter()
                .map(|value| value.to_string())
                .collect::<Vec<_>>()
                .join(","),
        );
    }

    let package = sys.read_to_string(&PathBuf::from(format!(
        "/sys/devices/system/cpu/cpu{cpu}/topology/physical_package_id"
    )))?;
    let core = sys.read_to_string(&PathBuf::from(format!(
        "/sys/devices/system/cpu/cpu{cpu}/topology/core_id"
    )))?;
    Some(format!("{}:{}", package.trim(), core.trim()))
}

fn build_physical_core_groups(
    groups: &[Option<String>],
    kinds: &[CpuCoreKind],
) -> Vec<CpuPhysicalCore> {
    if groups.len() != kinds.len() || groups.is_empty() {
        return Vec::new();
    }

    let mut keyed = Vec::<(String, CpuPhysicalCore)>::new();
    for (logical_cpu, (group, kind)) in groups.iter().zip(kinds).enumerate() {
        // An offline hole has no group; skip it rather than dropping the whole
        // grouping.
        let Some(key) = group.as_ref() else {
            continue;
        };

        if let Some((_, core)) = keyed.iter_mut().find(|(existing, _)| existing == key) {
            if core.kind != *kind {
                core.kind = CpuCoreKind::Unknown;
            }
            core.logical_cpus.push(logical_cpu);
        } else {
            keyed.push((
                key.clone(),
                CpuPhysicalCore {
                    kind: *kind,
                    logical_cpus: vec![logical_cpu],
                },
            ));
        }
    }

    keyed
        .into_iter()
        .map(|(_, mut core)| {
            core.logical_cpus.sort_unstable();
            core
        })
        .collect()
}

fn count_unique_groups(groups: &[Option<String>]) -> Option<usize> {
    // Count the distinct groups of the online CPUs; offline holes are ignored.
    // No group at all means the physical-core count is unknown, not zero.
    let present = groups.iter().filter_map(Option::as_ref).collect::<Vec<_>>();
    if present.is_empty() {
        return None;
    }
    Some(present.into_iter().collect::<HashSet<_>>().len())
}

fn count_kind_groups(
    groups: &[Option<String>],
    kinds: &[CpuCoreKind],
    target: CpuCoreKind,
) -> Option<usize> {
    if !has_multiple_core_kinds(kinds) || groups.len() != kinds.len() {
        return None;
    }

    let mut unique = HashSet::new();
    for (group, kind) in groups.iter().zip(kinds) {
        if *kind != target {
            continue;
        }
        unique.insert(group.as_ref()?);
    }
    Some(unique.len())
}

/// True when the resolved kinds contain more than one distinct class (P/E,
/// P/LP-E, or E/LP-E). This is the "hybrid resolved" gate: a single class —
/// homogeneous or an unresolved lone Unknown — is not a multi-class layout.
fn has_multiple_core_kinds(kinds: &[CpuCoreKind]) -> bool {
    [
        CpuCoreKind::Performance,
        CpuCoreKind::Efficiency,
        CpuCoreKind::LowPower,
        CpuCoreKind::Unknown,
    ]
    .iter()
    .filter(|kind| kinds.contains(kind))
    .count()
        >= 2
}

/// True when both the Performance and Efficiency classes are present. Used by
/// the P/E-only classifiers, which never emit the LowPower class.
fn has_both_core_kinds(kinds: &[CpuCoreKind]) -> bool {
    kinds
        .iter()
        .any(|kind| matches!(kind, CpuCoreKind::Performance))
        && kinds
            .iter()
            .any(|kind| matches!(kind, CpuCoreKind::Efficiency))
}

fn read_cpu_list_file<S: Sys>(sys: &S, path: impl AsRef<std::path::Path>) -> Option<Vec<usize>> {
    let text = sys.read_to_string(path.as_ref())?;
    parse_cpu_list(&text)
}

fn read_u64<S: Sys>(sys: &S, path: &std::path::Path) -> Option<u64> {
    sys.read_to_string(path)?.trim().parse().ok()
}

pub(crate) fn parse_cpu_list(text: &str) -> Option<Vec<usize>> {
    let mut cpus = Vec::new();
    // Accept both the cpumask form (`0-3,8`) used by `/sys/devices/system/cpu_*`
    // and the space-separated form (`0 1 2 3`) emitted by cpufreq's
    // `affected_cpus`/`related_cpus`.
    for part in text
        .split(|ch: char| ch == ',' || ch.is_whitespace())
        .filter(|part| !part.is_empty())
    {
        if let Some((start, end)) = part.split_once('-') {
            let start = start.trim().parse::<usize>().ok()?;
            let end = end.trim().parse::<usize>().ok()?;
            if end < start {
                return None;
            }
            cpus.extend(start..=end);
        } else {
            cpus.push(part.trim().parse::<usize>().ok()?);
        }
    }
    (!cpus.is_empty()).then_some(cpus)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn known_hybrid_layouts_by_sku() {
        assert_eq!(known_hybrid_layout("i9-12900K"), Some((8, 8)));
        assert_eq!(known_hybrid_layout("i7-14700KF"), Some((8, 12)));
        assert_eq!(known_hybrid_layout("i5-12600K"), Some((6, 4)));
        // A non-hybrid i5-12600 (no K), mobile parts with the same number
        // and other vendors are not guessed.
        assert_eq!(known_hybrid_layout("i5-12600"), None);
        assert_eq!(known_hybrid_layout("i7-12700H"), None);
        assert_eq!(known_hybrid_layout("i9-13900HX"), None);
        assert_eq!(known_hybrid_layout("Ryzen 9 7950X"), None);
    }

    #[test]
    fn wsl_guest_reports_real_core_count_for_known_hybrid() {
        let mut cpuinfo = String::new();
        for cpu in 0..24 {
            cpuinfo.push_str(&format!(
                "processor\t: {cpu}\nvendor_id\t: GenuineIntel\n\
                 model name\t: 12th Gen Intel(R) Core(TM) i9-12900K\n\
                 flags\t\t: fpu sse hypervisor\ncore id\t\t: {}\n\n",
                cpu / 2
            ));
        }
        use crate::system::FixtureSys;
        let mut sys = FixtureSys::default();
        sys.file("/proc/cpuinfo", cpuinfo);
        for cpu in 0..24 {
            let pair = cpu / 2 * 2;
            sys.file(
                &format!("/sys/devices/system/cpu/cpu{cpu}/topology/core_cpus_list"),
                format!("{pair},{}", pair + 1),
            );
        }
        let topology = detect_topology(24, &sys);
        assert!(topology.model.ends_with("i9-12900K"));
        assert_eq!(topology.physical_cores, Some(16));
        assert!(!topology.is_hybrid());
    }

    #[test]
    fn parses_cpu_lists() {
        assert_eq!(
            parse_cpu_list("0-3,8,10-11\n"),
            Some(vec![0, 1, 2, 3, 8, 10, 11])
        );
        assert_eq!(parse_cpu_list("7"), Some(vec![7]));
        // cpufreq `affected_cpus` is space-separated, not a comma cpumask.
        assert_eq!(parse_cpu_list("0 1 2 3\n"), Some(vec![0, 1, 2, 3]));
        assert_eq!(parse_cpu_list("0 2-4"), Some(vec![0, 2, 3, 4]));
        assert_eq!(parse_cpu_list("3-1"), None);
    }

    #[test]
    fn parses_intel_identity_and_cleans_model() {
        let text = "vendor_id : GenuineIntel\nmodel name : 12th Gen Intel(R) Core(TM) i9-12900K\n";
        let (vendor, model) = parse_cpu_identity(text);
        assert_eq!(vendor, CpuVendor::Intel);
        assert_eq!(model, "12th Gen Intel Core i9-12900K");
    }

    #[test]
    fn parses_amd_identity() {
        let text = "vendor_id : AuthenticAMD\nmodel name : AMD Ryzen 9 9950X 16-Core Processor\n";
        let (vendor, model) = parse_cpu_identity(text);
        assert_eq!(vendor, CpuVendor::Amd);
        assert_eq!(model, "AMD Ryzen 9 9950X 16-Core");
    }

    #[test]
    fn groups_logical_threads_into_physical_cores() {
        let groups = vec![
            Some("0,4".to_string()),
            Some("1,5".to_string()),
            Some("2".to_string()),
            Some("3".to_string()),
            Some("0,4".to_string()),
            Some("1,5".to_string()),
        ];
        let kinds = vec![
            CpuCoreKind::Performance,
            CpuCoreKind::Performance,
            CpuCoreKind::Efficiency,
            CpuCoreKind::Efficiency,
            CpuCoreKind::Performance,
            CpuCoreKind::Performance,
        ];
        assert_eq!(
            build_physical_core_groups(&groups, &kinds),
            vec![
                CpuPhysicalCore {
                    kind: CpuCoreKind::Performance,
                    logical_cpus: vec![0, 4],
                },
                CpuPhysicalCore {
                    kind: CpuCoreKind::Performance,
                    logical_cpus: vec![1, 5],
                },
                CpuPhysicalCore {
                    kind: CpuCoreKind::Efficiency,
                    logical_cpus: vec![2],
                },
                CpuPhysicalCore {
                    kind: CpuCoreKind::Efficiency,
                    logical_cpus: vec![3],
                },
            ]
        );
    }

    #[test]
    fn capacity_classes_require_meaningful_difference() {
        assert_eq!(
            classify_capacity_values(&[Some(1024), Some(1024), Some(768), Some(768)]),
            Some(vec![
                CpuCoreKind::Performance,
                CpuCoreKind::Performance,
                CpuCoreKind::Efficiency,
                CpuCoreKind::Efficiency,
            ])
        );
        assert_eq!(
            classify_capacity_values(&[Some(1024), Some(1000), Some(1024), Some(1000)]),
            None
        );
    }

    #[test]
    fn smt_classes_detect_two_thread_and_single_thread_cores() {
        assert_eq!(
            classify_sibling_counts(&[Some(2), Some(2), Some(1), Some(1)]),
            Some(vec![
                CpuCoreKind::Performance,
                CpuCoreKind::Performance,
                CpuCoreKind::Efficiency,
                CpuCoreKind::Efficiency,
            ])
        );
        assert_eq!(classify_sibling_counts(&[Some(2), Some(2)]), None);
    }
}
#[cfg(test)]
mod fixture_tests {
    use super::*;
    use crate::system::FixtureSys;

    /// Intel hybrid layout: 4 P cores (2 threads each), 8 E cores (1 thread),
    /// with scheduler capacity exposed but no cpu_core/cpu_atom files.
    fn hybrid_sys(logical: usize) -> FixtureSys {
        let mut fixture = FixtureSys::default();
        fixture.file(
            "/proc/cpuinfo",
            "processor\t: 0\nvendor_id\t: GenuineIntel\nmodel name\t: Core(TM) Ultra 7\n",
        );
        for cpu in 0..logical {
            let is_p = cpu < 8;
            let list = if is_p {
                let pair = cpu / 2 * 2;
                format!("{pair},{}", pair + 1)
            } else {
                cpu.to_string()
            };
            fixture
                .file(
                    &format!("/sys/devices/system/cpu/cpu{cpu}/topology/core_cpus_list"),
                    list,
                )
                .file(
                    &format!("/sys/devices/system/cpu/cpu{cpu}/cpu_capacity"),
                    if is_p { "1024" } else { "512" },
                );
        }
        fixture
    }

    #[test]
    fn fixture_detects_hybrid_topology_without_kernel_core_files() {
        let fixture = hybrid_sys(16);
        let topology = detect_topology(16, &fixture);

        assert_eq!(topology.vendor, CpuVendor::Intel);
        assert_eq!(topology.performance_threads(), 8);
        assert_eq!(topology.efficiency_threads(), 8);
        assert_eq!(topology.physical_cores, Some(12));
        assert!(topology.is_hybrid());

        // P core 0 groups threads 0 and 1.
        let core0 = &topology
            .physical_core_groups
            .iter()
            .find(|core| core.logical_cpus.contains(&0))
            .unwrap();
        assert_eq!(core0.kind, CpuCoreKind::Performance);
        assert_eq!(core0.logical_cpus, vec![0, 1]);
    }

    #[test]
    fn fixture_reads_only_online_cpus_when_the_set_is_not_a_prefix() {
        // Affinity/cpuset/isolcpus: online CPUs 4-7, not 0-3. A `0..logical`
        // scan would read the wrong CPUs; the online list must drive it.
        let mut fixture = FixtureSys::default();
        fixture.file(
            "/proc/cpuinfo",
            "processor\t: 4\nvendor_id\t: GenuineIntel\nmodel name\t: Core(TM) Ultra 7\n",
        );
        fixture.file("/sys/devices/system/cpu/online", "4-7\n");
        // CPUs 0-3 are deliberately absent.
        fixture.file("/sys/devices/cpu_core/cpus", "4-5");
        fixture.file("/sys/devices/cpu_atom/cpus", "6-7");
        for cpu in 4..8 {
            fixture.file(
                &format!("/sys/devices/system/cpu/cpu{cpu}/topology/core_cpus_list"),
                cpu.to_string(),
            );
        }

        let topology = detect_topology(4, &fixture);

        assert_eq!(topology.logical_cpus, 4, "only the online CPUs count");
        assert_eq!(topology.core_kinds.len(), 8, "vectors stay CPU-id indexed");
        assert_eq!(topology.core_kinds[0], CpuCoreKind::Unknown);
        assert_eq!(topology.core_kinds[4], CpuCoreKind::Performance);
        assert_eq!(topology.core_kinds[5], CpuCoreKind::Performance);
        assert_eq!(topology.core_kinds[6], CpuCoreKind::Efficiency);
        assert!(topology.is_hybrid());
    }

    #[test]
    fn capacity_fallback_and_core_grouping_tolerate_offline_holes() {
        // Online 0,2-3 (cpu1 offline): capacity classification and physical-core
        // grouping must resolve over the online CPUs; the hole stays Unknown.
        let mut fixture = FixtureSys::default();
        fixture.file(
            "/proc/cpuinfo",
            "processor\t: 0\nvendor_id\t: AuthenticAMD\nmodel name\t: Ryzen 9\n",
        );
        fixture.file("/sys/devices/system/cpu/online", "0,2-3\n");
        for (cpu, capacity) in [(0u32, "1024"), (2, "512"), (3, "512")] {
            fixture.file(
                &format!("/sys/devices/system/cpu/cpu{cpu}/cpu_capacity"),
                capacity,
            );
            fixture.file(
                &format!("/sys/devices/system/cpu/cpu{cpu}/topology/core_cpus_list"),
                cpu.to_string(),
            );
        }

        let topology = detect_topology(4, &fixture);
        assert_eq!(topology.logical_cpus, 3);
        assert_eq!(topology.core_kinds[0], CpuCoreKind::Performance);
        assert_eq!(topology.core_kinds[1], CpuCoreKind::Unknown, "offline hole");
        assert_eq!(topology.core_kinds[2], CpuCoreKind::Efficiency);
        assert_eq!(topology.core_kinds[3], CpuCoreKind::Efficiency);
        assert_eq!(topology.physical_cores, Some(3));
    }

    #[test]
    fn fixture_detects_homogeneous_topology_as_unknown_kinds() {
        let mut fixture = FixtureSys::default();
        fixture.file(
            "/proc/cpuinfo",
            "processor\t: 0\nvendor_id\t: AuthenticAMD\nmodel name\t: AMD Ryzen 9 7950X\n",
        );
        for cpu in 0..32 {
            let pair = cpu % 16;
            let list = format!("{pair},{}", pair + 16);
            fixture.file(
                &format!("/sys/devices/system/cpu/cpu{cpu}/topology/core_cpus_list"),
                list,
            );
        }

        let topology = detect_topology(32, &fixture);
        assert_eq!(topology.vendor, CpuVendor::Amd);
        assert!(!topology.is_hybrid());
        assert!(topology
            .core_kinds
            .iter()
            .all(|kind| { matches!(kind, CpuCoreKind::Unknown) }));
        assert_eq!(topology.performance_cores, None);
        assert_eq!(topology.physical_cores, Some(16));
    }

    #[test]
    fn fixture_detects_low_power_group_disjoint_from_atom() {
        // The kernel hybrid-PMU masks are mutually disjoint: 2 P cores, 2
        // regular E cores, 2 LP-E cores — no CPU appears in two groups.
        let mut fixture = FixtureSys::default();
        fixture.file(
            "/proc/cpuinfo",
            "processor\t: 0\nvendor_id\t: GenuineIntel\nmodel name\t: Core(TM) Ultra 9\n",
        );
        fixture
            .file("/sys/devices/cpu_core/cpus", "0-1")
            .file("/sys/devices/cpu_atom/cpus", "2-3")
            .file("/sys/devices/cpu_lowpower/cpus", "4-5");
        for cpu in 0..6usize {
            let list = cpu.to_string();
            fixture.file(
                &format!("/sys/devices/system/cpu/cpu{cpu}/topology/core_cpus_list"),
                list,
            );
        }

        let topology = detect_topology(6, &fixture);
        assert!(topology.is_hybrid());
        assert_eq!(topology.performance_cores, Some(2));
        assert_eq!(topology.efficiency_cores, Some(2));
        assert_eq!(topology.low_power_cores, Some(2));
        assert_eq!(
            topology.core_kinds,
            vec![
                CpuCoreKind::Performance,
                CpuCoreKind::Performance,
                CpuCoreKind::Efficiency,
                CpuCoreKind::Efficiency,
                CpuCoreKind::LowPower,
                CpuCoreKind::LowPower,
            ]
        );
    }

    #[test]
    fn fixture_detects_performance_and_low_power_without_regular_e() {
        // P + LP-E only (no regular E cores): the kernel files already resolve
        // multiple classes, so the capacity/SMT fallbacks must not overwrite them.
        let mut fixture = FixtureSys::default();
        fixture.file(
            "/proc/cpuinfo",
            "processor\t: 0\nvendor_id\t: GenuineIntel\nmodel name\t: Core(TM) Ultra 9\n",
        );
        fixture
            .file("/sys/devices/cpu_core/cpus", "0-1")
            .file("/sys/devices/cpu_lowpower/cpus", "2-3");
        for cpu in 0..4usize {
            let list = cpu.to_string();
            fixture.file(
                &format!("/sys/devices/system/cpu/cpu{cpu}/topology/core_cpus_list"),
                list,
            );
            // Distinct capacities that would otherwise confuse a P/E-only classifier.
            fixture.file(
                &format!("/sys/devices/system/cpu/cpu{cpu}/cpu_capacity"),
                if cpu < 2 { "1024" } else { "384" },
            );
        }

        let topology = detect_topology(4, &fixture);
        assert_eq!(topology.performance_cores, Some(2));
        assert_eq!(topology.efficiency_cores, Some(0));
        assert_eq!(topology.low_power_cores, Some(2));
        assert_eq!(
            topology.core_kinds,
            vec![
                CpuCoreKind::Performance,
                CpuCoreKind::Performance,
                CpuCoreKind::LowPower,
                CpuCoreKind::LowPower,
            ]
        );
    }

    #[test]
    fn fixture_p_e_without_low_power_keeps_zero_low_power() {
        // The 288V shape: P + E, no cpu_lowpower file. LP-E must stay Some(0).
        let mut fixture = FixtureSys::default();
        fixture.file(
            "/proc/cpuinfo",
            "processor\t: 0\nvendor_id\t: GenuineIntel\nmodel name\t: Core(TM) Ultra 9\n",
        );
        fixture
            .file("/sys/devices/cpu_core/cpus", "0-3")
            .file("/sys/devices/cpu_atom/cpus", "4-7");
        for cpu in 0..8usize {
            fixture.file(
                &format!("/sys/devices/system/cpu/cpu{cpu}/topology/core_cpus_list"),
                cpu.to_string(),
            );
        }

        let topology = detect_topology(8, &fixture);
        assert!(topology.is_hybrid());
        assert_eq!(topology.performance_cores, Some(4));
        assert_eq!(topology.efficiency_cores, Some(4));
        assert_eq!(topology.low_power_cores, Some(0));
    }
}
