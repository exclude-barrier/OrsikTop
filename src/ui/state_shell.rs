//! `UiState` shell behavior: snapshot drop counters and the help popup.
use super::*;

impl UiState {
    /// Publish the worker drop counters for the footer. Called every loop
    /// iteration, so a busy or stalled UI becomes visible without waiting for
    /// the next successfully delivered snapshot.
    pub(crate) fn set_snapshot_drops(&mut self, fast: u64, llm: u64) {
        self.fast_snapshot_drops = fast;
        self.llm_snapshot_drops = llm;
    }

    /// Compact footer warning, absent while no snapshot has been dropped.
    pub(crate) fn snapshot_drop_text(&self) -> Option<String> {
        (self.fast_snapshot_drops > 0 || self.llm_snapshot_drops > 0).then(|| {
            format!(
                "DROPS f{} l{}",
                self.fast_snapshot_drops, self.llm_snapshot_drops
            )
        })
    }

    pub fn toggle_help(&mut self) {
        self.settings_open = false;
        self.process_search_open = false;
        self.help_open = !self.help_open;
    }

    pub fn close_help(&mut self) {
        self.help_open = false;
    }

    pub fn is_help_open(&self) -> bool {
        self.help_open
    }

    /// Store the latest multi-GPU sample and extend each GPU's utilization
    /// trend. Trends of GPUs that left the list are dropped.
    pub fn push_fleet(&mut self, gpus: &[GpuStats]) {
        let now = Instant::now();
        self.gpu_fleet_history
            .retain(|key, _| gpus.iter().any(|gpu| gpu.device.key() == key.as_str()));
        for gpu in gpus {
            let key = gpu.device.key();
            if key.is_empty() {
                continue;
            }
            let history = self
                .gpu_fleet_history
                .entry(key.to_string())
                .or_insert_with(|| VecDeque::with_capacity(600));
            match gpu
                .utilization
                .filter(|value| gpu.available && value.is_finite())
            {
                Some(value) => history::push_history_at(history, value, now),
                None => history::mark_history_gap(history, now),
            }
        }
        self.gpu_fleet = gpus.to_vec();
    }

    /// This machine's GPUs for the per-server host load: the multi-GPU rows,
    /// or the single detail GPU on a one-GPU host.
    pub(crate) fn local_gpu_rows(&self, detail: &GpuStats) -> Vec<GpuStats> {
        if !self.gpu_fleet.is_empty() {
            self.gpu_fleet.clone()
        } else if detail.available {
            vec![detail.clone()]
        } else {
            Vec::new()
        }
    }

    /// The remote GPU source shown in the REMOTE GPUs table (the selected
    /// server's host), or `None` for a local server or an uncovered host.
    pub(crate) fn set_remote_gpu(&mut self, host: Option<crate::remote_gpu::RemoteGpuHost>) {
        self.remote_gpu = host;
    }

    pub(crate) fn remote_gpu(&self) -> Option<&crate::remote_gpu::RemoteGpuHost> {
        self.remote_gpu.as_ref()
    }

    /// Extend the utilization trend of every GPU of a remote source after a
    /// new sample (or mark a gap when the source failed).
    pub(crate) fn push_remote_gpu_sample(
        &mut self,
        host: &crate::remote_gpu::RemoteGpuHost,
        now: Instant,
    ) {
        let prefix = format!("{}|", host.key);
        if host.gpus.is_empty() {
            for (_, history) in self
                .remote_gpu_history
                .iter_mut()
                .filter(|(key, _)| key.starts_with(&prefix))
            {
                history::mark_history_gap(history, now);
            }
            return;
        }
        self.remote_gpu_history.retain(|key, _| {
            !key.starts_with(&prefix)
                || host
                    .gpus
                    .iter()
                    .any(|gpu| *key == remote_history_key(&host.key, gpu))
        });
        for gpu in &host.gpus {
            let history = self
                .remote_gpu_history
                .entry(remote_history_key(&host.key, gpu))
                .or_insert_with(|| VecDeque::with_capacity(600));
            match gpu.utilization.filter(|value| value.is_finite()) {
                Some(value) => history::push_history_at(history, value, now),
                None => history::mark_history_gap(history, now),
            }
        }
    }

    /// Expire a silent source and break its history at the stale deadline,
    /// even if the UI was stalled until a fresh update arrived.
    pub(crate) fn expire_remote_gpu(
        &mut self,
        host: &mut crate::remote_gpu::RemoteGpuHost,
        now: Instant,
        max_age_ms: u64,
    ) -> bool {
        let was_live = host.is_live();
        host.expire(now, max_age_ms);
        if was_live && !host.is_live() {
            let gap_at = host
                .updated
                .and_then(|at| at.checked_add(std::time::Duration::from_millis(max_age_ms)))
                .unwrap_or(now);
            self.push_remote_gpu_sample(host, gap_at);
            return true;
        }
        false
    }

    /// The selector pinned by a click at `(x, y)` on a GPU table row.
    pub(crate) fn click_gpu_row(&self, x: u16, y: u16) -> Option<GpuSelector> {
        self.gpu_table_hits
            .iter()
            .find(|(rect, _)| rect_contains(*rect, x, y))
            .map(|(_, selector)| selector.clone())
    }
}

/// Trend key of one remote GPU: source, then device identity or index.
pub(crate) fn remote_history_key(source: &str, gpu: &GpuStats) -> String {
    let device = gpu.device.key();
    if device.is_empty() {
        format!("{source}|#{}", gpu.index)
    } else {
        format!("{source}|{device}")
    }
}
