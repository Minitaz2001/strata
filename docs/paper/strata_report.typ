// Strata technical report. Build: python build.py (Typst, figures in fig/, sources in src/).
#set document(title: "Strata: a proof-carrying merge gate for buildings", author: "Strata project")
#set page(paper: "us-letter", margin: (x: 0.95in, top: 0.9in, bottom: 0.95in),
  numbering: "1", number-align: center,
  header: context { if counter(page).get().first() > 1 [#set text(8pt, fill: luma(110)); Strata technical report TR-2026-01 #h(1fr) 15 December 2026] })
#set text(font: "New Computer Modern", size: 10pt, lang: "en")
#set par(justify: true, leading: 0.62em, first-line-indent: 0em, spacing: 0.95em)
#set heading(numbering: "1.1")
#show heading.where(level: 1): it => block(above: 1.6em, below: 0.9em, text(13pt, weight: "bold", it))
#show heading.where(level: 2): it => block(above: 1.2em, below: 0.7em, text(10.5pt, weight: "bold", it))
#show heading.where(level: 3): it => block(above: 1em, below: 0.6em, text(10pt, weight: "bold", style: "italic", it))
#set math.equation(numbering: "(1)")
#show raw: set text(font: "DejaVu Sans Mono", size: 8.3pt)
#show figure.caption: set text(8.6pt)
#show figure: set block(above: 1.2em, below: 1.2em)
#set figure(gap: 0.7em)
#let defn(title, body) = block(fill: luma(246), inset: 8pt, radius: 2pt, width: 100%, [*#title.* #body])

#align(center)[
  #v(0.3in)
  #text(19pt, weight: "bold", hyphenate: false)[Strata: a proof-carrying merge gate \ for buildings]
  #v(0.25em)
  #text(11.5pt)[Exact egress verification inside an agent-first BIM system]
  #v(1.2em)
  #text(10pt)[Strata project · Technical report TR-2026-01 · 15 December 2026]
  #v(0.3em)
  #text(9pt, fill: luma(90))[Kernel 1.1 · S9/S9.1 (BIMCraft integration) · repository commit `a7313c5`]
]
#v(1.2em)

#block(inset: (x: 0.35in))[
  #set par(justify: true)
  *Abstract.* We describe Strata, a building kernel that decides the means-of-egress provisions of IBC 2021 Chapter 10 exactly from a plan, emits certificates that an independent program verifies without trusting the kernel, and gates revisions of a building model the way continuous integration gates commits to a codebase. Geometry is decided in integer and rational arithmetic on a zero-thickness plan graph; travel distances are bracketed between a sound lower bound and an anchored upper bound and reported as three-valued verdicts (pass, fail, undecided). As of release S9 the kernel runs inside the authoring system: the BIMCraft authoring core is vendored, its models compile to the kernel's input natively, and the kernel is a stage of BIMCraft Central's commit, so concurrent agents' edits merge only when egress survives them. Upstream of authoring, a rooms-first solver (CP-SAT on a variable grid) proposes plans that the kernel judges and a deterministic reviser repairs, then hands the certified plan to BIMCraft as walls, doors and stairs. We give the formal model, the soundness argument for what a verdict means, the algorithms and their exact-arithmetic budgets, and evidence from two end-to-end design audits, including the failures that shaped the system. We are explicit about what is not checked.
]

#v(0.6em)
#figure(image("fig/corner_ext.jpg", width: 58%),
  caption: [The corner-lot building of the second design audit (four storeys, café, shop and twelve dwelling units), authored in BIMCraft and passed by the kernel through the native route. Path-traced with Jolteon from the model's own glTF export.]) <fig-corner>

#pagebreak()
#outline(indent: 1.2em, depth: 2)
#pagebreak()

= Introduction

Software teams let many people, and now many agents, change one codebase concurrently because every change passes a gate before it merges. Building information models have no equivalent. A model is edited in one authoring tool; compliance with the building code is established late, by a plan examiner reading drawings that are already out of date; and a change made afterwards, a door deleted, a stair rerouted, a door narrowed by a hardware substitution, is rarely re-measured.

Strata takes a narrow position. It does not claim automated code compliance, which depends on classifications, judgments and facts outside the model. It claims that one class of life-safety provisions, *means of egress*, is decidable from a plan, can be decided *exactly*, can be *certified* so that a third party can check the answer without trusting the program that produced it, and can therefore be re-decided on every change. That makes egress a merge gate: a change that makes a building less egress-compliant does not merge.

The contributions of this report are:

+ a representation of a building as a zero-thickness plan graph in exact integer coordinates (@sec-rep), with the cell-complex identities that the kernel checks on every compile;
+ a travel-distance model with a sound lower bound, an anchored upper bound, a clearance kernel with a proved offset bound, and certificates for the supremum over a room (@sec-travel);
+ IBC 2021 Chapter 10 egress provisions written as three-valued predicates over the plan with code values held as data (@sec-ibc);
+ a revision gate whose block rule is monotone in a verdict lattice, and its integration as a commit stage of a multi-writer authority (@sec-gate, @sec-bim);
+ a rooms-first solver whose infeasibility explanations and repairs are driven by the kernel, with a heuristic treatment of wall thickness and a handoff to an authoring system (@sec-solver, @sec-handoff);
+ an evaluation by two end-to-end design audits and the parity, timing and gate results that followed (@sec-eval).

= System overview <sec-overview>

#figure(
  table(columns: (1.25fr, 1.55fr, 2.6fr), stroke: none, align: (left, left, left),
    table.hline(),
    [*Layer*], [*Implementation*], [*Role and trust*],
    table.hline(stroke: 0.4pt),
    [Kernel (`src/`)], [Rust; `serde_json` is its only dependency; native and WASM], [The judge. Exact arithmetic; three-valued verdicts; certificates.],
    [Verifier (`verify/`)], [Python, written apart from the kernel], [Checks certificates and verdicts against the raw input without importing the kernel.],
    [BIMCraft (`bim/`)], [Rust, vendored at upstream `59b9c9b`], [Authoring, drawings, IFC/BCF, the MCP agent surface, Central. Untrusted for verdicts.],
    [Native compiler (`bim/crates/strata-bim`)], [Rust], [BIMCraft model to `building/1`; clear widths; the commit gate. Its assumptions are written into its output.],
    [IFC bridge (`tools/`)], [Python, IfcOpenShell, Shapely], [Models from other tools; the same output schema.],
    [Solver (`solver/`)], [Python, OR-Tools CP-SAT], [Proposes plans. Never trusted: the kernel judges what it proposes.],
    table.hline(),
  ),
  caption: [Layers and their trust. Nothing upstream of the kernel needs to be correct for a verdict to mean what it says.]) <tab-layers>

