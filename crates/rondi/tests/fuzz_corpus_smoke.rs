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
}
