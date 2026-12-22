use std::sync::atomic::{AtomicU64, AtomicU8, Ordering::Relaxed};

/// How far a running scan is, for display only: 100% doesn't mean the results are ready.
#[derive(Default)]
pub struct Progress {
    pub items: AtomicU64,
    pub bytes: AtomicU64,
    stage: AtomicU8,
    done: AtomicU64,
    total: AtomicU64,
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Debug)]
pub enum Stage {
    Listing,
    Sizes,
    Tree,
}

impl Progress {
    /// Enter a stage of about `total` steps (0 = unknown).
    pub(crate) fn enter(&self, stage: Stage, total: u64) {
        self.done.store(0, Relaxed);
        self.total.store(total, Relaxed);
        self.stage.store(stage as u8, Relaxed);
    }
    pub(crate) fn step(&self, n: u64) {
        self.done.fetch_add(n, Relaxed);
    }
    pub fn stage(&self) -> Stage {
        match self.stage.load(Relaxed) {
            0 => Stage::Listing,
            1 => Stage::Sizes,
            _ => Stage::Tree,
        }
    }
    /// How far through the current stage, if its size is known.
    pub fn fraction(&self) -> Option<f64> {
        let total = self.total.load(Relaxed);
        (total > 0).then(|| (self.done.load(Relaxed) as f64 / total as f64).min(1.0))
    }
}
