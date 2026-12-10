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

    /// The selector pinned by a click at `(x, y)` on a GPU table row.
    pub(crate) fn click_gpu_row(&self, x: u16, y: u16) -> Option<GpuSelector> {
        self.gpu_table_hits
            .iter()
            .find(|(rect, _)| rect_contains(*rect, x, y))
            .map(|(_, selector)| selector.clone())
    }
}
