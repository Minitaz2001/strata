# Strata: a proof-carrying merge gate for buildings

**Technical white paper, 15 December 2026.** Strata kernel 1.1 with S9 (BIMCraft integration).

## Abstract

Software teams let many hands, and now many agents, change one codebase at once because every change passes a gate
before it merges: it builds, the tests pass, review signs off. Building models have nothing like that. A BIM model is
edited in a single authoring tool, exported, and checked against the building code late, by hand, against drawings
that are already out of date. Strata is a building kernel built to be that gate.

It compiles a building into an exact plan graph with integer and rational geometry. It evaluates IBC 2021 Chapter 10
egress as three-valued predicates (pass, fail or undecided) and emits certificates for its travel distances, which an
independent verifier checks without trusting the kernel. It compares two revisions and blocks a change that loses an
exit, a capacity, a travel distance or a discharge.

As of this release it runs *inside* the authoring system. BIMCraft, an open-source Rust BIM authoring core, is vendored.
A BIMCraft model compiles to the kernel's input natively, and the kernel is a stage of BIMCraft Central's commit, so
concurrent agents' edits merge only when egress survives them.

Upstream of authoring, a rooms-first solver turns a room program into a plan through a propose–judge–revise loop:

- OR-Tools CP-SAT proposes a plan;
- the kernel judges it;
- a deterministic reviser relaxes the brief;
- the loop repeats with no human in it.

It then hands the plan to BIMCraft as walls, doors and stairs.

This paper describes the design, the soundness argument for what a PASS means, and the evidence from two end-to-end
design audits by an architect agent. It also states plainly what the system does not check.

## 1. The problem, stated narrowly

The claim is not "automated code compliance". Most of a building code depends on facts that are judgment calls
(classification, use) or that live outside the model (site, construction documents). It cannot be decided from geometry.

The claim is narrower: **a class of life-safety properties is decidable from a plan, can be decided exactly, and can be
re-decided on every change**. Means of egress is that class:

- every occupied room reaches an exit;
- through rooms it may legally pass;
- within a travel distance;
- with enough exits, far enough apart;
- with enough capacity;
- discharging to a public way.

Get these wrong and people die in fires. Today they are checked on paper, by a plan examiner, once.

Three things make egress a good gate:

1. **The facts are geometric or tabular.** Distances, adjacencies, door widths and occupant-load factors are in the
   model or in a code table.
2. **A regression is usually local and silent.** A door deleted in a unit plan, a stair rerouted through a shop, a
   discharge door narrowed by a hardware change. Nobody re-measures the travel distance after that.
3. **The answer can be checked independently.** A travel distance is a shortest-path quantity, and shortest paths have
   certificates (dual potentials and witness paths) that a few hundred lines of independent code can verify.

## 2. Architecture

```
            brief (rooms, areas, adjacencies, stacks, walls)
                 │
                 ▼
   ┌──────────── agent loop ─────────────┐
   │ CP-SAT proposes ─▶ kernel judges     │      solver/agent_loop.py, solver/rooms_first.py
   │      ▲                │              │
   │      └── reviser ◀────┘              │
   └─────────────────┬────────────────────┘
                     │ building/1 (certified)
                     ▼
          to_bimcraft.py: walls, doors, stairs ─▶ BIMCraft model (.bimc)
                                                     │
      agents (MCP) ──edits──▶ BIMCraft Central ──────┤ commit: replay, conflicts, Model::check,
                                                     │         Strata gate (compile both, judge, diff)
                                                     ▼
                         strata-bim: BIMCraft model ─▶ building/1 ─▶ kernel ─▶ ibc/1 + certificates
                                                                              │
                         verify/check_certificate.py (independent) ◀──────────┘
      other tools ─▶ IFC4 ─▶ ifc2strata.py ─▶ building/1        BCF 3.0 issues ◀── strata_check.py
```

