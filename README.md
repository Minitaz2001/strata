# Strata

**An exact-arithmetic building kernel and IBC Chapter 10 compliance merge gate in Rust/WASM.**

Strata compiles a building model into an integer/rational cellular complex (`B1`, `B2`, `B3`) cross-checked by exact equalities (`B1·B2 = 0`, `B2·B3 = 0`, exact `BigRat` area conservation). On top of that substrate it evaluates IBC 2021 Chapter 10 egress rules with independently checkable travel certificates and a split-invariant revision gate that blocks compliance regressions (lost exit, travel distance over limit, dead-end corridors, separation failures) while passing cosmetic wall splits and room renames. No floating-point threshold decides topology, visibility, or a compliance gate.

- **How it was built:** Built with Claude Code. I own the specification, compliance-rule design, verification architecture, and reported results.
- **Repository layout & attribution:** Strata's own kernel, IBC compliance engine, standalone certificate verifier, offline studio, and 18-page technical report live in `src/`, `tests/`, `verify/`, `studio/`, and `docs/`. The `bim/` directory vendors **BIMCraft** ([IPedrax/BIMCraft](https://github.com/IPedrax/BIMCraft), MIT OR Apache-2.0, see [`bim/VENDOR.md`](bim/VENDOR.md)) for native Revit/IFC authoring integration; vendored upstream code accounts for the majority of files in the repository.

**Open [`studio/Strata-Studio.html`](studio/Strata-Studio.html) in any modern browser.** It is one offline file: the release WASM kernel and six fixtures (including the 6-storey Brooklyn walk-up) are embedded, with no server, CDN, or `node_modules`. Every number on screen—including the in-browser certificate verifier and IFCX export—runs live in your tab.

## 1.0: a proof kernel under an authoring tool

