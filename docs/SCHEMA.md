# Strata Schema Reference (L0.8)

All coordinates are integer millimetres (`|x|, |y| <= 1_000_000`). Identifiers match `[A-Za-z0-9_.-]{1,64}` and cannot be `"OUT"`.

---

## 1. Input: `building/1`

```json
{
  "schema": "building/1",
  "vertices": { "v0": [0, 0], "v1": [8000, 0], "...": [0, 6000] },
  "storeys": [ ... ],
  "stairs": [ ... ],
  "egress": { ... },
  "code": { ... },
  "thermal": { ... },
  "scene": false,
  "certificates": false,
  "ifcx": false
}
```

### `storeys[]`

| Field | Type | Notes |
|---|---|---|
| `id` | `string` | Unique storey id (e.g. `"L1"`). |
| `z_mm` | `i64` | Floor elevation (mm). Must stack contiguously: `storeys[k+1].z_mm == storeys[k].z_mm + storeys[k].height_mm`. |
| `height_mm` | `i64` | Floor-to-floor height (mm), `> 0`. |
| `slope` | `[f64, f64]` (opt) | Affine roof slope `(dz/dx, dz/dy)`; only allowed nonzero on the top storey. |
| `rooms[]` | `array` | Non-overlapping simple polygons; optional holes and IBC tags. |
| `doors[]` | `array` | Openings lying strictly on a wall between `rooms[0]` and `rooms[1]` (or `"OUT"`). |
| `virtual` | `[[string, string]]` (opt) | Pairs of adjacent rooms joined by an open-plan (no wall) boundary. |
| `slab_rating_hr` | `number` (opt) | Default fire-resistance rating (hours, parsed as exact decimal rational `>= 0`) of the ceiling slab above this storey. |
| `slab_stc` | `i64` (opt) | Default Sound Transmission Class (`0..=200`) of the ceiling slab above this storey. |
| `wall_ratings[]` | `{ "rooms": [a, b], "fire_rating_hr"?: number, "stc"?: i64 }` (opt) | Per-storey fire-rating / STC overrides on shared interior walls (`a != b`). Unknown fields rejected. |

### `storeys[].rooms[]`

| Field | Type | Notes |
|---|---|---|
| `id` | `string` | Globally unique room id across all storeys. |
| `loop` | `string[]` | Vertex ids forming a simple polygon (CCW or CW; normalized internally). |
| `holes[]` | `{ "kind": "courtyard"\|"shaft"\|"atrium", "loop": string[] }` (opt) | Simple rings strictly inside `loop` with no edge overlap or nesting. |
| `egress_sources` | `[i64, i64][]` (opt) | Explicit occupant source points in mm (overrides default corner/dense sources). |
| `exit_enclosure` | `bool` (opt) | Marks the room as part of a rated exit enclosure (e.g. stair shaft). |
| `scissor_group` | `string` (opt) | IBC 2021 1007.1.1: enclosures sharing a label (scissor / interlocking stairs) are merged into ONE enclosure stack and count as one exit stairway. Untagged enclosures on one storey that share a wall emit `POSSIBLE_SCISSOR_PAIR`. On a non-enclosure room the tag is ignored with `SCISSOR_GROUP_ON_NON_ENCLOSURE`. |
| `occupancy` | `string` (opt) | Free-text IBC occupancy group label (e.g. `"R-2"`, `"M"`, `"B"`). |
| `tenancy` | `string` (opt) | Tenant / dwelling unit id. Egress may only traverse the room's own tenancy and untagged (`tenancy: null`) common rooms (IBC 1016.2). |
| `occupiable` | `bool` (opt) | Default `true` (except `exit_enclosure` rooms, which are excluded from occupiable space). Set `false` for closets/shafts/mechanical spaces. |
| `load_factor` / `load_factor_m2` | `number` (opt) | IBC 1004.5 area per occupant in m² (`> 0`). Parsed from its shortest decimal representation as an exact rational. |
| `load_factor_ft2` | `number` (opt) | IBC 1004.5 area per occupant in ft² (`> 0`). Converted exactly via `1 ft² = 0.09290304 m²`. Mutually exclusive with `load_factor`. |
| `corridor` | `bool` (opt) | Marks the room as a corridor for IBC 1020.5 dead-end pocket checks. |

### `storeys[].doors[]`