| Layer | Language | Trust |
|---|---|---|
| Kernel (`src/`) | Rust, `serde_json` its only dependency, native and WASM | the judge; exact arithmetic |
| Verifier (`verify/`) | Python, written apart from the kernel | checks the kernel's certificates and IBC verdicts without trusting it |
| BIMCraft (`bim/`, vendored) | Rust | authoring and merging; untrusted for verdicts |
| Native compiler (`bim/crates/strata-bim`) | Rust | translation; its assumptions are listed in every output |
| IFC bridge (`tools/`) | Python, IfcOpenShell, Shapely | translation for models from other tools |
| Solver and agent loop (`solver/`) | Python, OR-Tools | proposes; never trusted, the kernel judges |

The organising rule is that **nothing upstream of the kernel has to be correct for a PASS to mean what it says**. The
solver may be heuristic, the compilers may assume, the reviser may be naive. Each of them produces a `building/1`, and
the kernel's verdict on that document is the only verdict. Each translator's assumptions are written into its output,
so a reader can see what the PASS was about.

## 3. The kernel

### 3.1 Input: `building/1`

A building is a list of storeys. Each storey is a set of rooms that tile it, each room a polygon on shared integer
vertices, in millimetres, with holes allowed. Walls have zero thickness: two rooms meet on a shared edge. A door is a
segment of the edge it sits in. Open boundaries (`virtual`) join rooms with no wall between them. Stairs join exit
enclosures on consecutive storeys.

Rooms carry egress tags:
- `exit_enclosure`, `exit_passageway`, `exit_discharge_area`, `corridor`;
- `occupancy`, `tenancy`, `occupiable`;
- a load factor.

Doors carry `clear_width_mm` and an `exit` tag. The full schema is in `docs/SCHEMA.md`.

The zero-thickness graph is a deliberate choice. Egress is measured along routes through rooms and doors, and the
geometry that matters is which rooms touch where. Wall thickness enters only as clearance from obstructions, which the
kernel models separately (§3.3), and as clear widths, which the layer that knows the walls measures (§5.3).

### 3.2 Exactness

Topology, visibility and every gate decision are made in exact arithmetic:
- `i128` predicates with bit-budgets checked per operation;
- in-tree `BigInt` and `BigRat` where products overflow.

The kernel's structures (a room overlay, a two-level slab decomposition and a cell complex) are cross-checked by exact
equalities: boundary of boundary is zero, and areas agree as rationals. Floating point appears only in reported
convenience values, never in a decision. A verdict is reproducible bit for bit, which a merge gate needs: the same
model must give the same answer on every machine.

### 3.3 Travel

IBC exit-access travel is the distance from the most remote point of a room to an exit, along the natural path of
travel. The kernel computes three quantities.

**The anchored model.** Routes run through door midpoints, and through a 500 mm anchor lattice along open boundaries.
The room's worst point is found over its loop vertices, T-junctions included. This is what plan examiners measure, and
it is the reported value.

**A sound lower bound** on true travel for the same plan, computed on a 50 mm relaxation with per-edge pruning. The
three-valued travel verdict is:

| Verdict | When |
|---|---|
| `fail` | only when even the lower bound exceeds the limit |
| `pass` | only when the anchored value is within the sprinklered or unsprinklered limit that applies |
| `undecided` | everything else, within rounding of the limit (`eps_bound_m`) |

A model with no sprinkler status passes only within the smaller limit and fails only beyond the larger one.

**Clearance.** With `clearance_mm` set, routes keep a body's width from every obstruction. The obstruction is offset by
an exact integer 16-gon (offsets at most 1.0196 times the clearance, down from 1.0824 for the octagon used before the
audit fix CE3), and a cone bound prunes the search.

Travel certificates (`strata.travel_certificate/1`) carry two things:
- integer dual potentials and primal witness paths at 0.5 µm resolution;
- a branch-and-bound triangle cover of the cleared free space proving the maximum over every point, at 0 mm and at
  305 mm clearance.

A certificate is a claim the verifier can check without the kernel's code.

### 3.4 IBC 2021 Chapter 10 predicates

Per storey and per room:
- exits per storey (1006.3.3), and the single-exit story conditions (1006.3.4, Table 1006.3.4(1));
- single-exit spaces (1006.2.1, with per-occupancy occupant and common-path limits);
- exit-access travel (1017) and common path of egress travel (1006.2.1);
- dead ends (1020.5);
- remoteness (1007.1.1, with scissor stairs counted as one exit);
- capacity from clear widths (1005.3.1 stairways, 1005.3.2 doors, 1005.5 loss of one exit), and door minimum width
  (1010.1.1);
