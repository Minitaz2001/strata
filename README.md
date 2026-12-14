# Strata

**An exact cellular building kernel in zero-dependency Rust that compiles to WASM, for agent-native BIM.**

Strata compiles a building into one exact integer/rational cell complex `(B1, B2, B3)` and answers everything from that single object: topology, inter-storey slab interfaces (2LSB), thermal balance, clearance-aware egress, and a re-fragmentation-invariant semantic diff with an issue gate. No floating point decides topology, visibility or a gate.

**Open [`studio/Strata-Studio.html`](studio/Strata-Studio.html) in any modern browser.** It is one offline file: the release WASM kernel and five fixtures are embedded, with no server, CDN or `node_modules`. Every number on screen comes from the kernel running in your tab.

## Why

1. **Agents edit better against a compact, self-diagnosing IR.** In the `bimkernel/strata/exp1` editing benchmark, Haiku solved 81% of tasks strict-core on Strata's IR against 44% on raw IFC via IfcOpenShell (75% vs 22% strict-full), and Opus went 9/9 strict-full. These numbers are from that study and were not re-measured in L0.5.
2. **Real BIM failures are consistency and omission failures.** Exact canonical-line interval diffing turns "did this addendum lose an exit or rehost a wall?" into a computed gate, and splitting a wall at a T-junction is never a change.
3. **Exactness is cheap at building scale.** `i128` predicates (43–95-bit budgets) plus an in-tree `BigInt`/`BigRat`, `serde_json` as the only dependency, and the same code native and in `wasm32-unknown-unknown`.

## Measured (L0.5, this commit)

| | |
|---|---|
| Rust tests | **57 / 57**, zero warnings (`cargo test --locked --release`) |
| Independent oracle | **11 / 11** checks (Shapely, voxel cubical Betti, brute-force geodesics) |
| Global homology | tower `[1,0,0,0]`, atrium `[1,0,1,0]`, 3-storey ring `[1,1,0,0]`, all equal to the voxel oracle |
| Dense worst-case egress | wide-hole room **13.3137 m** = analytic, where L0.4 corners reported 11.7396 m |
| Multi-portal open plan | never longer than midpoint-only on 38 room/clearance pairs, up to 0.564 m shorter |
| WASM kernel | 1,223,279 B stripped, 0 imports; full compile with scene 6–114 ms per fixture in Node (duplex box grid ~520 ms) |
| Studio | 1.70 MB single HTML, rebuilt byte-identically, self-test PASS in headless Edge |

## Invariants the kernel enforces or verifies

- `B1·B2 = 0` and `B2·B3 = 0` exactly over Z, with unit ±1 coefficients, and rank over F2 equal to rank over Fp (no torsion).
- Every room is a union of 3-balls. Rooms with holes are keyhole-triangulated with an exact area check.
- Overlay face areas equal room areas, which equal the 2LSB interface areas, compared as BigRat equalities, not tolerances.
- Egress legs are exact-visible in the regularized free space `R ⊖ K` (K is an octagon containing the clearance disk), and every path length equals `travel_m` within `eps_bound_m`.
- For a fixed point, `d(305 mm) >= d(0)`. Open-plan crossings with multiple anchors are never longer than the L0.4 midpoint-only crossing.
- `strata.diff/1` is invariant to wall re-fragmentation. `issue_gate_blocked` is true iff some room lost its exterior route (`LOST_EXTERIOR`) or some wall changed host (`HOST_CHANGED`).

## L0.5: what changed

- **Multi-portal open plan.** `virtual` boundaries are crossed at every exact lattice anchor on a midpoint-centred grid (`egress.portal_spacing_mm`, default 500; `0` restores L0.4).
- **Dense worst-case sources.** In rooms with holes the farthest point can sit off a vertex, so default sources become clear corners, free bend vertices, clearance-offset edge samples and an interior lattice (`egress.sampler`: `holes` by default, or `all` / `corners`; `egress.sample_mm`, default 500). Each room reports `listed_travel_m`, the L0.4-style corner value, next to the new `travel_m`.
- **Scene buffers.** `"scene": true` on `building/1`, `prism/1` or box documents adds `strata.scene/1`. It carries exact floor triangles (courtyards open), wall quads, sloped roofs, doors, stairs, 2LSB slab pieces with loops and exact BigRat area, and 3-D egress polylines at both 0 and 305 mm. Every other output key is unchanged.
- **Building-aware diff.** `diff` on two compiled `building/1` outputs works per storey with building-wide hops, and reports `blocked_codes`.
- **Bug fixed.** A door spanning a collinear wall vertex compiled fine but failed in egress with `PORTAL_NOT_ON_ROOM_BOUNDARY`, a bug since L0.4. The studio's own self-test found it.

The pipeline, bit budgets, homology spaces, gluing and ABI are in [`docs/ARCHITECTURE.md`](docs/ARCHITECTURE.md).