| Field | Type | Notes |
|---|---|---|
| `id` | `string` | Unique door id. |
| `a`, `b` | `string` | Vertex ids of the door endpoints along a shared wall (or exterior wall). |
| `height` | `i64` | Door height (mm), `> 0`. |
| `rooms` | `[string, string]` | Adjacent rooms, or `[room_id, "OUT"]` for an exterior door. |
| `clear_width_mm` | `i64` (opt) | Explicit net clear opening width (mm), `> 0`. Used for IBC capacity and minimum width checks (IBC 2021 1010.1.1 measures clear width with the door open 90°). When omitted the door span is used only as an **upper bound** (`width_source: "door_span_upper_bound"`): capacity can then fail (the span is already too small) but never pass, so it reports `undecided` and the warning `CLEAR_WIDTH_UNKNOWN`. |
| `exit` | `object` (opt) | Only valid on exterior doors (`rooms` contains `"OUT"`). `{"kind": "public_way" \| "court" \| "yard" \| "roof", "discharge_to_public_way": bool (opt)}`. A `court`/`yard`/`roof` door is NOT an exit unless `discharge_to_public_way: true` is explicitly asserted. |

### `stairs[]`

| Field | Type | Notes |
|---|---|---|
| `id` | `string` | Unique stair flight id. |
| `rooms` | `[string, string]` | Two rooms (typically on adjacent storeys) connected by the flight. |
| `entries` | `[[i64, i64], [i64, i64]]` | Entry/landing points in mm inside `rooms[0]` and `rooms[1]`. |
| `nosing_length_m` | `f64` (opt) | Explicit travel length along the nosing line (m). When omitted, defaults to a labeled straight 7/11 flight lower bound. |
| `clear_width_mm` | `i64` (opt) | Net clear stairway width (mm). When every stair in an exit-enclosure stack supplies `clear_width_mm`, IBC 1005.3.1 stairway capacity (`0.3 in = 7.62 mm / occ`) governs the stack. |

### `egress` (optional)

| Field | Default | Notes |
|---|---|---|
| `clearance_mm` | `0` | Walker clearance radius `c` in mm (`0..=5000`); modelled by the circumscribing integer 16-gon `K` (L0.9; octagon before). |
| `portal_spacing_mm` | `500` | Open-plan (`virtual`) anchor lattice pitch in mm (`0` = L0.4 midpoint-only). |
| `sampler` | `"holes"` | `"corners"` \| `"holes"` \| `"all"`. Dense worst-case source sampling. |
| `sample_mm` | `500` | Dense sampling pitch in mm (`>= 50`). |

### `code` (optional; activates `ibc/1` analysis)

Presence of `code` OR any IBC room/door tag activates the `ibc` output block.

```json
"code": {
  "standard": "IBC2021",
  "sprinklered": false,
  "limits": {
    "travel_m": 60.96,
    "common_path_m": 22.86,
    "dead_end_m": 6.096,
    "min_exits_per_storey": 2,
    "min_exit_door_clear_width_mm": 813
  },
  "separations": [
    { "between": ["M", "R-2"], "fire_rating_hr": 1.0, "min_stc": 50 }
  ]
}
```

Unknown keys inside `code`, `code.limits`, or `code.separations[]` are rejected (`UNKNOWN_CODE_FIELD`, `UNKNOWN_LIMIT <key>`, `UNKNOWN_SEPARATION_FIELD <key>`). Limits are user-supplied; no jurisdictional code table value is silently assumed except IBC 2021 Table 1006.3.3 minimum exits by storey occupant load (`1-500: 2`, `501-1000: 3`, `>1000: 4`) when `min_exits_per_storey` is omitted and occupant load is known.

### Opt-in top-level flags

- `"scene": true` — adds `scene` (`strata.scene/1`) with floor/ceiling triangles, wall quads, 2LSB slab loops, stairs, and 0/305 mm egress polylines.
- `"certificates": true` — adds `certificates` (`strata.certificates/1`) containing `building_egress` (and `ibc_exit_access[]` when `ibc` is active), each a `strata.travel_certificate/1` proof object (with whole-room `continuous_claims[]` over exact `F_c = R ⊖ K` for all `clearance_mm >= 0`) checkable by `verify/check_certificate.py`.
- `"ifcx": true` — adds `ifcx` (`ifcx/1` ECS component graph covering building, storeys, spaces, walls, doors, 2LSB slab interfaces, and stairs); CLI `--ifcx <in.json>` outputs the `ifcx/1` document directly.

All flags leave every other output key byte-identical when omitted or `false`.

---

