# Strata architecture (L0.5)

Strata compiles a building description into an exact cell complex, then answers questions about that one object: topology, slab interfaces, thermal balance, egress, and what changed between two revisions. Topology never touches floating point. Floats appear only where the output is a physical measurement (lengths, areas in m², temperatures), and every such float is either a correctly rounded conversion of an exact value or carries an explicit error bound.

## 1. Compilation pipeline

```
 building/1 JSON ──► parse + range gates (|x| <= 1e6 mm, ids, typed holes)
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
   doors                  traced along wall fragments (HOST_CHANGED / DETACHED)       │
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
        ├──► thermal      one conductance Laplacian: walls, doors, virtual, 2LSB slabs, ground, roof
        ├──► egress       per-room clearance visibility graphs stitched through portals + stairs
        ├──► scene        (opt-in) renderable buffers from the same exact structures
        └──► diff         strata.diff/1 on canonical integer lines (per storey for buildings)
```

The box backend (`rooms[].boxes`) and the `prism/1` backend (one storey, affine roof) feed the same homology, thermal and diff code. `building/1` is the multi-storey path.

## 2. Exact arithmetic and bit budgets

| Quantity | Bound | Representation |
|---|---|---|
| input coordinate | \|x\| <= 10^6 mm < 2^20 | `i64` |
| orientation `cross128(a,b,c)` on input points | < 2^43 | `i128` |
| egress coordinates (doubled so portal midpoints are lattice points) | < 2^22 | `i64` |
| clearance obstacle tests `seg_hits_open_convex` | crosses < 2^47, fraction comparisons < 2^95 | `i128` |
| L0.5 `offset_edge_samples` (exact offset point over the common denominator m·\|n\|², m < 2^24) | numerators < 2^95 | `i128` |
| L0.5 `portal_anchors` (lattice index arithmetic, squared step lengths) | < 2^48 | `i128` |
| 2LSB clipped areas, overlay vertices (rational crossings), area sums | unbounded | `BigInt` / `BigRat` (`src/num.rs`, no crates) |
| path lengths | sum of correctly rounded `sqrt` of exact integer squares | `f64` + `eps_bound_m` |

`eps_bound_m = (n + 2) · ε · max(travel, 1)` with n graph nodes bounds the accumulated rounding of the Dijkstra sums. Every predicate that decides topology, visibility, containment or a gate is exact.

## 3. Three homology spaces

Strata reports three different objects. Mixing them up is the most common misreading of a BIM topology report, so they have separate names in the output.

```
 closed_complex            interior_solid_components        circulation_graph
 ──────────────            ─────────────────────────        ─────────────────
 the CW complex of the     rooms as nodes, joined when      rooms (+ OUT) as nodes, joined by
 glued union of CLOSED     they share a 2-cell (a wall      doors, open-plan boundaries and
 room prisms               or slab piece of positive area)  stairs
 betti [b0, b1, b2, b3]    a count                          beta0 / beta1, with and without OUT

 b1 = through-loops        corner-only contact does not     closing a door changes it;
 b2 = enclosed voids       join (b0 would)                  the solid does not change
```

Fixture values, each cross-checked against an independent voxel cubical complex in `verify/oracle.py`:

| Fixture | per storey | global `closed_complex` | why |
|---|---|---|---|
| `courtyard_tower.json` | L1 `[1,1,0,0]` | `[1,0,0,0]` | the L2 slab caps the L1 courtyard |
| `atrium_ring.json` | L2 `[1,1,0,0]` | `[1,0,1,0]` | the L3 roof closes the atrium into a void |
| `three_storey_ring.json` | every storey `[1,1,0,0]` | `[1,1,0,0]` | the courtyard pierces all three storeys |

A per-storey verifier cannot see either transition. That is why the glued complex exists.

## 4. Global gluing across slabs

```
  storey k+1 plan  ───┐
                      ├─► node_segments (exact crossings, T-junctions, collinear overlaps)
  storey k plan    ───┘            │
                                   ▼
                     trapezoidal decomposition at every vertex x
                     ┌────┬──────┬───┬─────┐
                     │ lo │ lo,up│ up│ up  │   every face is a convex disk,
                     │    │      │   │     │   tagged (cell below, cell above)
                     └────┴──────┴───┴─────┘
                                   │
              face with both tags ─┼─► ONE shared 2-cell: ceiling of k == floor of k+1
              face with one tag   ─┴─► exposed roof (lower → OUT) or overhang (OUT → upper)
```

Walls of both storeys are re-chained through the overlay vertices on their plane, so every 3-cell boundary closes exactly. The overlay is CW-valid by construction even where a lower ceiling minus the upper rooms would be an annulus, because each piece is a convex trapezoid.

L0.5 reuses these overlays for rendering. `scene.slabs[].pieces` groups faces by (lower room, upper room), extracts boundary loops (outer CCW, holes CW, pinched regions as one weakly simple loop), and reports the exact area as a BigRat string that the tests require to equal the independent `compute_2lsb` value bit for bit.

## 5. Egress (clearance configuration space)

