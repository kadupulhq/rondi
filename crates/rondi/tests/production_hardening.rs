//! Production hardening, concurrency, arithmetic-boundary, and non-UTF-8
//! regression tests for `rondi`.

use rondi::graph::Graph;
use rondi::{
    ArchiveDefinition, ArgText, Consolidation, CreateOptions, DataSourceDefinition, DataSourceKind,
    DatabaseConfig, DatabaseDefinition, RrdDump, Store, StoreError, StoreOptions, Update,
    create_rrd, create_rrd_file, is_rrd_locking_mode, update_rrd_text_quiet, with_rrd_locking,
};
use std::sync::{Arc, Barrier};
use std::thread;
use std::time::Duration;

#[test]
fn concurrent_readers_never_see_corrupt_frames_during_in_place_appends() {
    let temp = tempfile::tempdir().unwrap();
    let store = Arc::new(Store::open(temp.path()).unwrap());
    store
        .create(
            "metrics",
            DatabaseConfig {
                step: 1,
                heartbeat: 10,
                rows: 64,
                start: 1_700_000_000,
            },
        )
        .unwrap();

    let barrier = Arc::new(Barrier::new(5));
    let writer_store = Arc::clone(&store);
    let writer_barrier = Arc::clone(&barrier);
    let writer = thread::spawn(move || {
        writer_barrier.wait();
        // Cross multiple 64-frame checkpoint boundaries while readers race.
        for step in 1..=600_i64 {
            writer_store
                .update(
                    "metrics",
                    Update {
                        timestamp: 1_700_000_000 + step,
                        value: Some(step as f64 * 0.5),
                    },
                )
                .unwrap();
        }
    });

    let mut readers = Vec::new();
    for _ in 0..4 {
        let reader_store = Arc::clone(&store);
        let reader_barrier = Arc::clone(&barrier);
        readers.push(thread::spawn(move || {
            reader_barrier.wait();
            for i in 0..250 {
                let fetched = reader_store.fetch("metrics").unwrap();
                assert_eq!(fetched.database, "metrics");
                if i % 25 == 0 {
                    let def = reader_store.definition("metrics").unwrap();
                    assert_eq!(def.step, 1);
                }
            }
        }));
    }

    writer.join().unwrap();
    for reader in readers {
        reader.join().unwrap();
    }
    let final_fetch = store.fetch("metrics").unwrap();
    assert_eq!(final_fetch.points.len(), 64);
    assert_eq!(final_fetch.points.last().unwrap().timestamp, 1_700_000_600);
}

#[test]
fn counter_derive_and_absolute_roundtrip_across_log_checkpoints() {
    let temp = tempfile::tempdir().unwrap();
    let def = DatabaseDefinition {
        step: 10,
        start: 1_700_000_000,
        data_sources: vec![
            DataSourceDefinition {
                name: "cnt".into(),
                kind: DataSourceKind::Counter,
                heartbeat: 30,
                min: Some(0.0),
                max: Some(1_000.0),
            },
            DataSourceDefinition {
                name: "drv".into(),
                kind: DataSourceKind::Derive,
                heartbeat: 30,
                min: None,
                max: None,
            },
            DataSourceDefinition {
                name: "abs".into(),
                kind: DataSourceKind::Absolute,
                heartbeat: 30,
                min: Some(0.0),
                max: None,
            },
        ],
        archives: vec![
            ArchiveDefinition {
                consolidation: Consolidation::Average,
                steps_per_row: 1,
                rows: 32,
                xff: 0.5,
            },
            ArchiveDefinition {
                consolidation: Consolidation::Max,
                steps_per_row: 2,
                rows: 16,
                xff: 0.5,
            },
        ],
    };

    {
        let store = Store::open(temp.path()).unwrap();
        store.create_database("rates", def.clone()).unwrap();
        // Multi-DS databases reject the single-DS `fetch` helper cleanly.
        assert!(matches!(
            store.fetch("rates"),
            Err(StoreError::InvalidConfig(_))
        ));
        // Out-of-bounds archive index is rejected cleanly.
        assert!(matches!(
            store.fetch_archive("rates", 99),
            Err(StoreError::InvalidConfig(_))
        ));

        // 270 updates cross multiple 64-frame checkpoint boundaries.
        for i in 1..=270_i64 {
            let t = 1_700_000_000 + 10 * i;
            let cnt = (i * 50) as f64;
            let drv = if i % 2 == 0 {
                (i * 10) as f64
            } else {
                (-i * 5) as f64
            };
            let abs = 20.0;
            store
                .update_values("rates", t, &[Some(cnt), Some(drv), Some(abs)])
                .unwrap();
        }
    }

    // Reopen from disk and verify definition and retained rows survived checkpointing.
    let reopened = Store::open(temp.path()).unwrap();
    assert_eq!(reopened.definition("rates").unwrap(), def);
    let archive0 = reopened.fetch_archive("rates", 0).unwrap();
    assert_eq!(archive0.rows.len(), 32);
    let last_row = archive0.rows.last().unwrap();
    assert_eq!(last_row.timestamp, 1_700_002_700);
    // Counter step delta 50 over 10s = 5.0; Absolute 20 over 10s = 2.0.
    assert_eq!(last_row.values[0], Some(5.0));
    assert_eq!(last_row.values[2], Some(2.0));
}

