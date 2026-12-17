# Strata architecture (L0.8)

Strata compiles a building description into parallel exact geometric structures (storey cell complexes, pairwise 2LSB slab partitions, level overlays, clearance visibility graphs, and canonical-line wall maps) and cross-checks them against one glued integer/rational cell complex `(B1, B2, B3)` by exact equalities (`d² = 0`, overlay area == 2LSB area == room area as `BigRat` equalities). Topology never touches floating point. Floats appear only in physical measurements, and egress distances can emit integer dual/primal certificates verified independently without trusting the kernel.

## 1. Compilation pipeline

```
 building/1 JSON ──► parse + range gates (|x| <= 1e6 mm, ids, typed holes, code/tags)
        │
        ▼
 per storey ─────────────────────────────────────────────────────────────────────────┐
   validate_room_region   strict simple rings, holes strictly inside, no hole contact │
   ROOM_OVERLAP gate      exact pairwise polygon-with-holes overlap (BigRat)          │
   T-junction noding      every vertex on an edge splits it (outer AND hole rings)    │
   DOUBLE_USE gate        each directed wall piece claimed by exactly one room side   │
   CW cells               simple room -> 1 prism; room with holes -> keyhole bridges  │
                          + exact ear-clipping -> triangular prisms (3-balls)         │
   (B1,B2,B3) per storey  verify_complex: Z d²=0, unit ±1, rank F2 == rank Fp         │
   doors                  traced along wall fragments (exit tags, clear widths)       │
   open-plan portals      maximal collinear runs of `virtual` shared wall             │
 ────────────────────────────────────────────────────────────────────────────────────┘
        │
        ▼
 between storeys k, k+1
   compute_2lsb           exact BigRat Sutherland-Hodgman on convex pieces, conservation
   LevelOverlay           noded arrangement of BOTH plans + trapezoidal decomposition
                          each face tagged (cell below, cell above)
        │
        ▼
 global_complex           one (B1,B2,B3) for the whole building, glued along overlay faces
                          checked: d²=0, unit ±1, F2==Fp, overlay areas == room areas
                          == 2LSB interface areas (BigRat equality, not tolerance)
        │
        ├──► thermal      sparse conductance Laplacian (walls, doors, virtual, 2LSB, ground, roof)
        ├──► egress       per-room exact i128 clearance visibility graphs stitched via portals + stairs
        ├──► ibc/1        (opt-in) exit-enclosure stacks, exit-access travel, block-cut common path,
        │                 dead-end corridors, exact integer remoteness, exact rational load & capacity
        ├──► separations  (opt-in) exact BigRat fire-compartment union-find & occupancy-separation
        │                 matrix over horizontal walls and vertical 2LSB slab interfaces
        ├──► certificates (opt-in) strata.travel_certificate/1 dual potentials + primal witnesses
        │                 + whole-room exact F_c = R ⊖ K continuous cover (all c >= 0)
        ├──► ifcx/1       (opt-in) canonical IFC5/IFCX ECS component graph (--ifcx or "ifcx": true)
        ├──► scene        (opt-in) strata.scene/1 renderable buffers from the same exact structures
        └──► diff         strata.diff/1 on canonical integer lines + exit-aware / IBC / separation gate
```

## 2. Exact arithmetic and bit budgets

| Quantity | Bound | Representation |
|---|---|---|
| input coordinate | `|x| <= 10^6 mm < 2^20` | `i64` |
| orientation `cross128(a,b,c)` on input points | `< 2^43` | `i128` |
| egress coordinates (doubled so portal midpoints are lattice points) | `< 2^22` | `i64` |
| L0.6 `i128` visibility (`segment_visible`, doubled midpoints `2M = A+B`, pinch bisectors) | crosses `< 2^72` | `i128` |
| clearance obstacle tests `seg_hits_open_convex` | crosses `< 2^47`, fraction comparisons `< 2^95` | `i128` |
| `offset_edge_samples` (exact offset point over `m·|n|²`, `m < 2^24`) | numerators `< 2^95` | `i128` |
| `portal_anchors` (lattice index arithmetic, squared step lengths) | `< 2^48` | `i128` |
| L0.6 travel certificate brackets (`scale = 2_000_000`, `d² · 10^6`) | `<= 3.2 × 10^19 < 2^65` | `u128` / JSON `u64` |
| L0.7/L0.8 continuous cover (`sub_scale` or `pt_rat` `BigRat` fallback on general angled `F_c`) | `i128` / `u128` or exact `BigInt` / `BigRat` |
| L0.6/L0.7 IBC remoteness, fire-separation areas, load factors | exact integer/rational | `i128` / `BigRat` |
| 2LSB clipped areas, overlay vertices (rational crossings), area sums | unbounded | `BigInt` / `BigRat` (`src/num.rs`) |
| path lengths (`travel_m`) | sum of correctly rounded `sqrt` of exact integer squares | `f64` + `eps_bound_m` |

