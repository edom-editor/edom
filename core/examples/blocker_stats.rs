//! What the blocker's converter makes of filter lists on disk: for each file the filters
//! converted and skipped, by reason, then the rule lists and how long the conversion took.
//!
//! ```text
//! cargo run --release -p edom-core --example blocker_stats -- [--out DIR] [--rules N] FILE...
//! ```
//!
//! With `--out` the rule lists are written to `DIR` as JSON, one file a list. The filter
//! lists are not part of this repository (they are GPL and CC BY-SA); fetch them yourself.

use std::time::Instant;

use edom_core::blocker::{convert, FilterSource, DEFAULT_RULES_PER_LIST};

fn main() {
    let mut out = None;
    let mut rules = DEFAULT_RULES_PER_LIST;
    let mut files = Vec::new();
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--out" => out = args.next(),
            "--rules" => rules = args.next().and_then(|n| n.parse().ok()).unwrap_or(rules),
            _ => files.push(arg),
        }
    }
    let texts: Vec<(String, String)> = files
        .iter()
        .map(|file| {
            let text = std::fs::read_to_string(file).unwrap_or_else(|e| panic!("{file}: {e}"));
            (file.clone(), text)
        })
        .collect();
    let sources: Vec<FilterSource<'_>> = texts
        .iter()
        .map(|(name, text)| FilterSource { name, text })
        .collect();
    let started = Instant::now();
    let conversion = convert(&sources, rules);
    let took = started.elapsed();
    for stats in &conversion.sources {
        let share = 100.0 * stats.converted() as f64 / stats.filters.max(1) as f64;
        println!(
            "{}\n  {} filters: {} converted ({share:.1}%: {} blocking, {} hiding), {} skipped",
            stats.name,
            stats.filters,
            stats.converted(),
            stats.network,
            stats.cosmetic,
            stats.skipped_total()
        );
        for (reason, count) in &stats.skipped {
            println!("  {count:>8}  {reason}");
        }
    }
    println!(
        "{} rule lists, {} rules, converted in {:.1} ms",
        conversion.lists.len(),
        conversion.rules(),
        took.as_secs_f64() * 1000.0
    );
    for list in &conversion.lists {
        println!(
            "  {}: {} rules, {} bytes",
            list.id,
            list.rules,
            list.json.len()
        );
        if let Some(dir) = &out {
            let path = std::path::Path::new(dir).join(format!("{}.json", list.id));
            std::fs::write(&path, &list.json).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
        }
    }
    if conversion.exceptions_dropped > 0 {
        println!("{} exceptions dropped", conversion.exceptions_dropped);
    }
}