#[test]
fn journal_middle_line_corruption_is_detected_and_store_rrd_helpers_enforce_bounds() {
    let temp = tempfile::tempdir().unwrap();
    let cfg = DatabaseConfig {
        step: 10,
        heartbeat: 20,
        rows: 8,
        start: 1_700_000_000,
    };
    {
        let store = Store::open(temp.path()).unwrap();
        store.create("alpha", cfg).unwrap();
        store
            .update_durable(
                "alpha",
                Update {
                    timestamp: 1_700_000_010,
                    value: Some(1.0),
                },
                "id-1",
            )
            .unwrap();

        // Store `.rrd` convenience methods reject path traversal and missing `.rrd`.
        let rrd_path = temp.path().join("legacy.rrd");
        create_rrd_file(
            &rrd_path,
            1_700_000_000,
            10,
            &["DS:v:GAUGE:20:U:U".into()],
            &["RRA:AVERAGE:0.5:1:4".into()],
            false,
        )
        .unwrap();
        assert!(store.inspect_rrd("../legacy").is_err());
        assert!(store.inspect_rrd("legacy.rrd").is_err());
        assert_eq!(store.inspect_rrd("legacy").unwrap().step, 10);
        store
            .update_rrd("legacy", 1_700_000_010, Some(9.0))
            .unwrap();
        let rrd_fetch = store
            .fetch_rrd("legacy", "AVERAGE", 1_700_000_000, 1_700_000_010, 10)
            .unwrap();
        assert!(!rrd_fetch.rows.is_empty());
    }

    // Inject a corrupt non-trailing JSON line before a valid line in `rondi.journal`.
    let journal_path = temp.path().join("rondi.journal");
    let valid_line = std::fs::read_to_string(&journal_path).unwrap();
    std::fs::write(
        &journal_path,
        format!("{valid_line}{{corrupt-middle-line\n{valid_line}"),
    )
    .unwrap();

    let store = Store::open(temp.path()).unwrap();
    match store.recover_counting_skipped() {
        Err(StoreError::InvalidConfig(msg)) => assert!(msg.contains("journal line 2"), "{msg}"),
        other => panic!("expected journal line 2 corruption error, got {other:?}"),
    }
}