## 3. Performance (L0.5 → L0.6, answers byte-identical)

Three hotspots identified by profiling and the research audit were eliminated in L0.6 without changing a single output bit on untagged documents:

1. **Exact `i128` visibility (`src/egress.rs`):** Every midpoint in regularized visibility is a half-lattice point (`2M = A + B` integral), and pinch-vertex sector checks reduce to exact integer ray orientation instead of `1e-9` `BigRat` nudges. Differentially fuzzed against the preserved L0.5 `bigrat_reference::segment_visible` across 24,000+ random segments.
2. **Sparse thermal solver (`src/thermal.rs`):** Replaced dense `O(N³)` Gauss–Jordan with sparse elimination, eliminating the quadratic/cubic tall-building cliff.
3. **Indexed id maps (`src/building.rs`):** Replaced `O(N)` string scans in room/door assembly with hash lookups.

| Benchmark | L0.5 | L0.6 | Speedup |
|---|---:|---:|---:|
| `corr_48` (48-room corridor) | 53.98 s | 0.171 s | **316.4×** |
| `rect_r64_s1` (64 rooms, 1 storey) | 21.45 s | 0.091 s | **235.4×** |
| `rect_r64_s8` (512 rooms, 8 storeys) | 164.96 s | 0.739 s | **223.2×** |
| `tall_r16_s256` (4,096 rooms, 256 storeys) | 76.77 s | 4.078 s | **18.8×** |
| `bk_base` (5-storey Brooklyn walk-up, 75 rooms) | 0.130 s | 0.067 s | **1.9×** |

## 4. Three homology spaces

Strata reports three distinct topological objects with separate names:

- **`closed_complex`:** the glued CW complex of closed room prisms (`betti [b0, b1, b2, b3]`, where `b1` = through-loops and `b2` = enclosed voids). Verified against an independent voxel cubical complex: `courtyard_tower.json` `[1,0,0,0]`, `atrium_ring.json` `[1,0,1,0]`, `three_storey_ring.json` `[1,1,0,0]`.
- **`interior_solid_components`:** rooms joined when they share a positive-area wall or slab 2-cell (corner-only contact does not join).
- **`circulation_graph`:** rooms (+ `OUT`) joined by doors, open-plan portals, and stairs (`beta0`, `beta1`, with and without `OUT`).

## 5. Global gluing across slabs

Between storeys `k` and `k+1`, `LevelOverlay` nodes all segments of both floor plans and decomposes the plane into convex trapezoids tagged `(cell below, cell above)`. Shared faces become a single 2-cell glued between ceiling `k` and floor `k+1`; single-sided faces become exposed roofs or overhangs. `scene.slabs[].pieces` extracts exact boundary loops and `BigRat` areas that are asserted bit-for-bit equal to the independent Sutherland–Hodgman `compute_2lsb`.

## 6. Egress, IBC Chapter 10 (`ibc/1`), and Travel Certificates

