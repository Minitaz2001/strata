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
| `egress.rs` | Regularized `cl(int(F))` exact-predicate 2D visibility graph with combinatorial angular-sector pinch-vertex guard (blocks edge-sharing hole seams, dangling 1-D exterior runs, and corner pinches), plus multi-source Dijkstra with explicit `f64` sum-of-roots error bound (`eps_bound_m`). |
| `lineage.rs` | Canonical primitive-normal integer line keying + coalesced 1-D interval-map overlay diff (`strata.diff/1`) invariant to T-junction re-fragmentation, exact per-line length conservation, parallel `moved_walls` offset detection, and deterministic `issue_gate_blocked`. |
| `thermal.rs` | Shared partial-pivoting steady-state linear conductance Laplacian solver unifying box, `prism/1`, and `building/1` backends (verified cross-backend equality `<= 1e-12`). |
| `building.rs` | Multi-storey `building/1` schema: contiguous stacking + top-only slope gate, typed holes (`courtyard \| shaft \| atrium`), CW-valid keyhole triangulation into regular 3-balls (courtyard donut yields exact solid-torus `β = [1, 1, 0, 0]`, `χ = 0`), exact 2LSB slabs, building-wide thermal & circulation. |
| `prism.rs` & `lib.rs` | Orthogonal box backend, `prism/1` arbitrary polygon + sloped-roof + bounded `imprint_um` junction repair backend, and `wasm32` C-ABI exports. |

## Quickstart

On Windows PowerShell (dot-source `env.ps1` if using the sibling local Rust toolchain; skip if `cargo` is on `PATH`):

```powershell
. .\env.ps1
cargo test --locked --release
cargo build --locked --release
cargo build --locked --release --lib --target wasm32-unknown-unknown

# Run on flagship fixtures
.\target\release\strata-l0.exe fixtures\courtyard_tower.json
.\target\release\strata-l0.exe fixtures\duplex.json
.\target\release\strata-l0.exe --diff rev_a.json rev_b.json

# Independent Python/Shapely verification oracle
..\bimkernel\.venv\Scripts\python.exe verify\oracle.py
```

## Agentic Development Loop (`tools/nanbeige_swarm.py`)

This repository includes a reusable CLI harness for delegating well-defined, test-verified algorithmic kernels to a local **Nanbeige4.3-3B B=4 DFlash 2 Stigmergic Blackboard Swarm** (~100–145 tok/s/slot × 4 slots on a 12 GB RTX 4080, up to 5.5k tokens/slot, strict `try/finally` teardown to `0 MiB` VRAM), followed by frontier-model adversarial audit and Rust integration:

```powershell
python tools\nanbeige_swarm.py --tasks tasks.json --out results.json --max-waves 3 --think-budget 2200 --max-tokens 5400
```

## Honest Limits (Current)

- `building/1` verifies CW-valid homology *per storey*; global 3D inter-storey cell gluing across non-matching 2LSB floor/ceiling splits is targeted for L0.4.
- `egress.rs` currently computes zero-clearance (`clearance_mm: 0`) room-level visibility paths; 305 mm NFPA-style polygonal offset erosion and multi-room/stair stitching are targeted for L0.4.
- The steady-state thermal solver is a diagonal conductance network (no thermal mass, solar gain, airflow, or EnergyPlus calibration); `virtual` U-values are explicit air-exchange assumptions.