#[test]
fn native_restore_handles_extreme_lastupdate_and_enforces_store_limits() {
    let temp = tempfile::tempdir().unwrap();
    let store = Store::open_with(
        temp.path(),
        StoreOptions {
            max_rows: 2,
            idempotency_window: Duration::from_secs(60),
        },
    )
    .unwrap();

    let make_xml = |lastupdate: i64, rows: usize| -> String {
        let mut body = format!(
            "<rrd><version>0003</version><step>300</step><lastupdate>{lastupdate}</lastupdate>\
             <ds><name>v</name><type>GAUGE</type><minimal_heartbeat>600</minimal_heartbeat>\
             <min>NaN</min><max>NaN</max><last_ds>U</last_ds><value>0.0</value>\
             <unknown_sec>0</unknown_sec></ds>\
             <rra><cf>AVERAGE</cf><pdp_per_row>1</pdp_per_row><params><xff>0.5</xff></params>\
             <cdp_prep><ds><primary_value>0.0</primary_value><secondary_value>0.0</secondary_value>\
             <value>NaN</value><unknown_datapoints>0</unknown_datapoints></ds></cdp_prep><database>"
        );
        for _ in 0..rows {
            body.push_str("<row><v>1.0</v></row>");
        }
        body.push_str("</database></rra></rrd>");
        body
    };

    // Regression: `<lastupdate>` at `i64::MIN` must return an error, never panic on overflow.
    let overflow_xml = make_xml(i64::MIN, 2);
    assert!(
        store
            .restore("extreme", overflow_xml.as_bytes(), false)
            .is_err()
    );

    // Invalid database name rejected.
    let ok_xml = make_xml(1_700_000_000, 2);
    assert!(matches!(
        store.restore("../bad", ok_xml.as_bytes(), false),
        Err(StoreError::InvalidName)
    ));

    // Archive exceeding `max_rows` rejected.
    let too_many_rows = make_xml(1_700_000_000, 3);
    assert!(matches!(
        store.restore("big", too_many_rows.as_bytes(), false),
        Err(StoreError::InvalidConfig(_))
    ));

    // Valid restore succeeds once and rejects duplicate target name with AlreadyExists.
    store.restore("valid", ok_xml.as_bytes(), false).unwrap();
    assert!(matches!(
        store.restore("valid", ok_xml.as_bytes(), false),
        Err(StoreError::AlreadyExists(_))
    ));
}

#[test]
fn zero_ds_multi_archive_dump_amplification_and_graph_i64_min_are_safe() {
    let temp = tempfile::tempdir().unwrap();
    let crafted = temp.path().join("zero_ds_many_archives.rrd");

    // 0 DS, 20 archives each claiming `rows` equal to the file size: each
    // archive alone fits `rows <= file_len`, but their sum exceeds `file_len`.
    let rra_count = 20_u64;
    let total_len = 128 + (rra_count as usize) * 120 + 16 + (rra_count as usize) * 8;
    let mut bytes = vec![0u8; 128 + (rra_count as usize) * 120];
    bytes[..4].copy_from_slice(b"RRD\0");
    bytes[4..9].copy_from_slice(b"0003\0");
    bytes[16..24].copy_from_slice(&8.642135e130_f64.to_le_bytes());
    bytes[24..32].copy_from_slice(&0_u64.to_le_bytes());
    bytes[32..40].copy_from_slice(&rra_count.to_le_bytes());
    bytes[40..48].copy_from_slice(&300_u64.to_le_bytes());
    for i in 0..(rra_count as usize) {
        let rra = 128 + i * 120;
        bytes[rra..rra + 7].copy_from_slice(b"AVERAGE");
        bytes[rra + 24..rra + 32].copy_from_slice(&(total_len as u64).to_le_bytes());
        bytes[rra + 32..rra + 40].copy_from_slice(&1_u64.to_le_bytes());
        bytes[rra + 40..rra + 48].copy_from_slice(&0.5_f64.to_le_bytes());
    }
    bytes.extend_from_slice(&1_700_000_000_i64.to_le_bytes());
    bytes.extend_from_slice(&0_u64.to_le_bytes());
    bytes.resize(total_len, 0);
    std::fs::write(&crafted, &bytes).unwrap();
    assert!(RrdDump::open_path(&crafted).is_err());

    // Pre-1980 `start = i64::MIN` is rejected cleanly during element parsing,
    // and an allowed post-1980 `graph -Z` with `step = i64::MAX as u64` does
    // not overflow `unknown_series`.
    let mut pre1980 = Graph::new(i64::MIN, i64::MIN + 600, 300);
    pre1980.allow_missing_ds = true;
    let missing_path = temp.path().join("absent.rrd");
    let def_arg =
        ArgText::from(format!("DEF:missing={}:x:AVERAGE", missing_path.display()).as_str());
    assert!(
        pre1980
            .parse_elements(std::slice::from_ref(&def_arg), &|_, _, s, e| Ok((s, e)))
            .is_err()
    );

    let mut graph = Graph::new(315_360_000, 315_360_600, i64::MAX as u64);
    graph.allow_missing_ds = true;
    graph
        .parse_elements(&[def_arg], &|_, _, s, e| Ok((s, e)))
        .unwrap();
    graph
        .fetch(&mut |_| Err(StoreError::Rrd("no daemon".into())))
        .unwrap();

    // Locking mode predicate and thread-local wrapper coverage.
    for valid in ["", "try", "block", "none"] {
        assert!(is_rrd_locking_mode(valid), "{valid}");
    }
    assert!(!is_rrd_locking_mode("bogus"));
    assert_eq!(with_rrd_locking("none", || 42), 42);
}