The organising rule is that every translator produces a `building/1` document, and the kernel's verdict on that document is the only verdict. A translator that guesses (a room's role from its name, a stair's width from the flight standing in the enclosure) records the guess in its output, so a reader can see what a PASS was about. The solver may be heuristic and the compilers may assume; neither can make the kernel say PASS about a building that fails.

= Representation <sec-rep>

== The plan graph

#defn("Definition 1 (building/1)")[A building is a sequence of storeys $S_1, dots, S_m$ with elevations $z_k$ and heights $h_k$. Each storey is a finite set of *rooms* $R$, each a polygon with holes whose vertices are shared integer points $V subset bb(Z)^2$ in millimetres. The rooms of a storey have pairwise disjoint interiors; two rooms are *adjacent* when their boundaries share a segment of positive length. A *door* is a segment $[a, b]$ of a shared boundary (or of a room's exterior boundary, then joining the room to the outside $O$). A *virtual* boundary joins two adjacent rooms with no wall between them. A *stair* joins an exit enclosure on storey $k$ to one on storey $k+1$.]

Walls have zero thickness: two rooms meet on their common edge. This is a deliberate choice. Egress is measured along routes through rooms and doors, and the geometry that decides it is which rooms touch where and through which openings. Wall thickness enters in two places only: as *clearance* from obstructions, handled by the clearance kernel of @sec-kernel, and as the *clear width* of corridors and passageways, which the layer that knows the walls measures (@sec-widths).

Rooms carry egress tags: `exit_enclosure`, `exit_passageway`, `exit_discharge_area`, `corridor`; `occupancy` (the IBC group), `tenancy` and `occupiable`; and a load factor $f_R$ in m² per occupant. Doors carry a clear width $w_d$ and an `exit` tag. @fig-stack shows the four-storey walk-up of @sec-eval as the kernel sees it.

