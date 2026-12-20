//! Replays the checked-in `fuzz/seeds` corpus under stable `cargo test`,
//! verifying no seed panics or produces an unreadable round-trip file.

use std::path::Path;

#[test]
fn fuzz_seed_corpora_replay_cleanly_under_stable_test() {
    let repo_root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let seeds_root = repo_root.join("fuzz/seeds");
    if !seeds_root.is_dir() {
        return;
    }

    let temp = tempfile::tempdir().unwrap();

    // 1. Replay `fuzz/seeds/rrd_file/*`.
    let rrd_seeds = seeds_root.join("rrd_file");
    if rrd_seeds.is_dir() {
        for entry in std::fs::read_dir(rrd_seeds).unwrap() {
            let entry = entry.unwrap();
            if !entry.file_type().unwrap().is_file() {
                continue;
            }
            let work = temp.path().join("seed.rrd");
            std::fs::copy(entry.path(), &work).unwrap();
            let Ok(info) = rondi::inspect_rrd_file(&work) else {
                continue;
            };
            for (idx, archive) in info.archives.iter().enumerate() {
                let _ = rondi::first_rrd_time(&work, idx);
                let _ = rondi::fetch_rrd_file(
                    &work,
                    &archive.consolidation,
                    info.last_update.saturating_sub(3_600),
                    info.last_update,
                    1,
                );
            }
            if let Ok(xml) = rondi::dump_rrd_file(&work) {
                let out = temp.path().join("roundtrip.rrd");
                let _ = std::fs::remove_file(&out);
                let _ = rondi::restore_rrd_file(&xml, &out, true, true);
            }
        }
    }

    // 2. Replay `fuzz/seeds/restore_xml/*` through both `.rrd` and native `Store::restore`.
    let xml_seeds = seeds_root.join("restore_xml");
    if xml_seeds.is_dir() {
        let store_dir = temp.path().join("native_xml_store");
        let store = rondi::Store::open(&store_dir).unwrap();
        for (i, entry) in std::fs::read_dir(xml_seeds).unwrap().enumerate() {
            let entry = entry.unwrap();
            if !entry.file_type().unwrap().is_file() {
                continue;
            }
            let data = std::fs::read(entry.path()).unwrap();
            let out = temp.path().join("from_xml.rrd");
            let _ = std::fs::remove_file(&out);
            let mut sink = std::io::sink();
            if rondi::restore_rrd_input(
                rondi::RestoreInput::Stdin(&data),
                &out,
                true,
                false,
                &mut sink,
            )
            .is_ok()
            {
                rondi::inspect_rrd_file(&out).expect("restored seed must inspect cleanly");
            }
            let _ = store.restore(&format!("seed_{i}"), &data, false);
        }
    }

    // 3. Replay `fuzz/seeds/native_store/*` across all four `native_store` modes.
    let native_seeds = seeds_root.join("native_store");
    assert!(
        native_seeds.is_dir(),
        "fuzz/seeds/native_store must exist for cargo-fuzz seed replay"
    );
    let mut native_count = 0usize;
    for (i, entry) in std::fs::read_dir(native_seeds).unwrap().enumerate() {
        let entry = entry.unwrap();
        if !entry.file_type().unwrap().is_file() {
            continue;
        }
        native_count += 1;
        let data = std::fs::read(entry.path()).unwrap();
        let Some((&mode, payload)) = data.split_first() else {
            continue;
        };
        let sub = temp.path().join(format!("native_seed_{i}"));
        std::fs::create_dir_all(&sub).unwrap();
        match mode % 4 {
            0 => {
                std::fs::write(sub.join("fuzz.rondi"), payload).unwrap();
                let store = rondi::Store::open(&sub).unwrap();
                let def = store
                    .definition("fuzz")
                    .expect("binary log seed must decode");
                assert!(!def.archives.is_empty());
                store
                    .export_snapshot("fuzz")
                    .expect("export_snapshot on seed");
            }
            1 => {
                let store = rondi::Store::open(&sub).unwrap();
                store
                    .import_snapshot("imported", payload)
                    .expect("snapshot seed must import");
                assert_eq!(store.fetch("imported").unwrap().database, "imported");
            }
            2 => {
                let store = rondi::Store::open(&sub).unwrap();
                store
                    .restore("restored", payload, false)
                    .expect("xml dump seed must restore");
                assert!(
                    !store
                        .definition("restored")
                        .unwrap()
                        .data_sources
                        .is_empty()
                );
            }
            _ => {
                {
                    let store = rondi::Store::open(&sub).unwrap();
                    store
                        .create(
                            "db",
                            rondi::DatabaseConfig {
                                step: 10,
                                heartbeat: 20,
                                rows: 16,
                                start: 1_700_000_000,
                            },
                        )
                        .unwrap();
                }
                std::fs::write(sub.join("rondi.journal"), payload).unwrap();
                let reopened = rondi::Store::open(&sub).unwrap();
                reopened
                    .recover_counting_skipped()
                    .expect("journal seed must replay");
            }
        }
    }
    assert!(native_count >= 4, "expected at least 4 native_store seeds");
}