#[test]
fn update_preserves_raw_non_utf8_ds_and_cf_error_bytes() {
    let temp = tempfile::tempdir().unwrap();
    let base = temp.path().join("base.rrd");
    create_rrd_file(
        &base,
        1_000_000_000,
        10,
        &["DS:a:GAUGE:20:U:U".into()],
        &["RRA:AVERAGE:0.5:1:5".into()],
        false,
    )
    .unwrap();
    let template = std::fs::read(&base).unwrap();

    // Patch CF name to non-UTF-8 `BOG\xffCF`.
    let bad_cf_path = temp.path().join("bad_cf.rrd");
    let mut bad_cf = template.clone();
    let cf_offset = 128 + 120;
    bad_cf[cf_offset..cf_offset + 20].fill(0);
    bad_cf[cf_offset..cf_offset + 6].copy_from_slice(b"BOG\xffCF");
    std::fs::write(&bad_cf_path, bad_cf).unwrap();
    let err = update_rrd_text_quiet(&bad_cf_path, None, &["1000000010:1"], false).unwrap_err();
    assert_eq!(
        match err {
            StoreError::RrdExpressionBytes(bytes) => bytes,
            other => panic!("expected RrdExpressionBytes, got {other:?}"),
        },
        b"unknown consolidation function 'BOG\xffCF'"
    );

    // Patch DS type to non-UTF-8 `DS\xfeT`: direct reading -> RrdExpressionBytes;
    // skipped reading -> post-loop RrdBytes.
    let bad_ds_path = temp.path().join("bad_ds.rrd");
    let mut bad_ds = template;
    let ds_type_offset = 128 + 20;
    bad_ds[ds_type_offset..ds_type_offset + 20].fill(0);
    bad_ds[ds_type_offset..ds_type_offset + 4].copy_from_slice(b"DS\xfeT");
    std::fs::write(&bad_ds_path, &bad_ds).unwrap();
    let err = update_rrd_text_quiet(&bad_ds_path, None, &["1000000010:1"], false).unwrap_err();
    assert_eq!(
        match err {
            StoreError::RrdExpressionBytes(bytes) => bytes,
            other => panic!("expected RrdExpressionBytes, got {other:?}"),
        },
        b"rrd contains unknown DS type : 'DS\xfeT'"
    );

    // Skipped reading completing a PDP -> first_run_error (`RrdExpressionBytes`).
    std::fs::write(&bad_ds_path, &bad_ds).unwrap();
    let err = update_rrd_text_quiet(&bad_ds_path, None, &["1000000010:U"], false).unwrap_err();
    assert_eq!(
        match err {
            StoreError::RrdExpressionBytes(bytes) => bytes,
            other => panic!("expected RrdExpressionBytes, got {other:?}"),
        },
        b"unknown data acquisition function 'DS\xfeT'"
    );

    // Sub-step skipped reading completing no PDP -> post-loop `RrdBytes`.
    std::fs::write(&bad_ds_path, &bad_ds).unwrap();
    let err = update_rrd_text_quiet(&bad_ds_path, None, &["1000000005:U"], false).unwrap_err();
    assert_eq!(
        match err {
            StoreError::RrdBytes(bytes) => bytes,
            other => panic!("expected RrdBytes, got {other:?}"),
        },
        b"unknown data acquisition function 'DS\xfeT'"
    );

    // Public `create_rrd` preserves valid UTF-8 private-use scalar values
    // (`U+10FF80..=U+10FFFF`) verbatim without interpreting them as `ArgText` pieces.
    let pua_tpl = "missing-\u{10ff80}.rrd";
    let err = create_rrd(
        temp.path().join("pua_out.rrd"),
        &CreateOptions {
            template: Some(pua_tpl),
            ..CreateOptions::default()
        },
        &["RRA:AVERAGE:0.5:1:4".into()],
    )
    .unwrap_err();
    assert_eq!(
        err.to_string(),
        format!("Cannot open template RRD {pua_tpl}")
    );
}
