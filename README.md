# Strata

**A zero-dependency Rust/WASM exact cellular building kernel and deterministic verification engine for agent-native BIM.**

Strata treats a building not as a soup of floating-point B-reps or deeply nested IFC entities, but as an exact integer/rational cellular complex (`B1`, `B2`, `B3`) with first-class topological verification, exact multi-storey second-level space boundaries (2LSB), steady-state thermal balance, regularized visibility-graph egress, and re-fragmentation-invariant semantic diffing.

## Why Strata exists

1. **Agent reliability scales with IR compression and exact diagnostics.** In controlled editing benchmarks against IFC (`IfcOpenShell`), replacing raw IFC with Strata's compact self-diagnosing cellular IR doubled small-model strict solve rates (Haiku: 81% vs 44% `strict_core`, 75% vs 22% `strict_full`; Opus: 9/9 `strict_full`).
2. **Real BIM failures are consistency & omission failures on the issued surface.** Exact canonical-line interval diffing (`strata-l0 --diff`) makes semantic addenda and host-change issue gates computable rather than hand-written, and invariant to T-junction re-fragmentation.
3. **Zero floating-point topology.** All geometric predicates run in exact `i128` (43–87 bit budgets) and arbitrary-precision `BigInt`/`BigRat` (`src/num.rs`) with zero external crate dependencies beyond `serde_json`, compiling cleanly offline to native binaries and `wasm32-unknown-unknown`.

## Architecture (`src/`)

| Module | Role & Mathematical Guarantees |
|---|---|
| `num.rs` | Exact `i128` 2D predicates (`cross128`, `on_seg128`, `proper_cross128`) + zero-dependency arbitrary-precision `BigInt` / `BigRat` (eliminates >128-bit overflow in rational 2LSB intersection sums). |
| `homology.rs` | Unit-coefficient (`±1`) gate, exact `Z` chain checks (`B1·B2 = 0`, `B2·B3 = 0`), dual-field sparse rank over **both `F_2` and `F_p`** (`F_2 == F_p` torsion/embedding detector via Alexander duality), explicitly separating `closed_complex`, `interior_solid_components`, and `circulation_graph` homology. |
| `slab.rs` | Strict simple-ring validation (rejects zero-width spikes and bowties), exact integer ear-clipping with area conservation check, exact `BigRat` Sutherland-Hodgman convex clipping, and multi-storey 2LSB slab partitioning with exact rational conservation & sliver diagnostics (`< 1e-4 m²`). |
| `egress.rs` | Regularized `cl(int(F))` exact-predicate 2D visibility graph with combinatorial angular-sector pinch-vertex guard (blocks edge-sharing hole seams, dangling 1-D exterior runs, and corner pinches), plus multi-source Dijkstra with explicit `f64` sum-of-roots error bound (`eps_bound_m`). **L0.4:** polygonal clearance (`clearance_mm`, e.g. 305) as the configuration space `R ⊖ K`, `K` = integer octagon circumscribing the clearance disk (exact `i128` segment-vs-open-convex test); `building_egress` stitches per-room graphs through door / open-plan portal throats and stairs. |
| `arrangement.rs` | **L0.4:** exact segment noding (rational crossings, T-junctions, collinear overlaps) and a trapezoidal overlay of the two plans meeting at each slab plane; every overlay face is a convex disk, so gluing stays CW-valid. |
| `lineage.rs` | Canonical primitive-normal integer line keying + coalesced 1-D interval-map overlay diff (`strata.diff/1`) invariant to T-junction re-fragmentation, exact per-line length conservation, parallel `moved_walls` offset detection, and deterministic `issue_gate_blocked`. |
| `thermal.rs` | Shared partial-pivoting steady-state linear conductance Laplacian solver unifying box, `prism/1`, and `building/1` backends (verified cross-backend equality `<= 1e-12`). |
| `building.rs` | Multi-storey `building/1` schema: contiguous stacking + top-only slope gate, typed holes (`courtyard \| shaft \| atrium`), CW-valid keyhole triangulation into regular 3-balls (courtyard donut yields exact solid-torus `β = [1, 1, 0, 0]`, `χ = 0`), exact 2LSB slabs, building-wide thermal & circulation. **L0.4:** `global_homology`, one glued `(B1, B2, B3)` complex for the whole building (see below), plus `building_egress`. |
| `prism.rs` & `lib.rs` | Orthogonal box backend, `prism/1` arbitrary polygon + sloped-roof + bounded `imprint_um` junction repair backend, and `wasm32` C-ABI exports. |

## L0.4: what changed

**Global glued complex (`global_homology` on `building/1`).** Storeys `k` and `k+1` are glued across their shared slab plane: both plans are overlaid exactly, so lower ceilings and upper floors are subdivided along the 2LSB overlay, and each shared slab piece becomes one 2-cell with a 3-cell on either side. Walls are re-chained through the overlay vertices on both levels. The complex is checked three ways. It must satisfy exact `Z` `d² = 0` with unit `±1` coefficients and `F_2 == F_p` ranks. Overlay face areas must reproduce every room area and every 2LSB interface area exactly (`BigRat`, `overlay_matches_2lsb_exact`). An independent voxel cubical oracle in `verify/oracle.py` must agree on the Betti numbers. On `courtyard_tower.json`, L1 is a solid torus per storey but the L2 slab caps the courtyard, so globally `β = [1,0,0,0]`. On the new `atrium_ring.json`, L2 is a ring under a full L3 roof, so the enclosed atrium shows up as `β = [1,0,1,0]`. A 3-storey ring stays `[1,1,0,0]`.

