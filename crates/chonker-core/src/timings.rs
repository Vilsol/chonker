use std::sync::Mutex;
use std::time::Duration;

/// How long each part of a scan took, for `--timings`.
#[derive(Default)]
pub struct Timings {
    entries: Mutex<Vec<(&'static str, Duration)>>,
}

impl Timings {
    pub fn record(&self, label: &'static str, d: Duration) {
        self.entries.lock().unwrap().push((label, d));
    }
    /// In the order they were recorded.
    pub fn entries(&self) -> Vec<(&'static str, Duration)> {
        self.entries.lock().unwrap().clone()
    }
}

/// Run `f`, noting how long it took if `t` is given.
pub fn timed<T>(t: Option<&Timings>, label: &'static str, f: impl FnOnce() -> T) -> T {
    match t {
        Some(t) => {
            let s = std::time::Instant::now();
            let r = f();
            t.record(label, s.elapsed());
            r
        }
        None => f(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn records_and_reads_back() {
        let t = Timings::default();
        t.record("a", Duration::from_millis(5));
        timed(Some(&t), "b", || {});
        let e = t.entries();
        assert_eq!(e.len(), 2);
        assert_eq!(e[0].0, "a");
        assert_eq!(e[1].0, "b");
    }
    #[test]
    fn timed_none_is_noop_and_returns_value() {
        assert_eq!(timed(None, "x", || 42), 42);
    }
}