- through-tenancy egress (1016.2);
- exit discharge (1028.2).

**Exit discharge** is the one the first design audit showed mattered most. A stair counts as an exit only if it
discharges. Each stack of exit enclosures is classified by how it reaches the level of exit discharge:

| Class | Meaning |
|---|---|
| `direct` | straight to a public way |
| `exception_asserted` | through a space the model declares a discharge area |
| `exception` | through the level of exit discharge, which 1028.2 permits for at most half the exits, floored for a pass and ceilinged for a fail |
| `untyped` | an exterior door nobody marked as an exit |
| `none` | no discharge |

A stair with no discharge is not an exit. Before this was modelled, a building passed with a stair that led nowhere.

**Code values are data.** `data/ibc2021.json` holds:
- the numeric table values (load factors, travel and common-path limits by occupancy and sprinkler status, single-exit
  limits);
- the section each comes from;
- the date they were checked against the 2021 text (15 December 2026).

The kernel reads limits per room by occupancy. No code value is hardcoded, and no code text is stored.

Every output carries a **coverage block**: what was evaluated, what was not (classification, sprinkler requirements,
stair geometry, accessibility and so on), and every assumption made (sprinkler status given or not, exterior doors
assumed to be exits, rooms without a load factor). A PASS is reported together with its coverage, never alone.

### 3.5 Diagnostics, not crashes

A door that spans other rooms, overlaps another door or sits on no wall becomes a named diagnostic
(`DOOR_SPANS_OTHER_ROOMS` and so on). The element is skipped and the rest of the building is still checked. Checking
then always yields a report, but a model with diagnostics never passes: they set `incomplete_input`.

## 4. Certificates and the independent verifier

`verify/check_certificate.py` re-derives every certificate claim from the kernel's own input, without importing the
kernel. Run with `--input`, it trusts nothing in the output: it re-parses the building and re-checks the IBC verdicts
using a separate implementation of the predicate rules (`verify/ibc_rules.py`). That includes the discharge classes,
single-exit rules and per-room limits.

`verify/oracle.py` runs 16 adversarial checks. Among them:
- tampered sound-lower-bound claims;
- forged overlap 1-chains (blocked by a boundary-equality check);
- the IFC-to-BCF path on BIMCraft fixtures;
- the end-to-end revision gate on an architect's walk-up, 5 of 5.

The solver's agent loop runs the verifier on every certified pass. It also runs a third travel implementation
(`solver/travel_oracle.py`), written apart from both the kernel and the verifier, which agrees with the kernel to
0.0 mm on every room of every plan reported here.

## 5. The revision gate, inside the authoring system

### 5.1 Gate semantics

`strata_kernel::diff(before, after)` compares two compiled revisions.

**Geometry.** Walls are canonicalised to maximal collinear intervals. Splitting a wall at a new T-junction is then a
no-op (`empty_wall_diff`), and room renames and interior partition moves are advisory.

**Verdicts.** The gate **blocks** when a predicate goes from pass (or not evaluated) to fail or undecided, or when a
room loses access to exits below its storey's requirement (`LOST_EXIT`). Failures present in both revisions are
reported as pre-existing, not as blocks. The gate judges the change, not the building's whole history.

**Identity.** Ids are the IFC GlobalIds of the authoring tool. The same element keeps its id across revisions and
across both compile routes, so renaming a room is not a structural change. Before this fix, the first audit's gate
falsely blocked renames with `HOST_CHANGED`.

### 5.2 BIMCraft, vendored

BIMCraft (github.com/IPedrax/BIMCraft, MIT OR Apache-2.0) is a pure-Rust authoring core. It provides:
- wall types with layers and joins, door and window families;
- levels, grids, rooms, stairs, slabs;
- sections, schedules and sheets;
- IFC4 and BCF;
- a scriptable command language and an MCP server for agents;
- **Central**, an optimistic multi-writer authority.

