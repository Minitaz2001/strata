# BIMCraft, vendored

`strata/bim/` is BIMCraft (github.com/IPedrax/BIMCraft, MIT OR Apache-2.0), vendored into Strata on 2026-12-15 from
upstream commit `59b9c9b` ("Translations: catalogs regenerated ..."). Its licences and NOTICE are kept here unchanged
(`LICENSE-MIT`, `LICENSE-APACHE`, `NOTICE`); every file under `crates/core`, `crates/i18n`, `crates/plugin`,
`crates/update`, `crates/pyaddins`, `crates/cowork` and `apps/bimcraft-cli` remains under them. `crates/strata-bim` is
Strata's own.

## What came in

| Kept | Why |
|---|---|
| `crates/core` | the model, command engine, walls/doors/stairs/rooms, sheets, schedules, IFC/BCF, Central |
| `crates/cowork` | Co-Work transport (Central's leases and deltas are Co-Work's) |
| `crates/i18n`, `translations/project` | the core's build compiles the project catalogs |
| `crates/plugin`, `crates/update`, `crates/pyaddins` | the CLI's dependencies (plugins, PyAddins for agents) |
| `apps/bimcraft-cli` | scripts, conversion, the MCP server agents drive |
| `assets/`, `ci/family-window.txt`, `ci/ifc-coverage.txt`, `samples/compound-corner.txt`, `skills/bimcraft-pyaddins` | files the crates `include_str!` / `include_bytes!` |

## What was left out

The desktop apps and UI (`apps/bimcraft`, `crates/ui-egui`, `crates/ui-rune`, `vendor/egui-winit`), the AI assistant
(`crates/assistant`), the Revit reader (`crates/rvt`, Apache-2.0 only) and DWG bridge (`crates/dwg`, over MPL-2.0
acadrust), OpenStreetMap fetching (`crates/geofetch`), docs, website, packaging. The CLI is built without its `rvt` and
`dwg` features (their `cfg` blocks remain and compile out); the CLI's `tests/dwg.rs`, which needs the DWG bridge, is removed.

Not yet pruned inside `crates/core`: the modules the round-2 audit marked for removal (Brazilian MEP sizing `drainage`,
`water`, `nbr5410`, `hydrant`, `reservoir`, `storm`, `dps`, `dr`; `rebar`, `reinforce`, `steel`, `framing`, `curtain`,
`adaptive`, `massing`, `osm`, `building_demand`, `panel_schedule`). They are wired through the command table; removing
them is a separate step with the core's own test suite as the check.

## Changes to vendored files

Each is marked in place.

- `Cargo.toml` (workspace): members trimmed to the crates above; the `strata-kernel` path dependency (the repository
  root crate) added; the egui-winit patch and the profiles of removed packages dropped.
- `apps/bimcraft-cli/Cargo.toml`: `rvt` / `dwg` features and dependencies removed; `strata-bim` added.
- `crates/core/src/central.rs`: a process-wide commit **gate** (`central::Gate`, `set_gate`, `gate`) run after
  `Model::check` on every batch's result, and the `Rejected::Gated { why, since }` refusal. Without a registered gate,
  Central behaves exactly as upstream.
- `apps/bimcraft-cli/src/main.rs`: `STRATA_GATE=sprinklered|unsprinklered|on` registers Strata's gate at startup.
- `apps/bimcraft-cli/src/mcp.rs`: a tool call with an argument the tool's schema doesn't list is refused (audit round 2
  #11: `script {"script": ...}` ran an empty batch).
- `apps/bimcraft-cli/src/mcp.rs`, `mcp/central.rs`: the `strata_check` tool (the kernel's verdict on the session's model,
  or a central copy with its pending work).

## Building

```
. ..\env.ps1                      # PowerShell, from strata/
cd bim
cargo build --release -p bimcraft-cli -p strata-bim
cargo test --release -p strata-bim
```