#figure(image("fig/stack.jpg", width: 96%),
  caption: [The walk-up's `building/1`, exploded by storey. Each slab is one room, inset 40 mm so that the seams of the zero-thickness graph show; colour is egress role (orange: exit enclosure; amber: exit passageway; pale yellow: corridor; red-brown: retail; blue and green: the two dwelling units of each upper storey; grey: leftover). Dark bars are doors; the diagonal members are the `stairs` joining stacked enclosures. Built from the certified plan with Sculta and path-traced with Jolteon.]) <fig-stack>

== Exactness and the cell complex

The kernel builds three structures from a `building/1` and cross-checks them by exact equalities. Let $C_2$ be the free abelian group on room faces, $C_1$ on edges and $C_0$ on vertices of the storey arrangement, with boundary maps $partial_2: C_2 -> C_1$ and $partial_1: C_1 -> C_0$ (matrices $B_2$, $B_1$), and $B_3$ the incidence of storeys to faces through slabs. The kernel requires

$ B_1 B_2 = 0, quad B_2 B_3 = 0, quad A_"overlay" = A_"2LSB" = sum_(R) A(R), $ <eq-complex>

where the areas are those of the planar overlay, of a two-level slab decomposition, and of the rooms themselves, compared as exact rationals. A failure is an input error, not a warning: a model that does not tile its storeys is not a building the kernel will judge.

*Arithmetic budget.* All topology, visibility and gate decisions are made in integer or rational arithmetic. Egress works in doubled millimetres so that every point the visibility test evaluates is a vertex, an input endpoint, or the midpoint of two lattice points consecutive along a segment, i.e. a *half-lattice point* $M$ with $2M in bb(Z)^2$. With $|x| < 2^22$ for ring and query coordinates, doubled values are below $2^23$, cross products of doubled points below $2^48$, direction vectors below $2^48$ and their crosses with edge vectors below $2^72$, all within `i128`. A `BigRat` reference implementation is kept and differentially tested against the integer one. Floating point appears only in reported convenience values (metres), with an explicit rounding bound `eps_bound_m`.

= Travel <sec-travel>

== True travel and two bounds

Let $R$ be a room and $F subset R$ its walkable region. For a point $x in F$, true exit-access travel is

$ d(x) = inf { ell(gamma) : gamma "a path in" F "from" x "to an exit" }, $ <eq-true>

taken over paths through rooms the occupant may legally traverse (its own tenancy and common rooms, IBC 1016.2), and the room's travel is $T(R) = sup_(x in F) d(x)$. The kernel never computes $d$ directly; it brackets it.

*The anchored model (upper bound).* Plan examiners measure through door openings. The kernel builds a graph $G$ whose nodes are door midpoints, points of a 500 mm anchor lattice on virtual boundaries, stair entries and exits, with edges between mutually visible nodes weighted by exact Euclidean length brackets $[w_l, w_h]$. With $D(v)$ the shortest-path distance from node $v$ to an exit in $G$,

$ d_A (x) = min_(v in G, "vis"(x, v)) ( abs(x - v) + D(v) ) >= d(x), $ <eq-anchored>

because every term is the length of a real path. The reported travel is $T_A (R) = sup_(x in F) d_A (x)$.

*The sound lower bound.* The anchored model fixes where a route crosses a door, so it over-estimates. A relaxation can only shorten paths: cut every portal into $k$ equal pieces of length at most $p = 50$ mm; any path out of a room crosses one of its pieces or takes a stair, and the leg inside a room is at least the straight-line distance between the pieces it joins. A Dijkstra pass over pieces and stair entries from the exit pieces gives $"lb"(E)$ for every element $E$, and for $x in R$

$ "lb"(x) = min_(E subset partial R) ( abs(x - E) + "lb"(E) ) <= d(x) $ <eq-lb>

for every clearance, since paths in the cleared region are paths in $R$. It is tight for convex rooms up to the pitch and conservative (straight lines through walls) otherwise. This bound was added after the first audit's counterexample CE1, in which the kernel had reported a definite travel failure computed from the anchored model, which is an upper bound and cannot prove a failure.

*Verdicts.* With $L_"pass"$ and $L_"fail"$ the applicable limits (equal when the sprinkler status is known; the unsprinklered and the sprinklered limit respectively when it is not),

$ V(R) = cases(
  "pass" & "if" T_A (R) <= L_"pass",
  "fail" & "if" sup_x "lb"(x) > L_"fail",
  "undecided" & "otherwise",
) $ <eq-verdict>

with a margin of `eps_bound_m` around each comparison. A model without a sprinkler status therefore passes only within the smaller limit and fails only beyond the larger one. Limits come per room from the data table of @sec-ibc by the room's occupancy group.

== Clearance <sec-kernel>

With a clearance $c > 0$ a body of radius $c$ must keep away from every obstruction. The walkable region becomes the erosion $F_c = R minus.o K_c$, computed as $R$ minus the union of the open Minkowski sums $"int"(e plus.o K_c)$ of every boundary edge $e$ with a convex kernel $K_c$. A circle is not polygonal; the kernel uses a regular $n$-gon circumscribing the disk of radius $c$, whose edges are at distance exactly $c$ and whose vertices are at

$ r_n = c / cos(pi / n). $ <eq-ngon>

Wall offsets therefore lie in $[c, r_n]$. Through release L0.8 the kernel used $n = 8$, so $r_8 = 1.0824 c$: at $c = 305$ mm a 650 mm corridor pinched shut at a 22.6° heading (audit CE3). Release L0.9 uses $n = 16$ with vertices at $11.25° + 22.5° k$, so axis-aligned walls offset by exactly $c$ and every offset lies in $[c, 1.0196 c]$. The construction is exact: the irrational constants are replaced by ceilinged rationals, every edge line is checked to stay at distance $>= c$ from the centre by the integer test $(a times b)^2 >= c^2 abs(b - a)^2$, and the ring is bumped outward until it does. The verifier mirrors the construction bit for bit.

#figure(image("fig/kernels.png", width: 78%),
  caption: [Clearance kernels against the disk of radius $c$ (blue). The circumscribing octagon over-offsets by up to 8.2%; the 16-gon by at most 1.96%.]) <fig-kernels>

== Certificates for the supremum

A travel verdict is a statement about a supremum over a continuum of points. The kernel proves it with a *cover*: a set of triangles $T_1, dots, T_N$ with

$ partial ( sum_i T_i ) = partial F_c $ <eq-cover>

as integral 1-chains, every $T_i$ strictly counter-clockwise, inside $R$ and disjoint from every open obstacle $"int"(e plus.o K_c)$. Equality of boundaries excludes overlaps, gaps and spill-over at once, including across T-junctions and at rational vertices of $F_c$. For each leaf the certificate gives an upper bound $U(T_i)$ on $d_A$ over the leaf, and the claim is $u = max_i U(T_i)$; a branch-and-bound refines the cover until the bracket $[ell, u]$ at the worst point is within tolerance.

