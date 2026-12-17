> Historical L0.2 notes from the earlier prism studio (its files are not in this repository). The current studio is [`studio/Strata-Studio.html`](../studio/Strata-Studio.html); see the README and [`ARCHITECTURE.md`](ARCHITECTURE.md).

# Strata L0.2 / section studio

*(Archived L0.2 notes; the current browser studio is [`studio/Strata-Studio.html`](../studio/Strata-Studio.html) and the prism backend lives in [`src/prism.rs`](../src/prism.rs).)*

## Try the counterexample

Open Split studio. Hide the roof and separate the rooms. The orange passage follows a diagonal wall. Its support is split at a collinear vertex. Merge support and split it again. The passage changes from two fragments to one and back while its identity, area and connected rooms stay fixed. Rotate the wall with Partition offset. Test third room makes the upper half of the passage touch a different room. The compiler rejects that edit, identifies the first conflicting point and retains the previous model.

Select Esplanades / 17.65 m. Red polygons are the 13 excluded rooms in a 60-outline input. Retry full input to see the original conflict. Try 1 mm junction repair to recompile all 60. Expand the list of insertions. Undo restores the excluded preview. Try Medical clinic / 4.57 m for a case that still fails. Source lets you load an exported JSON, revise the loops and recompile. Export complex downloads both source and computed sparse operators. Model changes are in memory only. Switching models clears edits. WebGL2 and WebAssembly are required.

*(Esplanades inspection figure from the archived L0.2 studio build.)*

## What changed

The earlier cell lab uses axis-aligned boxes and a coordinate product grid. This second backend uses integer polygon loops and a common affine roof per assembly. A concave room needs one volume cell. Every matching wall segment is used by both incident rooms with opposite orientation. There is no distant grid cut when a corner is inserted. The implementation still rebuilds the whole input.

The compiler rejects proper crossings, repeated vertices, self-contact, same-side double uses, interior overlap, collapsed loops, nonpositive clearance, unsupported aperture spans, overlapping apertures and changed hosts. Edge and vertex contact are distinguished. A T-junction nodes an existing edge wherever a room vertex lies on it. Boundary matrices B1, B2 and B3 are assembled from oriented loops and vertical segments. Both successive products must vanish. Door intervals are traced across the ordered wall fragments on their declared supporting line. Width and height define the tagged area. The door is an annotation on the wall, with no cutout in the solid shell. Changing the wall endpoints in arbitrary JSON does not move a door automatically. The demonstration slider updates the dependent anchors before Rust validates them.

## Measured reconstruction

Five pilot indexes contain 682 space records across 20 elevation groups. Two clinic sections with multiple loops are outside this backend. The remaining 680 single-loop sections all compile as individual prisms. This says nothing about whether they fit together.

| Assembly test | Outcome |
|---|---|
| Strict assembly of eligible loops | 13 of 20 groups accepted, 7 rejected |
| Conflicting pairs via independent polygon intersection | 64 pairs in 7 groups |
| Initial partial views | 62 outlines set aside by a greedy conflict cover |
| Retry all eligible loops with a 1 mm bound, only on rejected groups | 6 more groups accepted |
| Final audited combination | 679 of 680 eligible loops in 19 complete eligible groups and 1 partial group |

Here “complete” refers only to the eligible contours. The partial clinic level retains 107 of 108 eligible rooms. Its excluded corridor 2AC1 intersects 2BC1 and the two open-to-below outlines. A tolerance sweep up to 10 mm still failed. No excluded outline is silently treated as accepted. The original 5% production enclosure gate remains unscored.

The bounded operation inserts an existing corner into an edge only when its perpendicular projection is strictly inside the segment and its nonzero offset satisfies the integer squared-distance test. This bends the segment to visit the corner. It never searches for a visually plausible replacement point. The ordinary compiler then accepts or rejects the entire result. It may modify a near miss that was intentionally separate. Review insertions even on success.

70 insertions changed 66 outlines in the six recovered groups. Maximum offset was 0.770 mm. Independent polygon symmetric difference summed to 0.077605 m², with 0.0019235 m² the largest change in any one room. These figures measure change from the supplied display contours. They are not accuracy against survey data. The 1 mm choice was explored on this corpus, not held out.

## A precision trap in our own importer

The inputs are the prior workbench's plan paths, simplified at 6 mm then printed in local millimetres. To isolate that choice, source_check.py returned to three groups of IFC space tessellations. The raw column already includes the original cut routine's 0.1 mm rounding. The figures are sums of pairwise intersection area in m², ignoring intersections at or below 1e-10 m².

| Group | Original cuts | Simplified | Display paths |
|---|---:|---:|---:|
| Clinic 0.00 | 0.000018 | 0 | 0.000280 |
| Clinic 4.57 | 0.002179 | 0.019338 | 0.021088 |
| Esplanades 17.65 | 0.000223 | 0.000145 | 0.006824 |

The display pipeline can create, amplify and suppress intersections. Preserve the unsimplified source curves and their provenance before making a production claim. The duplex's 20 non-roof sections total 240.59731 m², compared with 240.57 m² summed from the previously rounded labels. The two readings have a common source. This is a fidelity check, not independent ground truth.

## Contract and limits

See studio.json for the minimal example. The prism/1 schema uses named integer [x,y] vertices in millimetres, room loops without a repeated closing vertex, and a roof height in mm at the origin. Each slope component is mm of rise per metre. The base is z = 0. Output vertex coordinates are integer micrometres. Each sparse matrix is a list of columns containing [row, sign] entries. B3 columns follow room order. Face IDs are revision-local. Doors specify named endpoints, height from the floor, and an unordered room pair. OUT denotes the unassigned side of a single-sided segment. Gaps, courtyards and the actual exterior are not disambiguated. No such door inference is made on the imported contours.

The 3.1 m extrusions are assumptions. Net room contours leave gaps for walls. The viewer does not reconstruct wall solids, actual sloped roofs, multiple connected levels, holes, or thermal properties from the IFC. The new backend computes geometry, topology and door connectivity. The thermal solver remained in the earlier Cell Lab prototype. Straight plan segments, one simple loop per room, 256 rooms, 4,000 loop vertices, ±1,000,000 mm input coordinates and a 1 MiB browser source cap apply. Use a local coordinate frame for large sites.

## Verification and rebuild

15 native Rust tests pass. The independent SciPy and Shapely checks verify the exported chain products, planar validity, area, flat-roof volume and lack of positive-area overlap for each accepted assembly. The split studio has an analytical 77 m² base and 298.76 m³ volume at its default slope. Browser automation exercises all presets, support splits, third-room rejection and two repairs.

From this directory, using the Rust wasm32-unknown-unknown target, Node, installed Edge, Playwright Core and Python with Shapely, NumPy and SciPy:

~~~powershell
cargo test --locked
cargo build --release --locked
cargo build --lib --release --locked --target wasm32-unknown-unknown
npm ci
node studio.cjs
node test-ui.cjs
python verify_prisms.py
~~~

The sample plans are embedded in plans.json. The original sibling workbench indexes are required only for regeneration via survey.py followed by isolate.py. source_check.py also needs the pilot IFC files and IfcOpenShell. trial.py runs the exploratory tolerance sweep. The renderer bundles Three.js under the MIT license. The original [research notes](READING.md) explain the arrangements, incidence and naming precedents.