## 2. Output: `ibc/1` (inside `out.ibc`)

- `exit_enclosures`: list of room ids tagged `exit_enclosure: true`.
- `enclosure_stacks[]`: connected components of exit-enclosure rooms joined by stairs or enclosure-to-enclosure doors, with `discharges_to_public_way`, `discharge_doors`, and `stair_clear_width_mm`.
- `storeys[]`: per storey:
  - `exits[]`: distinct exits serving the storey (either an `exit_enclosure` stack discharging to a public way without re-entering the storey's exit-access area, or a discharging exterior door). Each stack counts as **one** exit regardless of how many doors open into it.
  - `exit_count`, `required_exits`, `required_exits_source`, `min_exits_accessible`, `occupant_load`, `occupant_load_complete`.
  - `max_exit_access_travel_m`, `max_exit_access_travel_lb_m`, `max_common_path_m`, `max_dead_end_m`, `dead_end_pockets[]`, `eps_bound_m`, `certified_continuous_travel_m` (when `"certificates": true` is active).
  - Travel semantics (L0.9, audit CE1): `max_exit_access_travel_m` is the **anchored model** (doors crossed at their midpoint, open-plan boundaries at lattice anchors) and is an upper bound on true travel at the sampled points. `max_exit_access_travel_lb_m` is a **sound lower bound** on true travel (straight-line relaxation over 50 mm portal pieces; exact for convex rooms up to the pitch, conservative for non-convex rooms and clearance > 0). `predicates.travel` passes on the model, fails only when the sound bound exceeds the limit, and is `undecided` between. `certified_continuous_travel_m` = `[max sound_lb lo, max continuous hi]`, a bracket on the true sup.
  - `remoteness`: exact squared integers `separation_sq_mm2`, `diagonal_sq_mm2`, factor `k` (`2` unsprinklered, `3` sprinklered), and `ok` (`k² · sep² >= diag²`).
  - `capacity`: `occupant_load`, `total_capacity_occupants`, `ok_width`, `loss_rule_applies`, `ok_loss_of_one_exit` (IBC 1005.5), `doors_below_min_width`.
  - `unreachable`, `through_tenancy`, `non_exit_exterior_doors`, `enclosure_doors_not_exits`.
  - `predicates`: `{exits, remoteness, travel, common_path, dead_end, capacity, tenancy}`, each `"pass" | "fail" | "undecided" | "na"`.
- `rooms[]`: per occupiable room: `exit_access_travel_m`, `nearest_exit`, `exits_accessible`, `two_way`, `common_path_m`, `occupant_load`, `unrestricted_travel_m` (when tenancy tags are present).
- `pass`, `failing_codes[]`, `warnings[]`, `interpretation`.

---

## 3. Output: `strata.travel_certificate/1`

Integer scale `scale = 2_000_000` (1 unit = `0.5 µm`).

| Field | Meaning |
|---|---|
| `node_count` | Number of graph vertices (room nodes + virtual exit node + any dense worst-case source nodes). |
| `exits` | Indices of virtual exit nodes (potential `0`). |
| `nodes[]` | `{id, room, storey, pt_2x_mm}` (coordinates doubled so portal anchors are exact integers; `null` on virtual exit). |
| `edges[]` | `{u, v, kind: "vis"\|"throat"\|"exit"\|"stair", wl, wh, ...}` with exact brackets `wl / scale <= true_len <= wh / scale`. |
| `potentials[]` | Non-negative integer dual potentials `p[v]` satisfying `|p[u] - p[v]| <= wl` on every edge and `p[x] == 0` for `x in exits`. |
| `node_hi[]`, `node_next[]` | Certified primal upper bounds and acyclic next-hop tree toward `exits` (`null` for unreachable nodes; `0` / `null` on exits). |
| `claims[]` | Per reachable room: `{room, storey, node, lo, hi, lo_m, hi_m, travel_m, witness}` with `lo <= p[node]` and witness edge upper-bound sum `<= hi`. |
| `room_regions[]` | Per room: `{room, outer_2x_mm, holes_2x_mm}` enabling standalone `F_c` obstacle checks on discrete `vis` edges and leaves. |
| `continuous_scope` | `"whole_room_exact_fc"` for all `clearance_mm >= 0`. |
| `continuous_claims[]` | Per reachable `F_c` component: `{room, storey, scale, coord_mode: "sub_scale" \| "rational", fc_boundary_loops, fc_area2_2x_rat, lo, hi, lo_m, hi_m, converged, leaf_count, worst_pt_..., leaves, vertices}` proved via exact branch-and-bound longest-edge bisection over exact `F_c = R ⊖ K`. |
| `continuous_semantics` | `continuous_claims` bracket the sup over `F_c` of the anchored model; `hi` is a sound upper bound on true travel, `lo` is **not** a lower bound on true travel. |
| `sound_lb` | L0.9: `{method, pitch_mm, portals[], pieces[{portal, i, k, lb}], stair_entries[{stair, length_m, side, room, pt_mm, lb}], claims[{room, storey, pt_2x_mm, lo, lo_m}]}`. Pieces split each portal into k equal parts; potentials satisfy `lb(e) <= |e-f| + lb(f)` for elements sharing a room (pieces of portals with the same room pair excepted), `lb = 0` on exit pieces. Each claim is a lower bound on true travel from `pt` (which lies in `F_c`). Re-checked exactly by the verifier; `--input` also checks that no input portal was omitted. |
| `pinched_unreachable_components[]` | Disconnected `F_c` components behind `< 2c` pinches containing no reachable graph node (with exact `fc_area2_2x_rat` and `fc_boundary_loops_2x_rat`). |
| `empty_fc_rooms[]` | Room ids whose cleared free space `F_c = R ⊖ K` is empty. |

Verify independently (zero third-party dependencies), either standalone or cross-checked end-to-end against raw `building/1` input + IBC verdicts:
```powershell
python verify/check_certificate.py compiled_output.json
python verify/check_certificate.py compiled_output.json --input model.json
```

---

## 4. Output: `strata.separations/1` (inside `out.separations`)

Opt-in via `code.separations` or any `slab_rating_hr` / `slab_stc` / `wall_ratings`. Checks both horizontal shared walls and vertical `slabs_2lsb` interfaces using exact `BigRat` areas:

- `pass`: `bool`, `compartment_count`: `int`, `compartments`: sorted room groups connected across unrated or sub-threshold interfaces.
- `violations[]`: `{kind: "wall"|"slab_2lsb", location, rooms, occupancies, area_mm2_rat, area_m2, required_hr, actual_hr, min_stc, actual_stc, fire_violation, stc_violation}`.
- `total_violation_area_mm2_rat`, `total_violation_area_m2`, `wall_interfaces_checked`, `slab_interfaces_checked`.

---

## 5. Output: `ifcx/1` (inside `out.ifcx` or via `--ifcx`)

Deterministic canonical IFC5 / IFCX ECS component graph (`header`, `schemas`, `data[]` sorted by `path`, with `children` and `attributes` under `bsi::ifc::class`, `bsi::ifc::prop::*`, `bsi::ifc::usd::mesh`, `strata::cell::*`, `strata::ibc::*`, `strata::separation::*`, `strata::cert::*`).

---

## 6. Diff & Issue Gate: `diff/1` -> `strata.diff/1`

Invoke via CLI (`strata-l0 --diff rev_a_out.json rev_b_out.json`) or `compile({"schema": "diff/1", "before": rev_a, "after": rev_b})`.

- **Wall diff** is computed per storey on canonical integer lines `(nx, ny, offset)` and coalesced across equal-host intervals, so T-junction wall splits produce `empty_wall_diff: true`.
- **Blocking codes (`issue_gate_blocked = true`):**
  - `LOST_EXTERIOR` — a room lost its exterior route (`hops -> null`).
  - `HOST_CHANGED` — ONLY when a wall belonging to an `exit_enclosure` room changed host. Non-enclosure partition re-hosts are reported under `advisory_codes`.
  - `SEPARATION_VIOLATION` — fire/STC separation status regressed (`pass` or absent -> `fail`).
  - IBC regression flips (`pass -> fail`, `pass -> undecided`, or `undecided -> fail`) or a room losing an accessible exit below its storey's required exit count: `LOST_EXIT`, `TRAVEL_OVER_LIMIT`, `COMMON_PATH_OVER_LIMIT`, `DEAD_END_OVER_LIMIT`, `REMOTENESS`, `CAPACITY`, `THROUGH_TENANCY`.
- **Advisory codes (`issue_gate_blocked` stays `false`):**
  - `HOST_CHANGED` (non-enclosure walls), `HOP_INCREASE`, `IBC_PREEXISTING_FAILURE` (`fail -> fail` or `undecided -> undecided`), `SEPARATION_PREEXISTING_FAILURE`.
