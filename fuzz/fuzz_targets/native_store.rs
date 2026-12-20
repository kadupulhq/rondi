//! Fuzz target for Rondi's native `.rondi` binary log, JSON snapshots,
//! native XML `Store::restore`, and `rondi.journal` crash recovery.
#![no_main]
use libfuzzer_sys::fuzz_target;
use rondi::{Consolidation, DatabaseConfig, RrdDumpHeader, Store, StoreOptions, Update};
use std::time::Duration;

fuzz_target!(|data: &[u8]| {
    let Some((&mode, payload)) = data.split_first() else {
        return;
    };
    let root = rondi_fuzz::scratch().join("native_store");
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).expect("create fuzz store dir");
    let options = StoreOptions {
        max_rows: 1_024,
        idempotency_window: Duration::from_secs(60),
    };

    match mode % 4 {
        // 0: Raw `.rondi` binary log / snapshot file on disk.
        0 => {
            std::fs::write(root.join("fuzz.rondi"), payload).expect("write .rondi");
            let Ok(store) = Store::open_with(&root, options) else {
                return;
            };
            if let Ok(def) = store.definition("fuzz") {
                let _ = store.fetch("fuzz");
                for i in 0..def.archives.len() {
                    let _ = store.fetch_archive("fuzz", i);
                }
                let _ = store.fetch_range(
                    "fuzz",
                    Consolidation::Average,
                    def.start.saturating_sub(300),
                    def.start.saturating_add(600),
                    def.step.max(1),
                );
                let _ = store.dump("fuzz", RrdDumpHeader::None);
                let _ = store.info("fuzz", "fuzz.rondi");
                let _ = store.export_snapshot("fuzz");
                let readings = vec![Some(42.5); def.data_sources.len()];
                let _ = store.update_values(
                    "fuzz",
                    def.start.saturating_add(def.step.max(1) as i64),
                    &readings,
                );
            }
        }
        // 1: `Store::import_snapshot` with arbitrary bytes.
        1 => {
            let Ok(store) = Store::open_with(&root, options) else {
                return;
            };
            if store.import_snapshot("imported", payload).is_ok() {
                let _ = store.definition("imported");
                let _ = store.export_snapshot("imported");
            }
        }
        // 2: `Store::restore` (native XML restore) with arbitrary bytes.
        2 => {
            let Ok(store) = Store::open_with(&root, options) else {
                return;
            };
            let range_check = (mode & 4) != 0;
            if store.restore("restored", payload, range_check).is_ok() {
                let _ = store.definition("restored");
                let _ = store.dump("restored", RrdDumpHeader::Dtd);
            }
        }
        // 3: Raw `rondi.journal` recovery against a valid database.
        _ => {
            if let Ok(store) = Store::open_with(&root, options) {
                let _ = store.create(
                    "db",
                    DatabaseConfig {
                        step: 10,
                        heartbeat: 20,
                        rows: 16,
                        start: 1_700_000_000,
                    },
                );
                let _ = store.update(
                    "db",
                    Update {
                        timestamp: 1_700_000_010,
                        value: Some(1.0),
                    },
                );
            }
            std::fs::write(root.join("rondi.journal"), payload).expect("write journal");
            if let Ok(store) = Store::open_with(&root, options) {
                let _ = store.recover_counting_skipped();
            }
        }
    }
});
