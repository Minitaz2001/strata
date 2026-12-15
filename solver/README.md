# Rooms-first solver (v0, rectilinear)

An intent graph in, a plan out, the kernel as judge.

```
python solver/graph_precheck.py solver/briefs/walkup_floor_B.json      # topology-only egress problems, no geometry
python solver/rooms_first.py solver/briefs/walkup_floor_B.json --time 180
```

- **Brief** (`strata.intent/1`): lot, coordinate quantum, rooms with area ranges / minimum sides / daylight edges /
  optional rough zones / pinned rectangles / building/1 tags, links (door or opening between two rooms), exterior exits,
  and a `code` block passed to the kernel.
- **Solver**: OR-Tools CP-SAT on a variable grid (K x M movable cut lines; every cell belongs to exactly one room).
  The free-rectangle formulation (NoOverlap2D + area sum) found nothing in 300 s on the walk-up floor; the grid finds a
  plan the kernel passes in 180 s.
- **Output**: `building/1` with the vertex bookkeeping done (T-junctions and door endpoints in both rooms' loops), the
  kernel's verdict and certificates, an SVG plan.
- **Infeasible briefs** return a conflicting set of the brief's own requirements (CP-SAT sufficient assumptions, then
  adaptive chunked deletion on one model with swapped assumptions: drop a chunk, grow it while the rest stays
  infeasible and refine to that trial's own core, halve it otherwise; trials stop at the first solution, 1-5 s each,
  30 s budget, lowest-priority requirements tested first). An undecided trial or a spent budget keeps the
  requirement, so the set is always a real conflict; it is labelled *proved minimal* or *not proved minimal*, with the
  untested requirements named.

Walk-up typical floor (25 ft x 100 ft, two pinned stairs, corridor, two one-bedroom units):

| brief | result |
|---|---|
| A: living rooms and bedrooms lit from front/rear only | infeasible in 0.01 s; conflict: Stair 2 pinned + B living >= 3.0 m wide + B bedroom >= 2.7 m wide, both lit from the rear (7.62 m) |
| B: bedrooms may also take east light (light-court stand-in) | plan in 180 s, kernel PASS on every predicate |

Known v0 limits: leftover space ends up in filler rooms (a 21 m2 void in the B plan: the solve stops at the time limit
before the objective drains it); rectangles only; one storey per solve; single-storey briefs at z = 0 are "first story"
for IBC 1006.3.4; the solver is not sound and does not need to be, the kernel is.

## Agent loop

```
python solver/agent_loop.py solver/briefs/loop_A.json --time 60 --iters 12   # trace in solver/out/loop_loop_A/trace.md
python solver/test_agent_loop.py                                              # decision logic only, < 1 s
python solver/e2e_loop.py                                                     # both loop briefs end to end, ~12 min
```

- **Reviser** (deterministic, `mode="category"`): relaxes every relaxable item of the lowest-priority category in the
  conflict in one step. Zones give brief-wide (rough guidance); widths, areas and daylight give only for the
  conflict's rooms. Priority >= 9 is locked; areas widen only toward the author's `area_floor_m2` /
  `area_ceiling_m2` (a side without one stays put), widths only to `min_side_floor_mm`, daylight only to
  `light_options`. `mode="single"` relaxes one item (the v0 behaviour).
- **Travel cuts** (`basis: necessary`): every corner of the failing room within the kernel's pass limit of an exit,
  both in a straight line and along the link graph through the real shared walls (route cut: door openings for doors,
  the shared segment for open links; legs bounded below by L-inf and L1/sqrt 2 with explicit grid-snap slack). Both
  are lower bounds on true travel, which the kernel's sound bound measures, so neither removes a passing plan. A room
  that still fails gets the heuristic tightening (labelled).
- **e2e** (`e2e_loop.py`, 60 s solves): loop_A PASS certified in 7 iterations / ~260 s (widths -> floors, bedrooms take
  east light); loop_T PASS certified in 7 iterations / ~430 s (necessary cuts, then heuristic tightenings to close the
  gap between the sound bound and the kernel's anchored model).

### S7: the kernel's travel rule inside the solver

- Rooms are rectangles, so the kernel's anchored exit-access travel is a polyline through door midpoints (open links:
  the anchor lattice); `solver/travel_oracle.py` reproduces it from the plan alone and agrees with the kernel to 0.0 mm
  on every room of both loop plans (checked on every certified pass, trace line "independent travel oracle").
- A room that fails travel now gets a `model` cut: on every edge of the room both corners reach an exit enclosure
  within the limit by ONE route of exact legs (d^2 >= dx^2 + dy^2), through its own tenancy and common rooms only.
  Sufficient for the kernel's travel predicate; loop_T went from 7 iterations / 428 s with heuristic tightenings to
  2 iterations / ~125 s with none.
- `solver/routes.py` (route enumeration with the tenancy filter) and `solver/absorb.py` (fold filler rectangles into
  a neighbour within its area cap; kept only if the kernel still passes) were written by the local Nanbeige swarm from
  specs and graded on hidden tests; `travel_oracle.py` likewise, with two review fixes marked in the code.
- Leftover space in the walk-up briefs is the brief's, not the solver's: the rooms at their largest cover ~212 of
  232 m2, so the pre-check now warns `PROGRAM_UNDER_LOT`; absorption correctly refuses to push rooms past their caps.

### S8: multi-storey briefs

- Rooms carry a `storey` id (the brief lists `storeys` with `z_mm`); one grid per storey, solved together. A `stack` key
  holds the same rectangle on every storey (stairs, shafts; locked by default), and consecutive stacked exit
  enclosures become `stairs` in building/1, with the brief's `stair_clear_width_mm` as the flight width (without it
  the kernel correctly leaves upper-storey capacity undecided, and the loop's stop names `CLEAR_WIDTH_UNKNOWN`).
- An infeasible multi-storey solve first re-solves each storey alone; when one storey is infeasible by itself the
  conflict is localised there (trace: `conflict_storey`), which keeps the MUS within budget on 60-room models. Only a
  conflict that needs the stacks falls back to the whole building.
- Pre-check is per storey: `TOO_FEW_EXITS` and `PROGRAM_UNDER_LOT` name the storey; exit enclosures count as exits.
- `briefs/walkup4.json` (4-storey walk-up, ground-floor retail + passageway, two units per upper floor, two stacked
  stairs): PASS certified in 1 iteration / 276 s; independent travel oracle 0.0 mm over 29 rooms; both stairs
  discharge direct. Rooms are rectangles, so an L-shaped room is two rectangles with an open link (the L1 retail).
- Needs `ortools` (the system Python lacks it; any venv with `ortools` 9.x runs the solver).
