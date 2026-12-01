//! Facts about the machine and the build, for the report header. Every probe degrades to
//! "unknown" rather than failing the bench.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

#[derive(Debug, Clone, PartialEq)]
pub struct Machine {
    /// When the run started, ISO 8601 UTC.
    pub utc: String,
    pub os: String,
    pub arch: String,
    pub cpu: String,
    pub physical_cores: Option<u32>,
    pub logical_cores: Option<u32>,
    /// Apple Silicon only.
    pub performance_cores: Option<u32>,
    pub efficiency_cores: Option<u32>,
    pub memory_bytes: Option<u64>,
    /// The compiler that built the bench (recorded by build.rs).
    pub rustc: String,
    /// `release` or `debug`, from `cfg!(debug_assertions)`.
    pub profile: String,
    pub opt_level: String,
    pub commit: String,
    /// Uncommitted changes in the work tree. `None` when git is unavailable.
    pub dirty: Option<bool>,
    /// Filled in once a Lisp runtime has started.
    pub racket: Option<String>,
    /// Median cost of one `Instant::now()` in nanoseconds. Each keystroke takes four readings.
    pub clock_ns: u64,
    /// 1, 5 and 15 minute load averages when the run started.
    pub load_average: Option<[f64; 3]>,
}

pub const UNKNOWN: &str = "unknown";

pub fn is_debug_build() -> bool {
    cfg!(debug_assertions)
}

/// Trimmed stdout of a command, if it ran, succeeded and printed something.
fn output_of(program: &str, args: &[&str]) -> Option<String> {
    let out = Command::new(program).args(args).output().ok()?;
    if !out.status.success() {
        return None;
    }
    let text = String::from_utf8(out.stdout).ok()?.trim().to_owned();
    (!text.is_empty()).then_some(text)
}

fn sysctl(name: &str) -> Option<String> {
    output_of("sysctl", &["-n", name])
}

fn sysctl_num<T: std::str::FromStr>(name: &str) -> Option<T> {
    sysctl(name)?.parse().ok()
}

/// The value of the first `key : value` line in `/proc/cpuinfo`-style text.
fn proc_field(text: &str, key: &str) -> Option<String> {
    text.lines().find_map(|line| {
        let (name, value) = line.split_once(':')?;
        (name.trim() == key).then(|| value.trim().to_owned())
    })
}

/// The first three numbers in `text`: `{ 1.92 2.10 2.05 }` from `sysctl vm.loadavg`, or the
/// start of `/proc/loadavg`.
fn parse_load_average(text: &str) -> Option<[f64; 3]> {
    let mut numbers = text
        .split_whitespace()
        .filter_map(|word| word.parse::<f64>().ok());
    Some([numbers.next()?, numbers.next()?, numbers.next()?])
}

fn load_average() -> Option<[f64; 3]> {
    let text = sysctl("vm.loadavg").or_else(|| std::fs::read_to_string("/proc/loadavg").ok())?;
    parse_load_average(&text)
}

fn os_description() -> String {
    if cfg!(target_os = "macos") {
        let name = output_of("sw_vers", &["-productName"]);
        let version = output_of("sw_vers", &["-productVersion"]);
        let build = output_of("sw_vers", &["-buildVersion"]);
        if let (Some(name), Some(version)) = (name, version) {
            return match build {
                Some(build) => format!("{name} {version} ({build})"),
                None => format!("{name} {version}"),
            };
        }
    }
    output_of("uname", &["-sr"]).unwrap_or_else(|| std::env::consts::OS.to_owned())
}

/// Format seconds since the Unix epoch as `YYYY-MM-DDThh:mm:ssZ`.
pub fn format_utc(epoch_secs: u64) -> String {
    edom_core::time::utc_date_time(i64::try_from(epoch_secs).unwrap_or(i64::MAX))
}

/// Median cost of one clock reading, from 10 001 back-to-back pairs.
fn clock_overhead_ns() -> u64 {
    let mut deltas: Vec<u64> = Vec::with_capacity(10_001);
    for _ in 0..10_001 {
        let a = Instant::now();
        let b = Instant::now();
        deltas.push(b.duration_since(a).as_nanos() as u64);
    }
    deltas.sort_unstable();
    deltas[deltas.len() / 2]
}