*Cone bound.* If a graph node $w$ sees every vertex of a leaf $T$ inside $F_c$ and no boundary or obstacle vertex lies strictly inside a fan triangle $(w, t_i, t_j)$, then $"conv"(w, T) subset F_c$, every $x in T$ reaches $w$ in a straight line, and $x |-> abs(x - w)$ is convex, so

$ sup_(x in T) ( D(w) + abs(x - w) ) = max_(t in "vert"(T)) ( D(w) + abs(t - w) ). $ <eq-cone>

This closes leaves that bisection alone would refine indefinitely; on the column office of audit CE5 the certificate went from unconverged after 120 s to converged in 14 s. The verifier re-checks the fan condition.

*Dual potentials.* The graph part of a certificate carries integer potentials $pi$ with $pi("exit") = 0$ and $abs(pi(u) - pi(v)) <= w_l (u, v)$ on every edge, which make $pi(v)$ a lower bound on the graph distance, together with primal witness paths whose lengths are upper bounds. A claim is accepted when the two meet within resolution (0.5 µm).

#figure(image("fig/certificate.png", width: 70%),
  caption: [A building-egress certificate on the walk-up's ground floor. The rear shop's walkable region $F_0$ is covered by 29 leaves, each coloured by the certified upper bound at its vertices; the worst point (star) is bracketed to $[25.5558, 25.5559]$ m, and the witness path runs through the passageway door and down the exit passageway to the street. This is the distance to the public way; IBC exit-access travel for the same room ends at the passageway door and is shorter. Drawn from the certificate JSON.]) <fig-cert>

== What the independent verifier checks

`verify/check_certificate.py` re-derives every claim without importing the kernel: integer and range guards on every field; exact Euclidean brackets on every visibility, throat, exit and stair edge; validity of every visibility edge inside $F_c$; dual feasibility and the witness DAG; and for each room's cover, @eq-cover, orientation and obstacle disjointness, total $F_c$ area against the exact arrangement area (no dropped components), and the cone conditions. With `--input` it also re-parses the raw `building/1`: every room outline in the certificate must match the input, every throat and exit anchor must lie on an input door or virtual boundary at least $2c$ wide (no forged shortcut doors), and every IBC verdict is recomputed from the input and the certificates by a separate implementation of the predicate rules (`verify/ibc_rules.py`). `verify/oracle.py` runs sixteen adversarial checks against both programs, including tampered lower-bound claims and forged overlap chains.

= IBC Chapter 10 as predicates <sec-ibc>

== Code values as data

The kernel holds no code value in code. `data/ibc2021.json` holds numeric table values with their sections and a status; every row used for a verdict was compared with the published 2021 text on 15 December 2026. @tab-data lists what the predicates read. No code text is stored, only numbers and section references.

#figure(
  table(columns: (1.1fr, 4fr, 0.8fr), stroke: none, align: (left, left, left),
    table.hline(),
    [*Source*], [*Values used*], [*Status*],
    table.hline(stroke: 0.4pt),
    [Table 1017.2], [Exit-access travel limit by group, unsprinklered / sprinklered: e.g. A, E, F-1, M, R-1–R-4, S-1: 60 960 / 76 200 mm; B: 60 960 / 91 440 mm; F-2, S-2, U: 91 440 / 121 920 mm; several H and I groups sprinklered only], [checked],
    [Table 1006.3.3], [Exits required by storey occupant load: 2 up to 500, 3 up to 1000, 4 above], [checked],
    [Table 1006.2.1], [Single-exit spaces: maximum occupant load (49 for A, B, E, F, M) and common path by group and sprinkler status], [checked],
    [Table 1006.3.4(1)], [Single-exit R-2 stories: at most the third story, 4 dwelling units, 38 100 mm travel, sprinklered], [checked],
    [Table 1006.3.4(2)], [Single-exit stories, other groups, by story and group], [checked],
    [1020.5], [Dead ends: 6096 mm; 15 240 mm sprinklered for listed groups], [base checked],
    [1028.2 Exc. 1–2], [At most $1/2$ of required exits may discharge through the level of exit discharge], [checked],
    [1005.3.1 / .2], [Capacity: 7620 µm per occupant on stairways, 5080 µm on other components], [checked],
    [1010.1.1], [Door clear width at least 813 mm], [checked],
    table.hline(),
  ),
  caption: [Values the egress predicates read from `data/ibc2021.json`.]) <tab-data>

== The predicates

Let a storey have rooms $cal(R)$, exits $cal(E)$ and occupant load

$ L = sum_(R in cal(R)) ceil(A(R) / f_R), $ <eq-load>

with $A(R)$ the room's area (rounded up per room, which is conservative). Each predicate is three-valued; the most important are:

*Exits per storey.* $abs(cal(E)_"counted") >= n(L)$ with $n$ from Table 1006.3.3, or 1 when the storey qualifies as a single-exit story under Table 1006.3.4. An exterior door no one marked as an exit is a *possible* exit: it can make a verdict undecided, never pass.