```
 room region R (polygon with holes)            walker body K = integer octagon ⊇ disk(c)
            │                                              │
            └──────────────► free space F_c = R ⊖ K ◄──────┘
                               (implicit: each wall edge e becomes the open obstacle e ⊕ K)
                                         │
 nodes: free bend vertices + portal approach points + stair entries + sources
 edges: exact segment-in-F_c tests (regularized cl(int F), pinch-vertex sector guard)
                                         │
 portals:  door        midpoint throat, approach points at depth c on both sides
           virtual     L0.5: every anchor on a midpoint-centred exact lattice grid
           exterior    exit link to the virtual EXIT node
 stairs:   explicit nosing length, or the labeled straight-flight 7/11 lower bound
                                         │
                       multi-source Dijkstra from EXIT, pred → polyline
                                         │
 L0.5 dense sampler (rooms with holes): corners ∪ free bend vertices ∪ offset edge samples
 ∪ interior lattice, each evaluated as min over visible graph nodes v of dist[v] + |s − v|
```

Two guarantees hold by construction and are tested:

- **Multi-portal travel never exceeds midpoint-only travel.** The midpoint is always an anchor, so the L0.4 graph is a subgraph of the L0.5 graph.
- **For any fixed point, d(305 mm) >= d(0).** Anchor indices sit on a grid set by the segment and the pitch, never the clearance. The anchors at clearance c are therefore a subset of the anchors at 0, and every 305 mm path is a valid 0 mm path.

Default sources differ between clearances. At 305 mm the walker's centre cannot reach a wall corner, so corner sources move inward. A room's maximum travel at 305 mm can therefore be lower than at 0 mm, and the docs and the studio say so.

## 6. Scene buffer (`strata.scene/1`)

Opt-in: add `"scene": true` to any `building/1`, `prism/1` or box document. All other output keys stay byte-identical (tested).

```
scene
├─ kind: building | prism | boxes       units: mm       bbox: [x0,y0,z0,x1,y1,z1]
├─ storeys[]: id, z_mm, height_mm, slope
│   ├─ rooms[]: floor_tris (flat x,y), ceiling_tris (flat x,y,z on the roof plane),
│   │           outline {outer, holes}, area_m2
│   ├─ walls[]: a, b, z0, z1 [at a, at b], rooms, kind exterior | interior | virtual
│   └─ doors[]: id, a, b, z0, z1, rooms
├─ slabs[]: between, z_mm, pieces[]: lower, upper, area_mm2_rat, area_m2, loops, tris
├─ stairs[]: id, a [x,y,z], b [x,y,z], length_m, nosing_source
└─ egress { "0": {...}, "305": {...} }: max_building_travel_m, eps_bound_m,
           unreachable_rooms, pinched_portals, rooms[]: room, travel_m, polyline [[x,y,z]]
```

Floor triangles are the CW-valid cells themselves: exact integer triangulations whose areas sum to the room area. Courtyards stay open because rooms with holes use keyhole triangles.

## 7. strata.diff/1 and the issue gate

```
 rev A walls ─► canonical line key (primitive integer normal, offset) ─► interval map per line
 rev B walls ─►                                                       ─► interval map per line
                       coalesce equal-host neighbours (T-junction splits vanish)
                                         │
       unchanged │ host_changed │ removed │ added      + parallel-offset moved_walls
                                         │
   rooms: area deltas, LOST_EXTERIOR (hops → null), HOP_INCREASE (advisory)
   issue_gate_blocked = LOST_EXTERIOR or any HOST_CHANGED     blocked_codes = [...]
```

L0.5 makes the diff building-aware. When both revisions are compiled `building/1` outputs, each storey is diffed on its own lines, because walls on different storeys can share a plan line. Rooms carry the building-wide hop count with stairs included, and the gate blocks if any storey blocks. The same call works through `compile({"schema": "diff/1", ...})`, which is what the WASM studio uses.

## 8. WASM ABI

```
input()  -> *mut u8      1 MiB input buffer (first call allocates; memory may grow, so take the
                         pointer BEFORE reading memory.buffer)
evaluate(len, full) -> usize   runs compile() on the UTF-8 JSON in the buffer, returns output length
output() -> *const u8    UTF-8 JSON result (or {"error": CODE})
```

No imports and no host functions. The studio embeds the release binary with custom sections stripped: 1,223,279 bytes, about 1.63 MB as base64.

## 9. Agent editing vs IFC (carried over, not re-measured in L0.5)

The case for a compact self-diagnosing IR came from the controlled editing benchmark in `bimkernel/strata/exp1`, which ran the same tasks with arm A on Strata's cellular IR and arm C on raw IFC through IfcOpenShell:

| Model | strict_core, Strata IR | strict_core, IFC | strict_full, Strata IR | strict_full, IFC |
|---|---|---|---|---|
| Haiku | 81% | 44% | 75% | 22% |
| Opus | n/a | n/a | 9/9 | n/a |

`strict_core` means every visible and held-out check passes; `strict_full` adds the representation-specific perturbation checks. These figures are quoted from the L0.3 README and that study's preregistration. This sprint did not rerun them.

## 10. Verification matrix

| Layer | What | Where |
|---|---|---|
| Rust | 57 tests: kernel, L0.3, L0.4 adversarial suites, prism, 13 L0.5 tests | `tests/*.rs` |
| Independent oracle | 11 checks: Shapely 2LSB, voxel Betti, path validity and clearance, multi-portal <= midpoint, brute-force worst case == analytic, scene vs Shapely, building diff gate | `verify/oracle.py` |
| Embedded kernel | staleness (embedded wasm == target build), Node instantiation with zero imports, every fixture, diff | `studio/verify_studio.py` |
| Real UI | headless Edge drives every preset, mode, clearance, door closure, re-fragmentation and split through the page's own code | `Strata-Studio.html?selftest=1` |