Strata vendors its core, Co-Work transport, CLI and MCP server at upstream `59b9c9b`. The licences and NOTICE are kept,
and every change to a vendored file is listed in `bim/VENDOR.md`. The desktop UI, Revit and DWG readers, the AI
assistant and map fetching are left out.

### 5.3 Native compile

`strata-bim` compiles a BIMCraft model to `building/1` with no IFC on the way:

1. BIMCraft already bounds rooms on the walls' centre lines, which is the kernel's zero-thickness graph. The compiler
   takes those lines.
2. It cuts them at every door's jambs, from the door's placement and its type's width.
3. It polygonizes them with BIMCraft's own face finder.
4. It rounds to millimetres once, on shared vertices.
5. It inserts every vertex lying on another loop's edge into that loop, so neighbours share T-junctions and door ends.
6. It removes spikes from dangling wall ends and names pinched faces.

Each face takes the room whose point lies in it.

Egress meaning comes from parameters (`EgressRole`, `Occupiable`, `Tenancy`, `OccupancyType`, `AreaPerOccupant`;
`ClearWidth` and `FireExit` on doors). A flight's width comes from the BIMCraft stair standing in the enclosure. Room
names are a fallback, reported as such in the output.

On the second audit's 82-room corner building, the native route and the IFC route give the same building:

| | IFC route | Native route |
|---|---|---|
| rooms / doors | 82 / 69 | 82 / 69, the same ids |
| travel and common path, per storey | 16.92; 21.06 / 12.89 m | identical |
| occupant loads, stair widths | 80, 22 ×3; 1118 mm | identical |
| verdict | PASS | PASS |
| time, without certificates | seconds (IFC parse and polygonization in Python) | 0.6 s |
| the architect's 7 revisions, gated | 7 of 7 correct | 7 of 7, the same codes |

**Clear widths.** The kernel cannot judge corridor and passageway widths, because it has no wall thickness. The native
layer can: BIMCraft bounds a room at its finish faces too. `strata-bim` measures each corridor's and exit passageway's
narrowest clear dimension in that region. The measure is the least, over interior sample points at 50 mm, of the
shorter of the horizontal and vertical runs. It is exact for rectilinear rooms to the sampling pitch.

It checks the result against IBC 2021 1020.3 and 1024.2: 1118 mm, or 914 mm where the storey's occupant load is under
50. A width that regresses blocks the gate as `EGRESS_WIDTH`.

### 5.4 The gate on Central's commit

Central receives a batch of commands and the version its author last saw. It then:

1. replays the batch on a scratch copy of its head;
2. reads what the batch changed, by GUID;
3. refuses it if a later batch changed the same elements;
4. runs BIMCraft's own `Model::check`.

S9 adds one stage after that, a process-wide `Gate`. The application that links Strata registers it
(`STRATA_GATE=sprinklered` in `bimcraft-cli`), so BIMCraft's core does not depend on Strata. The gate compiles the head
and the result, runs the kernel on both, and diffs them. A block is refused as `Rejected::Gated`, naming the blocked
codes and the predicates that flipped.

A head the kernel cannot check holds no proof to lose, so changes from it pass. A change that makes a checkable model
uncheckable is refused.

The test `bim/crates/strata-bim/tests/central_gate.rs` runs the second audit's revisions as four agents:

| Agent | Base | Change | Outcome |
|---|---|---|---|
| alice | v0 | moves a unit's entry door | lands as v1 |
| bob | v0 | deletes the café's second exit | rebased over v1, refused `LOST_EXIT` |
| carol | v1 | narrows stair 2's street door to 762 mm clear | refused `CAPACITY` |
| dana | v1 | renames a unit | lands as v2 |

The head never moves for a refused batch. The whole sequence takes about two seconds. Agents can also ask before they
push: the MCP tool `strata_check` returns the kernel's verdict on the agent's own copy, pending work included.

## 6. Rooms first: the solver and the agent loop

### 6.1 Formulation

A brief (`strata.intent/1`) gives the program: the lot, the storeys, and the rooms. A room may carry:
- area ranges, least sides and daylight edges;
- rough zones, pinned rectangles, and stacks (the same rectangle on every storey);
- egress tags.