- **Free space:** `F_c = R ⊖ K` where `K` is the integer 16-gon circumscribing the clearance disk of radius `c` (exact `i128` predicates, pinch-vertex sector guard, midpoint-centred open-plan anchor lattice ensuring `d(305) >= d(0)` for every fixed point).
- **IBC 2021 Chapter 10 (`src/ibc.rs`):**
  - *Exit-enclosure stacks:* union-find over rooms tagged `exit_enclosure: true` joined by stairs or enclosure doors. A door from a storey's exit-access area into a stack counts as an exit iff the stack reaches a public way without re-entering that storey's exit-access area. Each stack is **one** exit regardless of door count.
  - *Exit-access travel (1017.3) & tenancy isolation (1016.2):* per-storey visibility run stopping at exit door throats, routed only through the room's own tenancy and untagged rooms.
  - *Common path (202 / 1006.2.1):* iterative Hopcroft–Tarjan biconnected components on the room-and-distinct-exit graph joined to a super-sink `S`. Rooms in `S`'s 2-connected block have two vertex-disjoint routes to two distinct exits (`common_path_m = 0`); other rooms measure travel to the nearest throat into that block (or to an exit).
  - *Dead-end corridors (1020.5):* optional `"corridor": true` rooms outside the two-way biconnected block partitioned into connected dead-end pockets reporting `max_dead_end_m`, `dead_end_pockets[]`, `predicates.dead_end`, and blocking `DEAD_END_OVER_LIMIT` in `strata.diff/1`.
  - *Remoteness (1007.1.1):* exact `i128` comparison `k² · sep² >= diag²` (`k = 2` unsprinklered, `k = 3` sprinklered) pairing only points from **different** exits.
  - *Occupant load & capacity (1004.5, 1005.3, 1005.5):* exact rational `ceil(area / load_factor)` from shortest-decimal parsing, stairway factor `7.62 mm/occ` (`0.3 in`), level door factor `5.08 mm/occ` (`0.2 in`), plus loss-of-largest-exit >= 50% check.
- **Proof-carrying travel certificates (`strata.travel_certificate/1`):**
  - Opt-in via `"certificates": true`. Uses exact integer scale `K = 2_000_000` (`0.5 µm`).
  - Every visibility, throat, exit, and stair edge receives an exact bracket `[wl, wh]` via `isqrt_u128` (or exact IEEE-754 mantissa bit-shift for stair `length_m`) so `wl / K <= true_len <= wh / K`.
  - Exact `u128` Dijkstra over `wl` produces feasible dual potentials `p[v]` (`p[exit] = 0`, `|p[u] - p[v]| <= wl` on every edge), proving `p[v] / K <= d*(v)`.
  - Each room's worst-point witness path sums `wh` along its edges (and `node_hi`/`node_next` records certified upper bounds for every reachable graph node) to prove `d*(v) <= hi / K`.
  - **L0.8 whole-room continuous travel over `F_c = R ⊖ K` (all `clearance_mm >= 0`, `"continuous_scope": "whole_room_exact_fc"`):** materializes each reachable room's exact free space `F_c = cl(int(R ⊖ K))` via `LevelOverlay` over `∂R` and wall-edge obstacles `e ⊕ K`, extracts exact oriented boundary loops (`fc_boundary_loops`, `fc_area2_2x_rat`), and triangulates each reachable component (honestly recording pinched-off components in `pinched_unreachable_components` and cleared-empty rooms in `empty_fc_rooms`). Refines via branch-and-bound longest-edge bisection until `hi - lo <= 1.0 mm` (or `2,048` leaves/room) using exact `i128` `sub_scale` or `BigRat` `"rational"` fallback for arbitrary angled intersections.
  - Verified independently with zero trust by [`verify/check_certificate.py`](../verify/check_certificate.py) (standalone mode AND `--input model.json` end-to-end check verifying `vis` edges against `F_c`, leaf obstacle disjointness, canonical 1-chain equality `∂(Σ T_i) == ∂F_c`, input room polygons, portal widths `>= 2c`, and raw IBC predicates) plus live JS verification and tamper self-testing in `Strata-Studio.html`.

## 7. Fire Separations (`strata.separations/1`), IFCX Export (`ifcx/1`), and `strata.diff/1`