/// The repository root: `EDOM_ROOT` if set, otherwise the nearest ancestor of the current
/// directory (then of the bench's own source directory) that contains `lisp/runtime`.
pub fn find_root() -> Option<PathBuf> {
    if let Some(root) = std::env::var_os("EDOM_ROOT").filter(|v| !v.is_empty()) {
        return Some(PathBuf::from(root));
    }
    let starts = [
        std::env::current_dir().ok(),
        Some(PathBuf::from(env!("CARGO_MANIFEST_DIR"))),
    ];
    starts
        .into_iter()
        .flatten()
        .find_map(|start| walk_up_to_root(&start))
}

pub fn walk_up_to_root(start: &Path) -> Option<PathBuf> {
    start
        .ancestors()
        .find(|dir| dir.join("lisp").join("runtime").is_dir())
        .map(Path::to_path_buf)
}

fn git(root: Option<&Path>, args: &[&str]) -> Option<String> {
    let mut command = Command::new("git");
    if let Some(root) = root {
        command.arg("-C").arg(root);
    }
    let out = command.args(args).output().ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).trim().to_owned())
}

/// `racket --version`, trimmed to the version itself where the usual banner is recognised.
pub fn racket_version(racket: &Path) -> Option<String> {
    let banner = output_of(&racket.to_string_lossy(), &["--version"])?;
    let version = banner
        .strip_prefix("Welcome to ")
        .map(|rest| rest.trim_end_matches('.'))
        .unwrap_or(&banner);
    Some(version.to_owned())
}