The brief also gives links (a door or an open boundary between two rooms) and exterior exits.

The solver is OR-Tools CP-SAT on a **variable grid**. Each storey has K × M movable cut lines; every room claims a block
of cells, and every cell belongs to exactly one room. An earlier formulation with free rectangles, NoOverlap2D and an
area sum found nothing in 300 s on a walk-up floor; the grid finds plans the kernel passes.

Every requirement is an assumption literal with metadata (its kind, room and text). Infeasibility therefore has an
answer in the brief's own terms.

### 6.2 Explaining infeasibility

**MUS.** A minimal conflict comes from CP-SAT's sufficient assumptions, refined by adaptive chunked deletion on one
model with the assumptions swapped. Lower-priority requirements are tested first, within a time budget. The set
returned is always a real conflict, labelled *proved minimal* or *not proved minimal*, with the untested requirements
named.

The second audit showed MUS alone does not scale past about 20 rooms per storey. It produced lists of 50 to 96 unproven
items. Three mechanisms now come first.

1. **Storey localisation.** If one storey is infeasible on its own, its conflict lives there, and only that storey is
   minimised.
2. **Capacity before requirements.** The leftover rectangles (fillers) a storey may cut are not requirements, so no
   conflict can name them. Too few of them makes a storey infeasible, which cost the architect 14 iterations. If more
   fillers make the storey feasible, the loop says so and adds them before any requirement gives.
3. **A category probe.** When a conflict is not proved minimal, the solver asks which single category of requirement,
   dropped alone, restores feasibility, and narrows the reviser to those categories.

### 6.3 The reviser

The deterministic reviser relaxes the lowest-priority relaxable category in the conflict:

| Priority | Category |
|---|---|
| 1 | zones |
| 3 | areas |
| 4 | least sides |
| 6 | daylight |
| ≥ 9 | locked: links, exits, pins, stacks, filling the lot |

Requirements only widen toward bounds the author wrote down (`area_floor_m2`, `min_side_floor_mm`, `light_options`).
Two rules follow from failures in the audits:

- **A relaxation reaches every copy of a decision**: stacked rooms, and typical-floor twins (the same id after the storey
  prefix, holding the same value). Relaxing one storey's copy only moves the conflict to the next storey: on the walk-up, twins turned four iterations and 640 s into two iterations and 368 s.
- **Egress width floors are never traded.** A corridor never goes below 914 mm clear and an exit passageway never below
  1118 mm, whatever floor the brief sets. A run before this rule passed a walk-up by narrowing its exit passageway to
  840 mm clear. The kernel did not object, because it does not judge that width. A width the judge cannot see is a width
  the proposer may not spend.

### 6.4 The kernel in the loop

A kernel failure becomes a constraint, not an instruction to a human. A travel failure adds a **model cut**: the
kernel's own anchored-travel rule written as constraints on the plan's rectangles. On every edge of the room, both
corners must reach an exit enclosure within the limit by one route of exact legs (d² ≥ dx² + dy²) through door
midpoints, through the room's own tenancy and common rooms only.

On rectangular rooms the cut is sufficient for the kernel's travel predicate, so one cut usually ends the problem.
Before model cuts, the loop needed heuristic tightenings: 7 iterations instead of 2 on the synthetic travel brief.
Failures that are not geometric distances stop the loop with the kernel's reason (capacity, exits, discharge). One
example is `CLEAR_WIDTH_UNKNOWN` when a stair has no declared width.

### 6.5 Results

| Brief | Result | Time |
|---|---|---|
| `loop_A`: one floor, daylight conflict | PASS certified, 7 iterations | ≈ 258 s |
| `loop_T`: one floor, 16 m travel limit | PASS certified, 2 iterations (model cut) | ≈ 125 s |
| `walkup4`: 4 storeys, retail + exit passageway, 2 stacked stairs, zero thickness | PASS certified, 1 iteration | 276 s |
| `walkup4_walls`: the same with wall thickness | PASS certified, 2 iterations; BIMCraft model; native PASS, every door placed | 368 s (640 s and 4 iterations before typical-floor twins) |
| corner building (audit 2): 87 rooms, café + 12 units | PASS certified after the architect's brief fixes, 1 iteration | 346 s |