## Quickstart

```powershell
. .\env.ps1                                   # only if using the sibling local toolchain
cargo test --locked --release                 # 57 tests
cargo build --locked --release
.\target\release\strata-l0.exe fixtures\three_storey_ring.json
.\target\release\strata-l0.exe --diff rev_a_out.json rev_b_out.json
..\bimkernel\.venv\Scripts\python.exe verify\oracle.py    # independent oracle (Shapely, SciPy)

python studio\build_studio.py                 # cargo wasm32 build + embed -> studio\Strata-Studio.html
python studio\verify_studio.py                # staleness, Node WASM harness, headless Edge self-test
```

Studio views: **Topology & Homology** (the three homology spaces plus the circulation graph drawn in 3-D), **2LSB Slabs** (overlay pieces floating between exploded storeys), **Egress 0 vs 305 mm**, **Thermal**, and **Live Diff & Issue Gate** (close doors, re-fragment a wall, split a room or edit JSON, and watch `PASS` / `BLOCKED: LOST_EXTERIOR / HOST_CHANGED`). Keys `1`–`5` switch views and `c` toggles clearance.

## Module map (`src/`)

| Module | Role |
|---|---|
| `num.rs` | exact `i128` predicates, in-tree `BigInt` / `BigRat` |
| `homology.rs` | unit-coefficient gate, Z chain checks, dual-field sparse rank, graph homology |
| `slab.rs` | strict ring validation, exact ear-clipping, BigRat convex clipping, 2LSB partition |
| `arrangement.rs` | exact segment noding and trapezoidal level overlays for gluing |
| `building.rs` | `building/1`: storeys, typed holes, doors, global glued complex, thermal, scene |
| `egress.rs` | regularized visibility, octagon clearance space, portals, stairs, dense sampler |
| `scene.rs` | `strata.scene/1` buffers, boundary-loop extraction, prism/box scenes |
| `lineage.rs` | `strata.diff/1`: canonical lines, interval maps, moved walls, building-aware gate |
| `thermal.rs`, `prism.rs`, `lib.rs` | shared conductance solver, `prism/1`, box backend, WASM ABI |

## Local model loop (`tools/nanbeige_swarm.py`)

Well-specified algorithmic kernels are drafted by a local Nanbeige4.3-3B swarm: B=5 slots, DFlash 2 speculative decoding, 32k total context, strict `try/finally` teardown to 0 MiB VRAM. Every draft is then re-derived and audited before anything is ported. L0.5 sprint, peak 7.83 GiB on a 12 GB RTX 4080, about 80–109 tok/s per slot:

| Task | public | hidden | audit |
|---|---|---|---|
| portal anchor lattice | 8/8 | 12/12 | 0 mismatches in 20k-case differential fuzz; the spec itself was then revised for clearance monotonicity |
| clearance offset samples | 7/7 | 8/9 | dedup compared a tuple with a list, so it never fired; 5 fuzz mismatches |
| overlay boundary loops | 1/7 | 1/9 | every draft failed; re-derived by hand (local-sector rule, exact cross products) |

```powershell
python -u tools\nanbeige_swarm.py --slots 5 --tasks tasks.json --out results.json --max-waves 3 --think-budget 2200 --max-tokens 5400
```

## Honest limits

- Slabs have zero thickness and storeys stack contiguously. The global complex is the union of room prisms, so wall and slab solids are not modelled and a void inside a slab cannot appear.
- Overlays and visibility graphs are `O(n²)` with BigRat predicates: fine for buildings, not tuned for campuses. The overlay is trapezoidal, which is correct but not minimal.
- The dense sampler reports a **lower bound** on the worst-case travel, tight to the sample pitch (exact when the farthest point is a sample, as in the analytic test). It runs by default only in rooms with holes. Corners are exact for a single exit in a convex room but can miss interior farthest points when a room has several exits; use `sampler: "all"` or explicit `egress_sources` for audited figures.
- Open-plan crossings are exact lattice anchors, so travel converges to the true shortest crossing as the pitch shrinks but is an upper bound at any fixed pitch. At clearance c > 0 the open boundary is still crossed perpendicular to the edge at depth c on each side.
- Clearance uses an octagon, not a disk: wall offsets fall in `[c, 1.0824c]`, so clearance is never underestimated, but off-axis corridors of width `[2c, 2.165c]` may be pinched conservatively.
- Default stair travel is one straight 7/11 flight with no landings, a labeled lower bound unless `nosing_length_m` is given.
- Thermal is a steady-state diagonal conductance network with no thermal mass, solar gain or airflow, and no EnergyPlus calibration. `virtual` U-values are explicit air-exchange assumptions.
- The box backend has no plan walls, so `strata.diff/1` does not apply to it and the studio labels its gate N/A.
- The WASM input buffer is 1 MiB per call.
