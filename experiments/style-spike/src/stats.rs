//! Timing helpers. Medians are the figure to read; the machine is shared.

use std::time::{Duration, Instant};

pub struct Samples(Vec<Duration>);

impl Samples {
    pub fn new() -> Samples {
        Samples(Vec::new())
    }

    pub fn push(&mut self, d: Duration) {
        self.0.push(d);
    }

    pub fn time<T>(&mut self, f: impl FnOnce() -> T) -> T {
        let start = Instant::now();
        let out = f();
        self.0.push(start.elapsed());
        out
    }

    fn sorted(&self) -> Vec<Duration> {
        let mut v = self.0.clone();
        v.sort();
        v
    }

    pub fn median(&self) -> Duration {
        let v = self.sorted();
        v[v.len() / 2]
    }

    pub fn quantile(&self, q: f64) -> Duration {
        let v = self.sorted();
        v[((v.len() - 1) as f64 * q).round() as usize]
    }

    pub fn min(&self) -> Duration {
        self.sorted()[0]
    }

    /// `label  n  min  p50  p90` in microseconds.
    pub fn report(&self, label: &str) {
        println!(
            "{label:<58} n={:<5} min {:>10.1} us   p50 {:>10.1} us   p90 {:>10.1} us",
            self.0.len(),
            us(self.min()),
            us(self.median()),
            us(self.quantile(0.9)),
        );
    }
}

impl Default for Samples {
    fn default() -> Self {
        Samples::new()
    }
}

pub fn us(d: Duration) -> f64 {
    d.as_secs_f64() * 1e6
}

pub fn ms(d: Duration) -> f64 {
    d.as_secs_f64() * 1e3
}

/// The 1-minute load average, read from `sysctl`, for the report.
pub fn load_average() -> String {
    std::process::Command::new("sysctl")
        .args(["-n", "vm.loadavg"])
        .output()
        .ok()
        .and_then(|o| String::from_utf8(o.stdout).ok())
        .map_or_else(|| "unknown".to_owned(), |s| s.trim().to_owned())
}
