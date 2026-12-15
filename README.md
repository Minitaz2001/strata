# Strata

**An exact cellular building kernel and IBC Chapter 10 plan-check engine in zero-dependency Rust/WASM.**

Strata compiles a building into parallel exact geometric structures cross-checked against one integer/rational cell complex `(B1, B2, B3)` by exact equalities (`B1·B2 = 0`, `B2·B3 = 0`, overlay area == 2LSB area == room area as `BigRat` equalities). On top of that substrate it computes clearance-aware egress with independently checkable travel certificates, IBC 2021 Chapter 10 exit semantics, and a re-fragmentation-invariant semantic diff with an exit-aware issue gate. No floating point decides topology, visibility, or a gate.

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
| Independent oracle (`verify/oracle.py`) | **15 / 15** checks (Shapely 2LSB, voxel cubical Betti, brute-force geodesics, scene vs Shapely, exit-aware + separation diff gate, discrete + `F_c` `0`/`305 mm` continuous certificates + `--input` + **16/16** tamper rejections, IFCX conservation, 1.0 sound lower bound + **5/5** tamper rejections, IFC4 → BCF round trip on BIMCraft-authored IFC) |
| BIMCraft integration (`integrations/bimcraft/test_integration.py`) | the Strata Check PyAddin runs inside `bimcraft-cli mcp`; deleting an interior door blocks `LOST_EXIT` and selects the rooms |
| Practitioner acceptance (Brooklyn walk-up) | **16 / 16** revisions classified cleanly: 7/7 real code regressions blocked, 9/9 non-blocking edits passed (zero misses, zero false alarms) |
| Performance (`i128` visibility + sparse thermal + ID maps, byte-identical answers) | `corr_48`: **53.98 s → 0.171 s (316×)**; `rect_r64_s1`: **21.45 s → 0.091 s (235×)**; `rect_r64_s8` (512 rooms): **164.96 s → 0.739 s (223×)**; `tall_r16_s256` (256 storeys, 4,096 rooms): **76.77 s → 4.078 s (18.8×)** |
| Global homology | tower `[1,0,0,0]`, atrium `[1,0,1,0]`, 3-storey ring `[1,1,0,0]`, Brooklyn walk-up `[1,0,0,0]` |
| Whole-room continuous egress (`wide_hole`) | **`0 mm`: `[13.313708, 13.313709] m`** (`13.313708 m` analytic); **`305 mm`: `[13.723510, 13.723513] m`** over exact `F_c = R ⊖ K` (16-gon `K`) |
| 64-column office, `305 mm` (audit CE5) | **14 s, converged `[44.344359, 44.344359] m`** (L0.8: unconverged `[44.34, 82.31] m`) |
| Brooklyn walk-up certificates (`74` rooms, all converged, 0.2–0.3 s) | **`0 mm`: `L5_A_Bed [55.755401, 55.755406] m`**; **`305 mm`: `L5_A_Bed [56.701442, 56.701448] m`** (verified standalone & `--input`); sound lower bound `53.05 m` / `52.62 m` (non-convex unit: conservative) |
| Studio | Single offline HTML, 6 presets, 6 view modes + `0`/`305 mm` JS cert verifier + live 6/6 tamper self-test + growable WASM ABI + Load JSON / Export IFCX, rebuilt byte-identically, self-test PASS in Node & headless Edge |

## L0.8: what changed

- **Explicit exact `F_c = R ⊖ K` materialization & continuous covers at ALL `clearance_mm >= 0` (`"continuous_scope": "whole_room_exact_fc"`).** Uses `LevelOverlay` over `∂R` and wall-edge 16-gon obstacles `e ⊕ K` to extract exact free-space boundary loops (`fc_boundary_loops`, `fc_area2_2x_rat`), honestly recording pinched-off unreachable pockets (`pinched_unreachable_components`) and cleared-empty rooms (`empty_fc_rooms`), with exact `sub_scale` or `BigRat` `"rational"` fallback for arbitrary angled wall intersections.
- **Zero-trust end-to-end verifier (`verify/check_certificate.py [--input model.json]`).** Standalone mode now also verifies every discrete `vis` edge stays strictly inside `F_c` (via `room_regions[]`), checks leaf obstacle disjointness and `∂(Σ T_i) == ∂F_c` at both `0 mm` and `305 mm`, and validates `pinched_unreachable_components` and `empty_fc_rooms` directly against exact `F_c`; `--input model.json` additionally cross-checks room polygons, portal anchor widths (`>= 2c`), and raw IBC Chapter 10 verdicts (expanding `verify/oracle.py` to **16/16** tamper rejections).
- **IBC 1020.5 dead-end corridor limit (`"corridor": true`, `code.limits.dead_end_m`/`dead_end_ft`).** Computes connected dead-end corridor pockets outside the two-way biconnected block (`max_dead_end_m`, `dead_end_pockets[]`, `predicates.dead_end`, `DEAD_END_OVER_LIMIT` in `strata.diff/1`), plus `certified_continuous_travel_m` on `ibc/1` storeys when `"certificates": true`.
- **Growable WASM ABI & Studio L0.8 (`src/lib.rs`, `studio/`).** Added `input_buf(len)`, `alloc(len)`, and `dealloc(ptr, len)` alongside legacy `input()` so >1 MiB custom JSONs work in Node & browser; upgraded Studio JS verifier for both `0`/`305 mm` `F_c` covers and added a live **Run Tamper Self-Test** (`6/6 REJECTED ✓`).