The Revit layer (wall types and joins, door/window families, levels, grids, rooms, schedules, plans/sections/sheets, IFC
and `.rvt` exchange) comes from **BIMCraft** ([IPedrax/BIMCraft](https://github.com/IPedrax/BIMCraft), pure Rust,
MIT OR Apache-2.0, agent-driven); Strata checks what it authors, and what Revit, ArchiCAD or Bonsai export, through
IFC4 in and BCF 3.0 out:

```
python integrations/bimcraft/install.py --python <python with ifcopenshell+shapely>   # Strata > Strata Check in BIMCraft
python tools/strata_check.py model.ifc --base last.ifc --certificates                  # any authoring tool
```

Details, the coverage matrix, the fixed audit counterexamples (CE1, CE3, CE4, CE5) and what still keeps a practitioner in
Revit: [`docs/V1.md`](docs/V1.md).

## S9: BIMCraft inside Strata

BIMCraft's core is vendored in [`bim/`](bim/VENDOR.md); a BIMCraft model compiles to `building/1` natively
(`bim/crates/strata-bim`), the kernel gates BIMCraft Central's commits (`STRATA_GATE`), and the rooms-first solver hands
its plans to BIMCraft as walls, doors and stairs. Design: [`docs/S9.md`](docs/S9.md). The whole system, its maths, soundness
argument and limits: the technical report [`docs/paper/strata_report.pdf`](docs/paper/strata_report.pdf) (Typst source
and figure pipeline in `docs/paper`; renders by Sculta + Jolteon from the project's own models); a short overview in
[`docs/WHITEPAPER.md`](docs/WHITEPAPER.md).

## Why

1. **Whole-room proof-carrying compliance over exact geometry.** Every egress distance can emit a `strata.travel_certificate/1` (integer dual potentials + primal witness paths at `0.5 µm` resolution, plus a branch-and-bound triangle cover over exact cleared free space `F_c = R ⊖ K` proving `max_{p in F_c} d(p)` at BOTH `0 mm` and `305 mm` clearance) verified with zero trust by [`verify/check_certificate.py`](verify/check_certificate.py) (standalone or `--input model.json`) and in-browser JS.
2. **Exit-aware, split-invariant revision gates.** Canonical-line interval diffing makes wall splits at T-junctions a no-op (`empty_wall_diff: true`), demotes interior partition moves and room renames to advisory, and blocks only when a revision breaks an exit enclosure, loses an exit, or flips an IBC Chapter 10 predicate from pass to fail.
3. **Zero-dependency Rust/WASM at building scale.** Exact `i128` visibility predicates (43–95-bit budgets), sparse thermal elimination, and in-tree `BigInt`/`BigRat` with `serde_json` as the sole crate dependency—native CLI and `wasm32-unknown-unknown` from one codebase.
4. **Compact IR for agents (with honest caveats).** In the earlier `bimkernel/strata/exp1` benchmark (15 synthetic duplex tasks, small `n`), on the matched 9-task subset Haiku scored **9/9** on Strata's IR vs **4/9** on raw IFC via IfcOpenShell (Fisher two-sided `p ≈ 0.03`), while Opus scored **9/9** on both. However, the preregistered diagnostics ablation found ok/fail-only feedback (Arm C) matched or beat rich diagnostics (Arm A): Haiku **14/15** vs **13/16**, Sonnet **14/15** vs **10/12**. Those numbers are from `exp1` and were not re-measured in L0.6; a larger witness-feedback benchmark remains future work.

## Measured (1.0)

| Check / Benchmark | Result |
|---|---|
| Rust test suite | **82 / 82** (`cargo test --locked --release`) |
| Independent oracle (`verify/oracle.py`) | **15 / 15** checks (Shapely 2LSB, voxel cubical Betti, brute-force geodesics, scene vs Shapely, exit-aware + separation diff gate, discrete + `F_c` `0`/`305 mm` continuous certificates with 16/16 tamper rejections, sound lower bound with 5/5 tamper rejections, IFCX conservation, IFC4 → BCF round trip) |
| BIMCraft integration (`integrations/bimcraft/test_integration.py`) | Strata Check PyAddin runs inside `bimcraft-cli mcp`; deleting an interior door blocks `LOST_EXIT` and selects the affected rooms |
| Internal acceptance suite (Brooklyn walk-up, 74 rooms) | **16 / 16** authored revisions classified cleanly: 7/7 regressions blocked, 9/9 non-blocking edits passed |
| Global homology | tower `[1,0,0,0]`, atrium `[1,0,1,0]`, 3-storey ring `[1,1,0,0]`, Brooklyn walk-up `[1,0,0,0]` |
| Whole-room continuous egress (`wide_hole`) | **`0 mm`: `[13.313708, 13.313709] m`** (`13.313708 m` analytic); **`305 mm`: `[13.723510, 13.723513] m`** over exact `F_c = R ⊖ K` (16-gon `K`) |
| 64-column office, `305 mm` (audit CE5) | **14 s, converged `[44.344359, 44.344359] m`** |
| Brooklyn walk-up certificates (`74` rooms, all converged, 0.2–0.3 s) | **`0 mm`: `L5_A_Bed [55.755401, 55.755406] m`**; **`305 mm`: `L5_A_Bed [56.701442, 56.701448] m`** (verified standalone & `--input`) |
| Studio | Single offline HTML, 6 presets, 6 view modes + in-browser JS cert verifier (6-case browser tamper self-test) + growable WASM ABI + Load JSON / Export IFCX, self-test PASS in Node & headless Edge |

Schema and architecture details are documented in [`docs/SCHEMA.md`](docs/SCHEMA.md), [`docs/ARCHITECTURE.md`](docs/ARCHITECTURE.md), and [`docs/V1.md`](docs/V1.md).

## Quickstart

Requires standard Rust (`cargo`) and Python 3.10+ (`shapely` for `verify/oracle.py`; `verify/check_certificate.py` uses only the Python standard library).

```bash
cargo test --locked --release                 # 82 tests
cargo build --locked --release
./target/release/strata-l0 fixtures/three_storey_ring.json
./target/release/strata-l0 --ifcx fixtures/brooklyn_walkup.json
./target/release/strata-l0 --diff rev_a_out.json rev_b_out.json

python verify/oracle.py                       # 15 independent oracle checks
python verify/check_certificate.py compiled_with_certs.json --input model.json

python studio/build_studio.py                 # cargo wasm32 build + embed -> studio/Strata-Studio.html
python studio/verify_studio.py                # staleness, Node WASM, headless Edge self-test
```

## Module map (`src/`)

| Module | Role |
|---|---|
| `num.rs` | exact `i128` predicates, in-tree `BigInt` / `BigRat` |
| `homology.rs` | unit-coefficient gate, Z chain checks, dual-field sparse rank (`F_2 == F_p`), graph homology |
| `slab.rs` | strict ring validation, exact ear-clipping, `BigRat` convex clipping, 2LSB partition |
| `arrangement.rs` | exact segment noding and trapezoidal level overlays for gluing |
| `building.rs` | `building/1`: storeys, typed holes, doors, global glued complex, thermal, IBC/scene/cert wiring |
| `egress.rs` | exact `i128` regularized visibility, 16-gon clearance, portals, stairs, dense sampler, discrete + continuous certificates |
| `ibc.rs` | `ibc/1`: exit-enclosure stacks, exit-access travel, iterative block-cut common path, exact remoteness & capacity |
| `separation.rs` | `strata.separations/1`: exact `BigRat` fire-compartment union-find & wall/2LSB occupancy separation matrix |
| `ifcx.rs` | `ifcx/1`: deterministic IFC5 / IFCX ECS component-graph export |
| `scene.rs` | `strata.scene/1` buffers, boundary-loop extraction, prism/box scenes |
| `lineage.rs` | `strata.diff/1`: canonical lines, interval maps, moved walls, exit-aware, IBC, and separation regression gate |
| `thermal.rs`, `prism.rs`, `lib.rs` | sparse conductance solver, `prism/1`, box backend, WASM ABI |

## Honest limits

- **Travel certificate scope:** `continuous_claims[]` proves exact whole-room `[lo, hi]` worst-case bounds over `F_c = R ⊖ K` for all `clearance_mm >= 0` (default cap `2,048` leaves per room; `converged` records whether `hi - lo <= 1.0 mm`, and `pinched_unreachable_components` / `empty_fc_rooms` record disconnected or cleared-empty pockets).
- **Dense sampler direction:** The dense sampler (`egress.sampler`: `holes` by default, or `all`) gives a **lower bound** on continuous worst-case travel, tight to `sample_mm`. Default corners are exact for a single exit in a convex room but can miss interior farthest points when a room has multiple exits; use `sampler: "all"` or explicit `egress_sources` for audited figures.
- **Common path:** Room-level via biconnected blocks of the room-and-exit graph. A room in the 2-connected block of the super-sink reports common path `0` (exact for convex rooms, an underestimate where both routes bend around the same interior reflex corner).
- **IBC section references:** Section numbers and formulas in `src/ibc.rs` reflect IBC 2021 Chapter 10 (1004.5, 1005.3, 1005.5, 1006.2.1, 1006.3.3, 1007.1.1, 1016.2, 1017.3, 1020.5 dead-end corridors); sprinklered width exceptions and rated-corridor remoteness (1007.1.1 Ex. 1) are not yet modelled. Jurisdictional thresholds must be supplied explicitly under `code.limits`.
- **Zero-thickness slabs & contiguous stacking:** The global complex is the union of contiguous room prisms; wall/slab solids, drop soffits, and voids inside slabs are not modelled, and 2LSB does not distinguish 2a/2b thickness offsets.
- **Polygonal clearance:** Clearance uses a circumscribing 16-gon (an octagon before L0.9, audit CE3), not a circular disk: wall offsets lie in `[c, 1.0196c]`, so clearance is never underestimated, but off-axis corridors of width `[2c, 2.04c]` may be pinched conservatively; such pinches are reported, not hidden.
- **Dual-field homology check:** Comparing rank over `F_2` and one prime `F_p` is a fast bug detector for broken embeddings, not a universal torsion proof over all primes.
- **Doors on lattice points:** Door endpoints must lie on integer-mm lattice points of their wall (`gcd`-restricted on steep diagonals).
- **WASM buffer:** Legacy `input()` allocates 1 MiB initially; callers needing >1 MiB inputs use `input_buf(len)` (or `alloc(len)`/`dealloc(ptr, len)`).
