//! Times Rondi's `.rondi` store and its `.rrd` implementation on the workload of
//! the RRDtool library harness in `scripts/perf-compare/format/`: one GAUGE
//! source, one 120-row AVERAGE archive, a 1-second step. Run by `scripts/perf-compare/format/run.sh`.
//!
//! usage: format_compare ROOT rondi|rrd UPDATES FETCHES nosync|sync
//!
//! `rondi` syncs every update itself; run it under `eatmydata` to measure it
//! without syncs. For `rrd`, `sync` makes this harness call `fdatasync` on
//! the file after every update, as the library harness does for RRDtool. The
//! `.rrd` file must already exist as `ROOT/bench.rrd`.
#![forbid(unsafe_code)]

use rondi::{DatabaseConfig, Store, Update};
use std::time::Instant;

const START: i64 = 1_700_000_000;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    // `cargo bench` passes `--bench`; ignore it so the target also builds there.
    let args: Vec<&str> = args
        .iter()
        .map(String::as_str)
        .filter(|arg| !arg.starts_with("--"))
        .collect();
    let [root, format, updates, fetches, sync] = args[..] else {
        eprintln!("usage: format_compare ROOT rondi|rrd UPDATES FETCHES nosync|sync");
        return;
    };
    let updates: i64 = updates.parse().unwrap();
    let fetches: usize = fetches.parse().unwrap();
    let sync = sync == "sync";
    let store = Store::open(root).unwrap();
    let value = |index: i64| Some((index % 100) as f64);
    let (update_seconds, fetch_seconds) = match format {
        "rondi" => {
            store
                .create(
                    "bench",
                    DatabaseConfig {
                        step: 1,
                        heartbeat: 2,
                        rows: 120,
                        start: START,
                    },
                )
                .unwrap();
            let began = Instant::now();
            for index in 1..=updates {
                let update = Update {
                    timestamp: START + index,
                    value: value(index),
                };
                store.update("bench", update).unwrap();
            }
            let update_seconds = began.elapsed().as_secs_f64();
            let began = Instant::now();
            for _ in 0..fetches {
                std::hint::black_box(store.fetch("bench").unwrap());
            }
            (update_seconds, began.elapsed().as_secs_f64())
        }
        "rrd" => {
            let path = std::path::Path::new(root).join("bench.rrd");
            let began = Instant::now();
            for index in 1..=updates {
                store
                    .update_rrd("bench", START + index, value(index))
                    .unwrap();
                if sync {
                    std::fs::File::open(&path).unwrap().sync_data().unwrap();
                }
            }
            let update_seconds = began.elapsed().as_secs_f64();
            let began = Instant::now();
            let last = START + updates;
            for _ in 0..fetches {
                std::hint::black_box(
                    store
                        .fetch_rrd("bench", "AVERAGE", last - 120, last, 1)
                        .unwrap(),
                );
            }
            (update_seconds, began.elapsed().as_secs_f64())
        }
        other => panic!("unknown format {other}"),
    };
    println!(
        "{{\"impl\":\"rondi-{format}\",\"sync\":{sync},\"updates_per_s\":{:.1},\"fetches_per_s\":{:.1}}}",
        updates as f64 / update_seconds,
        fetches as f64 / fetch_seconds
    );
}