*Discharge.* A stack of exit enclosures counts as an exit only if it discharges (@fig-discharge). Each stack is classified by how it reaches the level of exit discharge: `direct` (to a public way), `exception_asserted` (through a space the model declares a discharge area), `exception` (through the level of exit discharge), `untyped` (an unmarked exterior door) or `none`. With $n$ required exits and $e$ of them in the exception class, IBC 1028.2 permits $e <= n/2$; the kernel passes only if $e <= floor(n/2)$ and fails only if $e > ceil(n/2)$, so an odd count at the boundary is undecided rather than guessed.

#figure(image("fig/discharge.png", width: 92%),
  caption: [Discharge classes of a stair stack. A stair that discharges nowhere is not an exit; before discharge was modelled, a building passed with such a stair (audit round 1, issue 1).]) <fig-discharge>

*Capacity.* An exit's capacity in occupants is the least over its components,

$ C_e = min( w_"stair" / 7.62, sum_(d in "doors"(e)) w_d / 5.08, sum_(d in "discharge"(e)) w_d / 5.08 ), $ <eq-cap>

with widths in mm (stair widths only when every flight of the stack has one; otherwise capacity is undecided above the first storey). The storey passes when $sum_e C_e >= L$ and, where two or more exits are required, when losing the largest exit leaves half the requirement (1005.5):

$ 2 ( sum_e C_e - max_e C_e ) >= L. $ <eq-loss>

A door without a declared clear width uses its span as an upper bound, so it can fail a storey but never pass one.

*Remoteness.* With exits' separation $s$ and the diagonal $D$ of the area served, 1007.1.1 requires $s >= D / k$ ($k = 2$, or 3 sprinklered); compared exactly as $k^2 s^2 >= D^2$ on integers.

*Travel, common path, dead ends* use @eq-verdict with their limits; *tenancy* (1016.2) restricts every route to the room's own tenancy and untagged common rooms; *single-exit spaces* (1006.2.1) admit one exit when the room's occupant load and common path are within Table 1006.2.1.

Every output carries a coverage block listing what was evaluated, what was not (classification, sprinkler requirements, stair geometry, accessibility and others) and every assumption (sprinkler status, exterior doors assumed to be exits, rooms without a load factor). A PASS is never reported without its coverage.

= The revision gate <sec-gate>

Verdicts form a chain $"pass" < "undecided" < "fail"$, with "not evaluated" below pass. For revisions $A -> B$ with storey predicates $p$,

$ "block"(A, B) <=> exists p : V_A (p) <= "pass" and V_B (p) > "pass" quad or quad exists R : "exits"_B (R) < min("exits"_A (R), n) $ <eq-gate>

The second disjunct is `LOST_EXIT`: a room whose number of accessible distinct exits drops below its storey's requirement, or to zero. A predicate that fails in both revisions is reported as pre-existing, not as a block: the gate judges the change, not the building's history. Geometric changes are compared on canonical maximal collinear intervals, so splitting a wall at a new T-junction is a no-op and renames are advisory. Identity is the authoring tool's IFC GlobalId, the same on both compile routes; before this was fixed, renaming a room was a structural change and the first audit's gate blocked it (`HOST_CHANGED`).

= BIMCraft inside Strata <sec-bim>

== Native compilation

BIMCraft (MIT or Apache-2.0) is vendored with its licences; every change to a vendored file is listed in `bim/VENDOR.md`. The crate `strata-bim` compiles a BIMCraft model $M$ to `building/1` without IFC:

+ BIMCraft already bounds rooms on wall centre lines; take those lines $cal(L)_k$ for each level $k$.
+ For each door with insertion point $o$, unit wall direction $u$ and width $w$, its jambs on the centre line are $a = o - (w/2) u$ and $b = o + (w/2) u$; split every line of $cal(L)_k$ at every jamb within 1 mm of it.
+ Polygonize with BIMCraft's face finder; keep bounded faces of area at least 0.25 m².
+ Round once to integer millimetres, on shared vertices.
+ Insert into each loop every rounded vertex of the storey lying strictly inside one of its edges (exact integer collinearity), so neighbours share T-junctions and door ends; remove doubled-back spikes; name pinched faces.
+ Assign each face the BIMCraft room whose point it contains; read roles, occupancy, tenancy, load factor and occupiability from parameters, and flight widths from the stair standing in the lower enclosure.

Ids are the GlobalIds BIMCraft writes to IFC. @tab-parity compares the two routes on the 82-room corner building.

#figure(
  table(columns: (1fr, auto, auto), stroke: none, align: (left, center, center),
    table.hline(),
    [], [*IFC route*], [*Native route*],
    table.hline(stroke: 0.4pt),
    [Rooms / doors], [82 / 69], [82 / 69, same ids],
    [L1 travel / common path], [16.92 / 16.92 m], [identical],
    [L2–L4 travel / common path], [21.06 / 12.89 m], [identical],
    [Occupant load L1 / L2–L4], [80 / 22], [identical],
    [Stair clear widths], [1118 mm (after S9 fix)], [1118 mm],
    [Verdict (sprinklered)], [PASS], [PASS],
    [Architect's seven revisions], [7 / 7], [7 / 7, same codes],
    [Time], [29 s with certificates], [0.6 s without],
    table.hline(),
  ),
  caption: [Parity of the IFC and native routes on the second audit's corner building.]) <tab-parity>

#figure(grid(columns: 2, gutter: 6pt,
    image("fig/walkup_cut.jpg", width: 100%), image("fig/corner_cut.jpg", width: 100%)),
  caption: [The two authored BIMCraft models cut 1.4 m above their second floor: left, the walk-up generated from the solver's certified plan (§8), with the corridor along the party wall and both stair enclosures; right, the architect's corner building with its L-shaped corridor. Cut with Sculta (voxel remesh to a watertight solid at 5 cm, then an exact plane bisection) and path-traced with Jolteon.]) <fig-cuts>