**Building egress (`building_egress`).** This returns per-room `travel_m`, the worst source and its `path` as `[storey_id, x_mm, y_mm]` waypoints (door midpoints and stair transitions included), `eps_bound_m`, `max_building_travel_m`, `unreachable_rooms`, `pinched_portals` and `blocked_portal_sides`. Set clearance with `"egress": {"clearance_mm": 305}` (default 0). Stairs need `"entries": [[x,y],[x,y]]`. `nosing_length_m` is used if given; otherwise the default is a straight 178 mm-riser / 279 mm-tread flight with no landings, labeled `nosing_source: default_…`. That default is a lower bound and is never the 3-D chord. Stairs without entries are listed in `stairs_without_entries` rather than routed.

**Clearance model, stated precisely.** The free space is `R ⊖ K`, so outer rings erode inward and holes expand outward implicitly. Convex room corners come out mitered, which is exact for a disk too. Hole corners and reflex room corners get the octagon's 3-facet bevel instead of a circular arc. Each wall is offset by between `c` and `1.0824 c`: exactly `c` for axis-aligned and 45° walls. So clearance is never under-estimated. Corridors narrower than `2c` are always unreachable, and off-axis corridors of width `[2c, 2.165c]` may be pinched conservatively. For explicit sources, `d(305) ≥ d(0)` is tested in both Rust and the oracle.

**L0.3 bugs fixed in this sprint.**
- `BigRat::to_f64` returned NaN once the numerator and denominator both passed 2^1024.
- `validate_room_region` tested only whole-edge midpoints. A hole could leave the outer ring through two outer vertices, overlap an outer edge past a reflex corner, or interpenetrate another hole through its vertices. L0.3 `shortest_egress` returned distances for such regions.
- A room nested inside another room compiled silently. There is now an exact pairwise `ROOM_OVERLAP` gate.
- Hole rings were not T-junction noded, and an already-claimed hole-edge side was skipped silently.
- Door exit anchors used integer `(p+q)/2`, which can fall off a diagonal door segment.

## Quickstart

On Windows PowerShell (dot-source `env.ps1` if using the sibling local Rust toolchain; skip if `cargo` is on `PATH`):

```powershell
. .\env.ps1
cargo test --locked --release
cargo build --locked --release
cargo build --locked --release --lib --target wasm32-unknown-unknown

# Run on flagship fixtures
.\target\release\strata-l0.exe fixtures\courtyard_tower.json
.\target\release\strata-l0.exe fixtures\atrium_ring.json
.\target\release\strata-l0.exe fixtures\duplex.json
.\target\release\strata-l0.exe --diff rev_a.json rev_b.json

# Independent Python/Shapely verification oracle
..\bimkernel\.venv\Scripts\python.exe verify\oracle.py
```

## Agentic Development Loop (`tools/nanbeige_swarm.py`)

This repository includes a reusable CLI harness (used in L0.4 to draft the clearance predicate, octagon obstacle and segment noding; the noding draft failed 2/15 hidden tests and hid a third untested bug, so every swarm output is re-derived and audited before porting) for delegating well-defined, test-verified algorithmic kernels to a local **Nanbeige4.3-3B B=4 DFlash 2 Stigmergic Blackboard Swarm** (~100–145 tok/s/slot × 4 slots on a 12 GB RTX 4080, up to 5.5k tokens/slot, strict `try/finally` teardown to `0 MiB` VRAM), followed by frontier-model adversarial audit and Rust integration:

```powershell
python tools\nanbeige_swarm.py --tasks tasks.json --out results.json --max-waves 3 --think-budget 2200 --max-tokens 5400
```

## Honest Limits (Current)

- Slabs have zero thickness, and storeys must stack contiguously. The global complex is the union of room prisms. It does not model wall or slab solids, so a slab-thickness void cannot appear.
- The overlay is a trapezoidal decomposition. It is correct but not minimal: cell counts grow roughly with (plan vertices)² per level. Overlay and visibility graphs are `O(n²)` with `BigRat` predicates, which is fine for building-scale fixtures but not tuned for campus scale.
- Egress portals are crossed through their midpoint. For open-plan (`virtual`) boundaries this is a conservative upper bound, not the true shortest path through the full opening. With clearance, the boundary is also treated as a wall with a door-width throat.
- The default occupant sources are the room's corners at `c = 0` and the mitered free-space corners at `c > 0`. For rooms with holes, the farthest geodesic point can lie off a vertex, so the default `travel_m` there is a lower bound. Pass `egress_sources` for audited points.
- Default stair travel assumes a single straight 7/11 flight and ignores landings and winders. Treat it as a lower bound unless `nosing_length_m` is given.
- The steady-state thermal solver is a diagonal conductance network (no thermal mass, solar gain, airflow, or EnergyPlus calibration); `virtual` U-values are explicit air-exchange assumptions.