- **Exact fire-separation & compartment matrix (`src/separation.rs`):** checks both horizontal shared walls and vertical `slabs_2lsb` interfaces using exact `BigRat` areas (`area_mm2_rat`), optional `fire_rating_hr` (exact decimal rational) and `stc` on `storeys[].slab_rating_hr`, `storeys[].wall_ratings[]`, and `code.separations[]`. Partitions rooms into fire compartments via union-find across unrated or sub-threshold interfaces.
- **IFC5 / IFCX export (`src/ifcx.rs`):** deterministic `ifcx/1` ECS component graph (`bsi::ifc::class`, `bsi::ifc::prop::*`, `bsi::ifc::usd::mesh`, `strata::cell::*`, `strata::ibc::*`, `strata::separation::*`, `strata::cert::*`) via `"ifcx": true` or CLI `--ifcx <in.json>`.
- **`strata.diff/1` issue gate (`src/lineage.rs`):** walls are projected per storey onto canonical primitive integer lines `(nx, ny, offset)` and coalesced over equal-host intervals so T-junction wall splits vanish (`empty_wall_diff: true`).
  - **Blocks (`issue_gate_blocked = true`):** `LOST_EXTERIOR`, `HOST_CHANGED` on `exit_enclosure` walls, `SEPARATION_VIOLATION` (`pass` -> `fail`), any IBC predicate flipping `pass -> fail/undecided`, or a room dropping below its storey's required accessible exit count (`LOST_EXIT`, `TRAVEL_OVER_LIMIT`, `COMMON_PATH_OVER_LIMIT`, `REMOTENESS`, `CAPACITY`, `THROUGH_TENANCY`).
  - **Advisory (`issue_gate_blocked = false`):** non-enclosure `HOST_CHANGED` (interior partition moves, room splits/merges/renames), `HOP_INCREASE`, `IBC_PREEXISTING_FAILURE`, and `SEPARATION_PREEXISTING_FAILURE`.

## 8. Scene buffer (`strata.scene/1`) and WASM ABI

`"scene": true` adds renderable floor/ceiling triangles, wall quads, 2LSB slab loops with exact `BigRat` areas, stairs, and 0/305 mm egress polylines while leaving all other keys byte-identical.

WASM exports (`src/lib.rs`, 0 imports): `input() -> *mut u8` (1 MiB default buffer), `input_buf(len) -> *mut u8` (growable input buffer for >1 MiB JSON), `alloc(len) -> *mut u8`, `dealloc(ptr, len)`, `evaluate(len, full) -> usize`, `output() -> *const u8`.

## 9. Agent editing evidence (`bimkernel/strata/exp1`, not re-measured in L0.6)

From `bimkernel/strata/exp1/results/results.csv` (15 synthetic duplex tasks):
- Matched 9-task subset (`strict_core`, Strata IR Arm A vs raw IFC via IfcOpenShell Arm B): **Haiku 9/9 vs 4/9** (Fisher two-sided `p ≈ 0.03`); **Opus 9/9 vs 9/9**.
- Full 15-task diagnostics ablation (Arm A with diagnostics vs Arm C ok/fail only): **Haiku C 14/15 vs A 13/16**; **Sonnet C 14/15 vs A 10/12**.

The compact IR shows a modest advantage for small models on tiny `n`, while rich error diagnostics did not outperform bare ok/fail feedback in `exp1`.

## 10. Verification matrix

| Layer | What | Where |
|---|---|---|
| Rust | 82 tests: kernel, L0.3, L0.4, L0.5, prism, L0.6 (`i128` fuzz vs `BigRat`, IBC, exit-aware gate, certificates), L0.7 (continuous cover, fire separations, IFCX), L0.8 (`F_c` `305 mm` covers, pinched components, angled walls, dead-end corridors, >1 MiB ABI), audit CE & S3–S5 suites | `tests/*.rs` |
| Independent oracle | 15 checks: Shapely 2LSB, voxel Betti, clearance paths, monotonicity, multi-portal, dense worst case, scene vs Shapely, exit-aware gate, airtight certificates (`0` & `305 mm` + `--input` + 16/16 tamper rejections), sound lower bound (5/5 tamper rejections), IFCX, separations, IFC4 → BCF round trip | `verify/oracle.py` |
| Standalone proof checker | Zero-dep zero-trust verifier (`compiled.json` standalone + `--input model.json`) of edge validity inside `F_c`, geometric brackets, dual potentials, primal witnesses, continuous `F_c` covers, portals `>= 2c`, and IBC verdicts | `verify/check_certificate.py` |
| Internal acceptance suite | 16 authored revisions on a 6-storey, 74-room Brooklyn walk-up (7 regressions blocked, 9 non-blocking passed) | `fixtures/brooklyn_walkup.json` |
| Embedded kernel & UI | Staleness check, Node zero-import WASM harness (6 fixtures + scene/certs/IFCX + >1 MiB `input_buf`), headless Edge self-test (6 presets, 6 modes, in-browser `0`/`305 mm` JS cert verifier + 6-case browser tamper subset) | `studio/verify_studio.py` |