== Clear widths <sec-widths>

The kernel cannot see corridor widths; BIMCraft bounds the same room at its finish faces. For that region $R_f$ the native layer computes the narrowest clear dimension

$ w(R_f) = min_(p in S inter R_f) min( h(p), v(p) ), $ <eq-width>

where $S$ is a 50 mm sample lattice and $h(p)$, $v(p)$ are the lengths of the horizontal and vertical runs of $R_f$ through $p$. For rectilinear regions this is exact to the sampling pitch; otherwise it is an upper bound. The requirement is $w(R_f) >= 1118$ mm, or 914 mm where the storey's occupant load is under 50 (1020.3 corridors, 1024.2 exit passageways). These two values are taken from the 2021 text from memory, are marked so in the code, and should be checked before citing. A width that regresses blocks the gate as `EGRESS_WIDTH`.

#figure(image("fig/width.png", width: 88%),
  caption: [The walk-up's ground-floor exit passageway: centre-line rectangle from the plan (dashed) and finish-face region (filled), 1147 mm clear.]) <fig-width>

== The gate on Central's commit

Central accepts a batch $beta$ submitted against base version $b$ by replaying it on a scratch copy of its head $M$, reading the GUIDs it touched, and refusing it if a batch accepted after $b$ touched the same elements; then it runs BIMCraft's own `Model::check`. S9 adds one stage, a process-wide gate $G$ registered by any application that links Strata (`STRATA_GATE=sprinklered` in the CLI and MCP server):

$ "accept"(beta) <=> not "conflict"(beta) and "check"(M') and G(M, M'), quad G(M, M') <=> not "block"(kappa(M), kappa(M')) and not "narrowed"(M, M'), $ <eq-commit>

where $M' = beta(M)$, $kappa$ is native compilation followed by the kernel, and "narrowed" is a width regression. A head the kernel cannot check holds no proof to lose and admits changes; a change that makes a checkable head uncheckable is refused. @fig-central shows the integration test.

#figure(image("fig/central.png", width: 96%),
  caption: [Four agents against one Central with the gate registered. Bob's batch is rebased over Alice's version before the gate refuses it; the head never moves for a refused batch. The sequence runs in about two seconds.]) <fig-central>

= Rooms first: the solver <sec-solver>

== Formulation

A brief gives a lot, storeys and rooms (area range, least side, daylight edges, zones, pins, stacks, egress tags), links (a door or open boundary between two rooms) and exterior exits. The solver is CP-SAT on a *variable grid*. For each storey there are cut lines

$ 0 = X_0 <= X_1 <= dots <= X_K = W, quad 0 = Y_0 <= dots <= Y_M = H $ <eq-grid>

and each room $r$ chooses column and row indices $c_l^r < c_r^r$, $r_l^r < r_r^r$ (fillers may be empty), with $x_0^r = X[c_l^r]$ and so on through element constraints. A cell $(i, j)$ belongs to room $r$ iff $c_l^r <= i < c_r^r$ and $r_l^r <= j < r_r^r$, and the lot is tiled when

$ sum_r [ (i, j) in r ] = 1 quad forall (i, j), $ <eq-tile>

with the area $a^r = w^r h^r$ linked by a multiplication constraint. An earlier formulation with free rectangles and NoOverlap2D found nothing in 300 s on a walk-up floor.

Every requirement $q$ is an assumption literal $lambda_q$ with metadata (kind, room, text); its constraints hold only if $lambda_q$. A link with a door of width $w$ requires a shared edge of length at least $w + 2j + t$ (jambs $j$, interior wall $t$); daylight requires contact of 1.5 m with a lit lot edge; stacks equate rectangles across storeys.

== Explaining infeasibility

When the solver proves infeasibility under all assumptions, a *minimal unsatisfiable subset* (MUS) of the literals names a conflict in the brief's own terms. Strata computes it from CP-SAT's sufficient assumptions by adaptive chunked deletion on one model with swapped assumptions, testing lower-priority requirements first within a time budget; the set is always a real conflict and is labelled proved minimal or not, with untested requirements named.

The second audit showed MUS alone does not scale past about twenty rooms per storey (unproved lists of 50–96 items). Three mechanisms now run first. *Storey localisation*: if one storey is infeasible alone, its conflict lives there. *Capacity before requirements*: leftover rectangles are not requirements and no MUS can name them, so if more of them make the storey feasible the loop adds them. *Category probe*: for each requirement kind $kappa$ in an unproved conflict, test feasibility with all literals of kind $kappa$ released; the kinds that alone restore feasibility narrow the repair.

== The reviser

The deterministic reviser relaxes, in one step, every relaxable item of the lowest-priority category in the conflict (zones 1, areas 3, least sides 4, daylight 6; links, exits, pins, stacks and filling the lot are locked), only toward bounds the author wrote. Two rules come from failures:

- *A relaxation reaches every copy of a decision*: stacked rooms, and typical-floor twins (the same id after the storey prefix, holding the same value). On the walk-up this turned four iterations and 640 s into two iterations and 368 s (@fig-loops).
- *Egress width floors are never traded*: a corridor is never relaxed below 914 mm clear and an exit passageway below 1118 mm. A run before this rule passed by narrowing the passageway to 840 mm; the kernel did not object because it does not judge that width. A width the judge cannot see is a width the proposer may not spend.

== The kernel in the loop

A travel failure becomes a *model cut*: the kernel's anchored rule written as constraints on rectangles. For a failing room, on every edge both corners must reach an exit enclosure within $L$ by one route $rho$ of door midpoints through the room's own tenancy and common rooms,

$ sum_(i) ell_i <= L, quad ell_i^2 >= (Delta x_i)^2 + (Delta y_i)^2, $ <eq-cut>

with integer leg variables $ell_i$. On rectangular rooms the cut is sufficient for the kernel's predicate, so one cut usually ends the problem: on the synthetic travel brief the loop went from seven iterations with heuristic tightening to two. Non-geometric failures stop the loop with the kernel's reason.

#figure(image("fig/loops.png", width: 100%),
  caption: [Agent-loop wall clock per run, from the runs' traces. S7's model cut and S9.1's typical-floor twins each removed iterations that the reviser previously spent moving a problem rather than solving it.]) <fig-loops>

== Wall thickness, heuristically

The plan stays on centre lines (the lot is the exterior walls' centre-line box), but what must fit *between* walls is sized with them. With interior wall thickness $t$ and the wall on each lot edge $t_e$ (party or exterior), a room's width obeys

$ w^r >= s^r + t + sum_(e in {"W", "E"}) [ x_e^r "on the lot edge" ] dot (t_e - t) / 2, $ <eq-thick>

and likewise in $y$, where $s^r$ is the clear least side. The edge term was added after the native width check found a passageway 1045 mm clear where 1118 was asked: a side on the lot line loses half a 300 mm party wall, not half an interior one. It now comes out at 1147 mm.

#figure(image("fig/plan.png", width: 88%),
  caption: [The certified walk-up plan, by storey. Dashed lines are the variable grid's cut lines; dark bars are doors, green bars exits to the street.]) <fig-plan>

= From plan to model <sec-handoff>

`solver/to_bimcraft.py` writes a BIMCraft script from a certified plan. Wall runs are typed by the rooms on their two sides (exterior, or party on the brief's party edges; shaft around enclosures; demising between tenancies or occupancies; partition otherwise). Rooms joined by open boundaries become one room. A door asked for at centre $q$ on an edge $[l, h]$ whose ends lose $c_l$ and $c_h$ to abutting walls is placed at

$ q' = "clamp"(q, l + c_l + j + w/2, h - c_h - j - w/2), $ <eq-slot>

or named and omitted when $h - c_h - l - c_l - 2j < w$; it is never moved off its edge. Doors swing in the direction of egress; windows go on lit edges between occupied intervals; each exit enclosure gets a switchback at the brief's stair width.

The four geometry functions of the handoff (wall runs, door slots, window slots, open-link groups) were written by a local 3-billion-parameter model (Nanbeige 4.3, four parallel slots on one 12 GB GPU) from written specifications and graded on hidden tests: 17 of 17 test blocks on the first wave, in 19–36 s per function, with GPU memory released afterwards (peak 8.0 GiB, then 0.19 GiB).

= Evaluation <sec-eval>

== Two design audits

Twice, an architect agent designed a real building from zero with the tools as they stood, checked it, revised it through the gate, and reported where the tools were wrong.

*Round 1* (kernel 1.0; a 25 × 100 ft four-storey mixed-use walk-up). Found: an unsound exit count (a stair discharging nowhere still counted), renames falsely blocked, discharge-door widths unchecked, no single-exit-space rule, per-occupancy limits missing, a bridge that dropped data. The gate classified 1 of 5 of the architect's revisions correctly; kernel 1.1 fixed the kernel-side issues and the gate reached 5 of 5 on the same revisions.

*Round 2* (kernel 1.1 + solver; a 50 × 100 ft corner lot with a café, a shop and twelve units). Found no kernel soundness issue; every hand-checked verdict was right; the gate classified 7 of 7 new revisions correctly, including a discharge door narrowed below 813 mm and a stair quietly rerouted through the café. It found the seams that S9 fixed: the IFC bridge dropped stair widths (no multi-storey building could pass the official route), the solver's explanations did not scale and its relaxation was too blunt, there was no route from plan to model, and Central had no place for the gate.

Counterexamples from the rounds are kept as tests: CE1 (a travel "bound" that was not one), CE3 (octagon over-offset), CE4 (scissor stairs counted twice), CE5 (a certificate that did not converge).

== Results

#figure(
  table(columns: (1fr, auto, auto), stroke: none, align: (left, left, right),
    table.hline(),
    [*Brief*], [*Result*], [*Time*],
    table.hline(stroke: 0.4pt),
    [`loop_A`: one floor, daylight conflict], [PASS certified, 7 iterations], [257 s],
    [`loop_T`: one floor, 16 m travel limit (S7)], [PASS certified, 2 iterations], [125 s],
    [`walkup4`: 4 storeys, zero thickness (S8)], [PASS certified, 1 iteration], [276 s],
    [`walkup4_walls` (S9.1)], [PASS certified, 2 iterations; BIMCraft model; native PASS], [368 s],
    [corner building (audit 2, run 4)], [PASS certified, 1 iteration], [346 s],
    table.hline(),
  ),
  caption: [Agent-loop results. In every certified pass the independent travel oracle agreed with the kernel to 0.0 mm.]) <tab-results>

The walk-up went the whole way: brief, certified plan, BIMCraft model, native PASS on all four storeys with every door placed and the exit passageway 1147 mm clear. The authored model's travel stays within 0.1 m of the plan's on three storeys and is 1.1 m shorter on the fourth, where doors slid inside their clear spans; every verdict on the authored model is re-derived from the authored model.

Test suites at the time of writing: kernel 82 / 82, `strata-bim` 2 / 2, BIMCraft CLI 40 / 40, reviser 8 / 8, oracle 16 / 16.

== Plan quality

The solver is an assistant to a parti, not a plan generator. On the corner building the architect kept three of four unit layouts (one with a move they said they would not have found) and rejected the rest: 16–17% of each floor left as voids, service rooms on the best frontage, a 3.4 × 9.9 m living room. The brief language cannot yet say *unit*, *frontage value*, *typical floor* or "a bedroom off the hall *or* the living room".

= What a PASS means

A PASS means that every occupied room on every storey reaches the required number of exits through rooms it may pass, every counted exit discharges, travel, common path and dead ends are within the limits for each room's occupancy and the building's sprinkler status, capacity suffices with any one exit lost, every distance claimed carries a certificate that an independent program has checked, and the coverage block states what was assumed.

It does not mean the building complies with the code. It says nothing about occupancy classification, fire-resistance ratings, stair geometry (BIMCraft's own stair check covers risers and treads, and found two real errors in round 2 that Strata does not evaluate), roof access, emergency escape openings, accessibility, light and ventilation, structure, or anything outside Chapter 10. The right word is *egress-clean*, and the gate's job is narrower still: a change that makes a building less egress-clean does not merge.

The trust boundary: the solver is heuristic; the compilers are translators with stated assumptions; the clear-width check samples and is exact for rectilinear rooms; the kernel and the verifier are the only parts claimed to be right, and they are checked against each other.

= Limitations and next work

- *Walls as cells* (`building/2`), so that clear widths, ratings and separations become kernel predicates rather than native-layer checks.
- *Pruning the vendored core* of modules no egress or authoring path uses (about 60% of BIMCraft's command surface), with its own tests as the check.
- *Central heads cannot be exported from a session*; gating works in process, but a participant cannot pull the head out as a file.
- *A compiled verifier*, still written apart from the kernel: the Python verifier is too slow on the largest certificates.
- *The brief language* needs units, disjunctive topology, typical floors, frontage value and a waste objective.
- *Coverage beyond egress*: stair geometry (1011), roof access (1011.12), emergency escape openings (1031), corridor ratings (1020.2), tenancy of discharge spaces (1028.2).

#pagebreak()
#heading(numbering: none)[Appendix A. Reproduction]

```
# kernel, verifier, oracle (PowerShell: . .\env.ps1 first)
cargo test --release                                  # 82 tests
python verify/oracle.py                               # 16 checks

# BIMCraft + Strata
cd bim; cargo build --release -p bimcraft-cli -p strata-bim; cargo test --release -p strata-bim
bim/target/release/strata-bim fixtures/bim/corner4.bimc --sprinklered
STRATA_GATE=sprinklered bim/target/release/bimcraft-cli mcp      # central pushes gated

# rooms first, end to end (a Python with ortools)
python solver/agent_loop.py solver/briefs/walkup4_walls.json --out-dir out/w --time 240
python solver/to_bimcraft.py out/w/final.building.json out/w/final.brief.json > out/w/plan.txt
bim/target/release/bimcraft-cli run --script out/w/plan.txt --save out/w/plan.bimc
bim/target/release/strata-bim out/w/plan.bimc --sprinklered
```

#heading(numbering: none)[Appendix B. Provenance of figures and numbers]

Renders (@fig-corner, @fig-stack, @fig-cuts) are of the project's own models. @fig-stack was built with Sculta from the certified plan's `building/1`; the cuts were made with Sculta (voxel remesh at 5 cm to one watertight solid, then exact plane bisection, since the authoring export is a set of overlapping element meshes that a boolean cannot cut exactly); all three were path-traced with Jolteon (OpenPBR, AgX tone mapping, 96 samples per pixel) and passed Jolteon's strict render oracle (exposure, visibility, convergence). Data figures are drawn by `docs/paper/src/figures.py` from the kernel's outputs, the certificate JSON and the agent-loop traces; no geometry is hand-entered. Code values: `data/ibc2021.json`, checked against the IBC 2021 text on 15 December 2026, except the clear-width floors of @sec-widths, which are from memory. Timings: one laptop (CP-SAT on 8 workers; CPU path tracing; the local model on an RTX 4080 laptop GPU).
