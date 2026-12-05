#![cfg(unix)]
//! Frozen vectors for opening an `.rrd` file: the header checks and their
//! order, the version field, section and data sizes, and the read commands
//! (`info`, `first`, `last`, `lastupdate`, `fetch`, `dump`) on valid,
//! corrupted and old-layout files. The behavior is specified in
//! docs/compatibility/open.md; the vectors under tests/data/open were
//! recorded from RRDtool 1.11.0 by scripts/gen-open-vectors.py. With an
//! RRDtool 1.11.0 oracle on PATH, or always under RONDI_REQUIRE_ORACLE=1,
//! the cases also run live against it.

mod common;
#[path = "spec_vectors/mod.rs"]
mod spec_vectors;

use std::process::Command;

use spec_vectors::{Expect, Suite};

fn suite() -> Suite {
    Suite::new("open", false)
}

#[test]
fn open_vectors_cover_the_specification() {
    let suite = suite();
    let cases = suite.cases();
    let vectors = suite.vectors();
    let mut ids = std::collections::BTreeSet::new();
    for case in &cases {
        assert!(ids.insert(&case.id), "duplicate id {}", case.id);
        assert!(vectors.contains_key(&case.id), "no vector for {}", case.id);
        if case.expect == Expect::Divergent {
            assert!(
                case.note.starts_with("OP-div-"),
                "{}: no divergence id",
                case.id
            );
        }
    }
    let stderr = |needle: &str| {
        vectors.values().any(|sections| {
            sections.iter().any(|(name, body)| {
                name == "stderr" && body.windows(needle.len()).any(|w| w == needle.as_bytes())
            })
        })
    };
    for needle in [
        "is not an RRD file",
        "created on another architecture",
        "can't handle RRD file version",
        "rrd->stat_head",
        "rrd->ds_def",
        "rrd->rra_def",
        "rrd->live_head",
        "rrd->pdp_prep",
        "rrd->cdp_prep",
        "rrd->rra_ptr",
        "is too small (should be",
        "opening '",
        "mmaping file '",
    ] {
        assert!(stderr(needle), "no vector shows {needle:?}");
    }
    assert!(cases.len() >= 400, "only {} cases", cases.len());
}

#[test]
fn rondi_matches_frozen_open_vectors() {
    spec_vectors::replay_rondi(&suite());
}

#[test]
fn rrdtool_reproduces_open_vectors_and_rondi_matches_it() {
    if Command::new("rrdtool").arg("--version").output().is_err() {
        common::skipped("skipping live open vectors: rrdtool is not installed".into());
        return;
    }
    common::require_oracle();
    spec_vectors::replay_oracle(&suite());
}
