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
- **Infeasible briefs** return a minimal set of the brief's own requirements that cannot all hold (CP-SAT sufficient
  assumptions, then deletion-based minimisation with 15 s per trial; an unproved trial keeps its requirement, so the
  set is always a real conflict, possibly not minimal).

Walk-up typical floor (25 ft x 100 ft, two pinned stairs, corridor, two one-bedroom units):

| brief | result |
|---|---|
| A: living rooms and bedrooms lit from front/rear only | infeasible in 0.01 s; conflict: Stair 2 pinned + B living >= 3.0 m wide + B bedroom >= 2.7 m wide, both lit from the rear (7.62 m) |
| B: bedrooms may also take east light (light-court stand-in) | plan in 180 s, kernel PASS on every predicate |

Known v0 limits: leftover space ends up in filler rooms (a 21 m2 void in the B plan: the solve stops at the time limit
before the objective drains it); rectangles only; one storey per solve; single-storey briefs at z = 0 are "first story"
for IBC 1006.3.4; the solver is not sound and does not need to be, the kernel is.