In every certified pass the independent travel oracle agreed with the kernel to 0.0 mm.

Plan quality is the honest weak point. On the corner building the architect kept three of four unit layouts, one with
a move they said they would not have found, and rejected the rest:
- 16–17 % of each floor left as voids;
- service rooms on the best frontage;
- a 3.4 × 9.9 m tunnel of a living room.

The brief language cannot yet say *unit*, *frontage value*, *typical floor* or "bedroom off the hall **or** the living
room". The solver is an assistant to a parti, not a plan generator.

## 7. From plan to model

`solver/to_bimcraft.py` writes a BIMCraft script from a certified plan. Nothing in it is specific to one building.

- **Walls** are the plan's wall runs, typed by the rooms on their two sides:
  - exterior, or party on the lot edges the brief names;
  - shaft around enclosures;
  - demising between tenancies or occupancies;
  - partition otherwise.

  Thicknesses come from the brief's `walls` block.
- **Rooms.** Rooms joined by open boundaries become one room.
- **Doors** are slid into the span their walls leave, and swung in the direction of egress. A door that cannot fit is
  named and left out, never moved off its edge.
- **The rest:** windows on lit edges, a switchback stair in every exit enclosure at the brief's stair width, slabs and a
  roof.

Its four geometry functions (wall runs, door slots, window slots, open-link groups) were written by a local 3-billion-
parameter model (Nanbeige 4.3, four parallel slots on one GPU) from written specifications. They were graded on hidden
tests and passed all 17 on the first wave, in about two minutes.

**Thickness in the solver is heuristic, by design.** The plan stays on centre lines: the lot is the exterior walls'
centre-line box. What must fit *between* walls is sized with the walls:
- a least side is a clear dimension, plus half the wall that actually bounds each side (party or exterior on the lot
  edge, interior otherwise);
- a door edge must hold the leaf, its jambs and an abutting wall.

The first handoff, from a plan solved without thickness, could not place the walk-up's two passageway doors: 914 mm
leaves on 1143 mm edges. The kernel then correctly found that stair 2 no longer discharged.

With thickness, the four-storey walk-up goes the whole way:

1. brief;
2. certified plan;
3. BIMCraft model;
4. native Strata PASS, with every door placed and the exit passageway 1147 mm clear against 1118 asked.

The authored model's travel stays within 0.1 m of the plan's on three floors. On the fourth it is 1.1 m shorter,
because doors slid inside their clear spans. Every verdict on the authored model is re-derived from the authored model
itself.

## 8. Evidence: two end-to-end design audits

Twice, an architect agent designed a real building from zero with the tools as they stood. The two buildings were a
25 × 100 ft four-storey mixed-use walk-up, and then a 50 × 100 ft corner lot with a café, a shop and 12 units. Each
time the agent authored the building, checked it, revised it through the gate, and wrote down where the tools were
wrong. Both reports are kept with the project (`strata-audit/`), and each round's findings set the next round's work.

**Round 1** (Strata 1.0) found these problems:
- an unsound exit count, where a stair that discharged nowhere still counted;
- renames falsely blocked;
- discharge-door widths unchecked;
- no single-exit-space rule;
- per-occupancy limits missing;
- a bridge that dropped data.

The gate classified **1 of 5** of the architect's revisions correctly. Strata 1.1 fixed the kernel-side issues and the
gate reached **5 of 5** on the same revisions.

**Round 2** (Strata 1.1 + solver) found:
- no kernel soundness issue, with every hand-checked verdict right;
- the gate **7 of 7** on new revisions, including a narrowed discharge door and a stair quietly rerouted through a café;
- seams around the kernel, each fixed in S9:
  - the IFC bridge dropped stair widths, so no multi-storey building could pass the official route;
  - the solver's diagnostics did not scale;
  - its relaxation was too blunt;
  - there was no route from plan to model;
  - Central had no place for the gate.

The rounds also produced counterexamples now kept as tests:
- CE1: a travel bound that was not a bound;
- CE3: an octagon clearance that over-offset;
- CE4: scissor stairs counted twice;
- CE5: a column office whose certificate did not converge (120 s unconverged, now 14 s).