impl Machine {
    pub fn probe(root: Option<&Path>) -> Machine {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());
        let cpuinfo = std::fs::read_to_string("/proc/cpuinfo").unwrap_or_default();
        let cpu = sysctl("machdep.cpu.brand_string")
            .or_else(|| proc_field(&cpuinfo, "model name"))
            .unwrap_or_else(|| UNKNOWN.to_owned());
        let logical_cores = sysctl_num("hw.logicalcpu").or_else(|| {
            std::thread::available_parallelism()
                .ok()
                .map(|n| n.get() as u32)
        });
        let memory_bytes = sysctl_num("hw.memsize").or_else(|| {
            let meminfo = std::fs::read_to_string("/proc/meminfo").ok()?;
            let kb: u64 = proc_field(&meminfo, "MemTotal")?
                .split_whitespace()
                .next()?
                .parse()
                .ok()?;
            Some(kb * 1024)
        });
        Machine {
            load_average: load_average(),
            utc: format_utc(now),
            os: os_description(),
            arch: std::env::consts::ARCH.to_owned(),
            cpu,
            physical_cores: sysctl_num("hw.physicalcpu"),
            logical_cores,
            performance_cores: sysctl_num("hw.perflevel0.physicalcpu"),
            efficiency_cores: sysctl_num("hw.perflevel1.physicalcpu"),
            memory_bytes,
            rustc: env!("EDOM_BENCH_RUSTC").to_owned(),
            profile: if is_debug_build() { "debug" } else { "release" }.to_owned(),
            opt_level: env!("EDOM_BENCH_OPT_LEVEL").to_owned(),
            commit: git(root, &["rev-parse", "--short=12", "HEAD"])
                .filter(|c| !c.is_empty())
                .unwrap_or_else(|| UNKNOWN.to_owned()),
            dirty: git(root, &["status", "--porcelain"]).map(|status| !status.is_empty()),
            racket: None,
            clock_ns: clock_overhead_ns(),
        }
    }

    /// `"16 physical, 16 logical (12 performance + 4 efficiency)"`, as far as it is known.
    pub fn cores(&self) -> String {
        let mut parts = Vec::new();
        if let Some(n) = self.physical_cores {
            parts.push(format!("{n} physical"));
        }
        if let Some(n) = self.logical_cores {
            parts.push(format!("{n} logical"));
        }
        if parts.is_empty() {
            return UNKNOWN.to_owned();
        }
        let mut text = parts.join(", ");
        if let (Some(p), Some(e)) = (self.performance_cores, self.efficiency_cores) {
            text.push_str(&format!(" ({p} performance + {e} efficiency)"));
        }
        text
    }

    pub fn memory(&self) -> String {
        match self.memory_bytes {
            Some(bytes) => format!("{:.0} GiB", bytes as f64 / (1u64 << 30) as f64),
            None => UNKNOWN.to_owned(),
        }
    }

    /// The commit with a `-dirty` suffix when the work tree has uncommitted changes.
    pub fn commit_label(&self) -> String {
        match self.dirty {
            Some(true) => format!("{}-dirty", self.commit),
            _ => self.commit.clone(),
        }
    }

    pub fn load(&self) -> String {
        match self.load_average {
            Some([one, five, fifteen]) => {
                format!("{one:.2} {five:.2} {fifteen:.2} (1, 5, 15 min, at start)")
            }
            None => UNKNOWN.to_owned(),
        }
    }

    /// Whether more work was runnable than there are cores when the run started. Latency
    /// tails measured then say more about the scheduler than about the code.
    pub fn is_busy(&self) -> bool {
        match (self.load_average, self.logical_cores) {
            (Some([one, ..]), Some(cores)) => one > f64::from(cores),
            _ => false,
        }
    }

    pub fn build(&self) -> String {
        format!("{} (opt-level {})", self.profile, self.opt_level)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn utc_formatting_matches_known_instants() {
        assert_eq!(format_utc(0), "1970-01-01T00:00:00Z");
        assert_eq!(format_utc(951_782_400), "2000-02-29T00:00:00Z");
        assert_eq!(format_utc(1_700_000_000), "2023-11-14T22:13:20Z");
        assert_eq!(format_utc(1_709_251_199), "2024-02-29T23:59:59Z");
        assert_eq!(format_utc(1_735_689_600), "2025-01-01T00:00:00Z");
        assert_eq!(format_utc(4_102_444_800), "2100-01-01T00:00:00Z");
    }

    #[test]
    fn probe_fills_every_field_with_something() {
        let machine = Machine::probe(find_root().as_deref());
        assert_eq!(machine.utc.len(), 20);
        assert!(!machine.os.is_empty());
        assert!(!machine.cpu.is_empty());
        assert!(machine.rustc.starts_with("rustc") || machine.rustc == UNKNOWN);
        assert!(machine.profile == "debug" || machine.profile == "release");
        assert!(!machine.commit.is_empty());
        assert!(!machine.cores().is_empty());
    }

    #[test]
    fn root_is_found_by_walking_up() {
        let bench = Path::new(env!("CARGO_MANIFEST_DIR"));
        let root = walk_up_to_root(&bench.join("src")).expect("root above bench/src");
        assert!(root.join("lisp/runtime").is_dir());
        assert!(root.join("bench").is_dir());
        assert_eq!(walk_up_to_root(Path::new("/")), None);
    }

    #[test]
    fn load_average_is_parsed_and_judged_against_the_core_count() {
        assert_eq!(
            parse_load_average("{ 1.92 2.10 2.05 }"),
            Some([1.92, 2.10, 2.05])
        );
        assert_eq!(
            parse_load_average("0.50 0.25 0.10 1/234 5678"),
            Some([0.5, 0.25, 0.1])
        );
        assert_eq!(parse_load_average("{ 1.0 }"), None);
        let mut machine = Machine::probe(None);
        machine.logical_cores = Some(8);
        machine.load_average = Some([8.5, 1.0, 1.0]);
        assert!(machine.is_busy());
        assert_eq!(machine.load(), "8.50 1.00 1.00 (1, 5, 15 min, at start)");
        machine.load_average = Some([7.9, 20.0, 20.0]);
        assert!(!machine.is_busy());
        machine.load_average = None;
        assert!(!machine.is_busy());
        assert_eq!(machine.load(), UNKNOWN);
    }

    #[test]
    fn cpuinfo_fields_are_read() {
        let text = "processor\t: 0\nmodel name\t: Some CPU @ 3.0GHz\nmodel name\t: other\n";
        assert_eq!(
            proc_field(text, "model name").as_deref(),
            Some("Some CPU @ 3.0GHz")
        );
        assert_eq!(proc_field(text, "flags"), None);
    }

    #[test]
    fn labels_degrade_gracefully() {
        let mut machine = Machine::probe(None);
        machine.physical_cores = None;
        machine.logical_cores = None;
        machine.memory_bytes = None;
        assert_eq!(machine.cores(), UNKNOWN);
        assert_eq!(machine.memory(), UNKNOWN);
        machine.physical_cores = Some(8);
        machine.logical_cores = Some(16);
        machine.performance_cores = None;
        assert_eq!(machine.cores(), "8 physical, 16 logical");
        machine.commit = "abc".into();
        machine.dirty = Some(true);
        assert_eq!(machine.commit_label(), "abc-dirty");
        machine.dirty = None;
        assert_eq!(machine.commit_label(), "abc");
    }
}