## L0.7: what changed

- **Whole-room certified continuous travel (`continuous_claims[]`, `clearance_mm == 0`).** Exact dyadic longest-edge branch-and-bound over each reachable room's CW triangulation (`S <= 16384`), evaluating exact scaled `i128` visibility to room graph nodes and proving `lo_cont <= max_{p in R} d(p) <= hi_cont` via exact canonical-line 1-chain boundary equality (`∂(Σ T_i) == ∂R`, proving zero overlap, zero gaps, and exact area conservation even across bisection T-junctions). `c > 0` honestly records `"continuous_scope": "clearance_0_only"`. Upgraded [`verify/check_certificate.py`](verify/check_certificate.py), in-browser JS verifier, and `verify/oracle.py` (+4 continuous-cover tamper rejections including equal-area overlap forgery).
- **Exact fire-separation & compartment matrix (`src/separation.rs`, opt-in).** Evaluates `fire_rating_hr` (exact decimal rational) and `stc` across BOTH horizontal shared walls (`wall_ratings`) and vertical `slabs_2lsb` interfaces (`slab_rating_hr` / `slab_stc`) against `code.separations`, partitioning rooms into fire compartments via union-find and hooking `SEPARATION_VIOLATION` into `strata.diff/1`.
- **IFC5 / IFCX component-layer export (`src/ifcx.rs`).** Deterministic canonical `ifcx/1` ECS component graph (`bsi::ifc::class`, `bsi::ifc::prop::*`, `bsi::ifc::usd::mesh`, `strata::*`) via `"ifcx": true` or `--ifcx <in.json>`.
- **Practitioner Studio upgrade (`studio/Strata-Studio.html`).** Added `fixtures/brooklyn_walkup.json` (6th preset), **IBC Code & Certificates** view mode (`6`), in-browser JS independent certificate verifier (`CERTIFIED ✓`), **Load JSON…** file picker, and **Export IFCX** download.

## L0.6: what changed

- **Exact `i128` visibility & sparse thermal (18.8×–316× speedup, byte-identical outputs).** Replaced per-midpoint `BigRat` allocations in the hottest visibility loop with exact `i128` doubled-lattice sector tests (differentially fuzzed against the `BigRat` reference across 24,000+ random segments), replaced dense `O(N³)` Gauss–Jordan with sparse elimination, and replaced `O(N)` id scans with `HashMap` lookups.
- **IBC 2021 Chapter 10 exit semantics (`src/ibc.rs`, opt-in via `code` or tags).** Distinguishes exit-enclosure stacks discharging to a public way from `court`/`yard`/`roof` doors, computes exit-access travel (stopping at the enclosure door, excluding through-tenancy routes), room-level common path via iterative Hopcroft–Tarjan biconnected blocks, exact integer remoteness (`k² · sep² >= diag²`), exact decimal-rational occupant loads (`ceil(area / factor)`), and IBC 1005.3/1005.5 exit capacity + loss-of-one-exit checks.
- **Exit-aware issue gate (`src/lineage.rs`).** Demotes non-enclosure `HOST_CHANGED` to `advisory_codes` while keeping `HOST_CHANGED` blocking on `exit_enclosure` walls, and blocks on any IBC predicate flipping `pass -> fail/undecided` (`LOST_EXIT`, `TRAVEL_OVER_LIMIT`, `COMMON_PATH_OVER_LIMIT`, `REMOTENESS`, `CAPACITY`, `THROUGH_TENANCY`). Pre-existing failures present in both revisions are reported as `IBC_PREEXISTING_FAILURE` (advisory) rather than blocking unrelated edits.
- **Proof-carrying travel certificates (`"certificates": true`).** Emits `strata.travel_certificate/1` (for `building_egress` and per-storey `ibc_exit_access`) with exact integer edge brackets at scale `K = 2_000_000`, feasible dual potentials, and primal witness paths. Verified independently by [`verify/check_certificate.py`](verify/check_certificate.py) (zero third-party dependencies).
- **Schema reference.** Documented in [`docs/SCHEMA.md`](docs/SCHEMA.md); architecture and bit budgets in [`docs/ARCHITECTURE.md`](docs/ARCHITECTURE.md).

## Quickstart

```powershell
. .\env.ps1                                   # only if using the sibling local toolchain
cargo test --locked --release                 # 75 tests
cargo build --locked --release
.\target\release\strata-l0.exe fixtures\three_storey_ring.json
.\target\release\strata-l0.exe --ifcx fixtures\brooklyn_walkup.json
.\target\release\strata-l0.exe --diff rev_a_out.json rev_b_out.json

..\bimkernel\.venv\Scripts\python.exe verify\oracle.py        # 13/13 independent oracle checks
python verify\check_certificate.py compiled_with_certs.json --input model.json   # standalone or full zero-trust check

python studio\build_studio.py                 # cargo wasm32 build + embed -> studio\Strata-Studio.html
..\bimkernel\.venv\Scripts\python.exe studio\verify_studio.py # staleness, Node WASM, headless Edge self-test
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