## 9. What a PASS means

A Strata PASS means:

- **Exits.** Every occupied room on every storey reaches the required number of exits, through rooms it may pass, and
  every counted exit discharges.
- **Distances.** Travel, common path and dead ends are within the limits for each room's occupancy and the building's
  sprinkler status.
- **Capacity.** Capacity is enough with any one exit lost.
- **Proof.** Every distance claimed has a certificate an independent program has checked.
- **Coverage.** The coverage block states what was assumed to get there.

It does not mean the building complies with the code. A PASS says nothing about:
- occupancy classification;
- fire-resistance ratings (the bridge does not yet read them);
- stair geometry (BIMCraft's own stair check covers risers and treads, and caught two real errors in round 2 that Strata
  does not evaluate);
- roof access;
- emergency escape openings;
- accessibility;
- light and ventilation;
- structure;
- anything outside Chapter 10.

The right word for a PASS is **egress-clean**, and the gate's job is narrower still: a change that makes a building less
egress-clean does not merge.

The trust boundary is equally plain:

| Part | Status |
|---|---|
| solver | heuristic; its thickness is a rule of thumb |
| native compiler and IFC bridge | translators with stated assumptions; their outputs list every name-based guess |
| clear-width check | sampling-based, exact for rectilinear rooms |
| kernel and verifier | the only parts claimed to be right, and they are checked against each other |

## 10. Limits and next work

- **Walls as cells (`building/2`).** Walls become cells of the plan graph with their own thickness, so clear widths,
  ratings and separations become kernel predicates rather than native-layer checks.
- **Prune the vendored core** of the modules the audit marked (about 60 % of the command surface: regional MEP sizing,
  rebar, steel, curtain walls, massing), using BIMCraft's own tests as the check.
- **Central heads cannot be exported from a session.** The gate runs in process, which is enough for gating, but a
  participant still cannot pull the head out as a file.
- **Verifier speed.** The Python verifier is too slow on the largest certificates (CE5 scale). A compiled verifier,
  still written apart from the kernel, is the obvious step.
- **The brief language** needs units, disjunctive topology, typical floors, frontage value and a waste objective before
  the solver's plans are ones an architect builds on.
- **Code coverage beyond egress**, each item as data plus predicates:
  - stair geometry (1011), roof access (1011.12), emergency escape openings (1031);
  - corridor ratings (1020.2);
  - the tenancy of discharge spaces (1028.2).

## Appendix A: reproducing the results

```
# kernel, verifier, oracle
. .\env.ps1 ; cargo test --release                      # 82 tests
python verify/oracle.py                                  # 16 checks

# BIMCraft + Strata
cd bim ; cargo build --release -p bimcraft-cli -p strata-bim ; cargo test --release -p strata-bim
bim/target/release/strata-bim fixtures/bim/corner4.bimc --sprinklered
STRATA_GATE=sprinklered bim/target/release/bimcraft-cli mcp      # an MCP server whose central pushes are gated

# rooms first, end to end (needs a Python with ortools)
python solver/agent_loop.py solver/briefs/walkup4_walls.json --out-dir out/w --time 240
python solver/to_bimcraft.py out/w/final.building.json out/w/final.brief.json > out/w/plan.txt
bim/target/release/bimcraft-cli run --script out/w/plan.txt --save out/w/plan.bimc
bim/target/release/strata-bim out/w/plan.bimc --sprinklered
python solver/test_agent_loop.py
```

## Appendix B: provenance of numbers

- **`data/ibc2021.json`:** numeric values checked against the IBC 2021 text on 15 December 2026, with section references.
- **Clear-width floors (1020.3, 1024.2, used by the native width check and the reviser):** 1118 mm (44 in) and 914 mm
  (36 in) under 50 occupants. These are taken from the 2021 text from memory and are marked as such in the code; check
  them before citing.
- **Timings:** one laptop (RTX 4080 laptop GPU for the local model; CP-SAT on 8 workers).
- **Audit findings:** from the architect agent's reports, reproduced with files kept beside them.
