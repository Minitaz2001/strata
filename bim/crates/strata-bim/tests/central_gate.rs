//! Strata's gate on Central's commits, on the corner-lot building of the round-2 audit (strata-audit 2026-12-15-e2e2):
//! agents push the architect's revisions; the ones that keep egress land, the ones that regress it are refused with the
//! kernel's codes, and the head never moves for a refused one.

use std::path::{Path, PathBuf};

use bimcraft_core::central::{self, Batch, Central, Rejected};
use strata_bim::{Options, central_gate, check, compile};

fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../fixtures/bim").join(name)
}

fn script(name: &str) -> Result<Batch, String> {
    std::fs::read_to_string(fixture(name)).map(Batch::Script).map_err(|e| format!("{name}: {e}"))
}

fn sprinklered() -> Options {
    Options { sprinklered: Some(true), ..Options::default() }
}

#[test]
fn native_compile_passes_the_corner_building() -> Result<(), String> {
    let m = bimcraft_core::engine::read_project(&fixture("corner4.bimc"), None)?;
    let c = compile(&m, &sprinklered())?;
    let out = check(&c)?;
    assert_eq!(out["ibc"]["pass"], true, "{}", out["ibc"]["storeys"]);
    let rooms: usize = c.building["storeys"].as_array().into_iter().flatten().map(|s| s["rooms"].as_array().map_or(0, Vec::len)).sum();
    assert_eq!(rooms, 82);
    // stair widths reach the kernel: every upper storey's capacity is decided (round 2's bridge issue #1)
    for s in out["ibc"]["storeys"].as_array().into_iter().flatten().skip(1) {
        assert_eq!(s["predicates"]["capacity"], "pass", "{}", s["storey"]);
    }
    Ok(())
}

#[test]
fn central_refuses_what_the_gate_blocks_and_keeps_the_rest() -> Result<(), String> {
    let m = bimcraft_core::engine::read_project(&fixture("corner4.bimc"), None)?;
    central::set_gate(Some(central_gate(sprinklered())));
    let mut c = Central::new((*m).clone())?;
    let result = (|| {
        // alice slides a unit entry: egress kept, lands as v1
        let a = c.submit("alice", 0, script("rev_entry_move.txt")?);
        if a.is_err() {
            return Err(format!("alice: {a:?}"));
        }
        assert_eq!(c.version(), 1);
        // bob, from v0, deletes the cafe's second exit: rebased over v1, then refused by the gate (LOST_EXIT)
        match c.submit("bob", 0, script("rev_cafe_window.txt")?) {
            Err(Rejected::Gated { why, since }) => {
                assert!(why.contains("LOST_EXIT"), "{why}");
                assert_eq!(since.len(), 1, "rebased over alice's v1");
            }
            other => return Err(format!("bob: expected the gate to refuse it, got {other:?}")),
        }
        // carol narrows stair 2's street door below 813 mm: CAPACITY on L2-L4
        match c.submit("carol", 1, script("rev_s2_narrow.txt")?) {
            Err(Rejected::Gated { why, .. }) => assert!(why.contains("CAPACITY"), "{why}"),
            other => return Err(format!("carol: expected the gate to refuse it, got {other:?}")),
        }
        assert_eq!(c.version(), 1, "a refused batch never moves the head");
        // dana renames a unit (names and tenancy): egress kept, lands as v2
        let d = c.submit("dana", 1, script("rev_rename.txt")?);
        if d.is_err() {
            return Err(format!("dana: {d:?}"));
        }
        assert_eq!(c.version(), 2);
        Ok(())
    })();
    central::set_gate(None);
    result
}
