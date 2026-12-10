# RAi migration and workspace status

Snapshot: Navifuse core CAD application imported; coordination extraction completed at source/workspace level. CAD workspace and AI entry planning pass completed. No build or tests have been run, as requested.

## Imported and retained

- Native Rust desktop application and egui/wgpu viewport.
- Single `cad-ir-consumer` workspace crate.
- OCCT integration through `cadrum`.
- Model hierarchy/tree, visibility, selection, face/edge picking, camera controls, display modes, viewport grid, STEP import/export, and project persistence.
- Help/about assets and the original PolyForm Noncommercial License 1.0.0.

## Coordination removal completed

- Removed the right-side properties/task panel and coordination-oriented ribbon tabs.
- Removed clash detection, clash matrices/markers, BCF, Navisworks clash XML, viewpoints, TimeLiner, revision-diff workflows, coordination grids/sets, appearance-profiler rules, and advanced coordination measurement workflows from `src/main.rs`.
- Removed coordination state fields, initializers, persistence fields, helper methods, viewport overlays, and click handling.
- Removed the `coordination` workspace member and dependency from the root `Cargo.toml`.
- Deleted the entire `coordination/` directory from RAi.

## CAD workspace and properties

- Five ribbon tabs: 文件、视图、导出、AI建模、帮助.
- Left dock contains a bounded-scroll model tree and a separate selected-model property inspector.
- Property inspector surfaces source hierarchy, source format/units, IR instance/definition/geometry attributes, geometric metrics, and resolvable topology selection.
- B-Rep versus mesh display is based on the actual restored solid handle rather than whether an IR document exists.
- Status bar no longer hardcodes mm for every imported model.
- Details and boundaries: `docs/CAD_WORKSPACE.md`.

## AI modeling entry

- AI ribbon entry opens a planning-preview window.
- The window explicitly states no model provider or generation service is connected and does not modify geometry.
- Planned flow: typed request → feature plan → capability check → isolated preview → validation → explicit approval → transactional apply/history.
- AI remains a RAi-side module; cad-IR and cadrum remain independent.
- Provider choice and generation execution are intentionally deferred.
- Architecture and MVP plan: `docs/AI_MODELING_ENTRY.md`.

## Architecture boundaries

- `cad-IR` remains an independent repository and was not modified.
- RAi owns the single format-neutral consumer and OCCT/frontend integration.
- STEP remains on the standalone OCCT path.
- Private Git dependencies use the GitHub secret name `saicad`; token material is injected at runtime only.
- No GitHub Actions workflows were created or copied.
- No build or test command was run.


## Platform architecture baseline

- Added `docs/ARCHITECTURE.md` as the project-wide target architecture for the five pillars: parametric Feature Tree, sketch constraints/feature history, unified CAD Command API, AI Agent/MCP, and associative automatic drawings.
- Defined three separate document domains: imported source model, native parametric model, and associative drawing model.
- Defined command dispatch, validation, preview/transaction, rollback, undo/redo, recompute, persistent topology references, AI/MCP trust boundaries, and a phased delivery sequence.
- This is an architecture baseline; the target module layout is not represented as already implemented. The current `src/main.rs` remains the compatibility shell pending domain-by-domain extraction.

## Selected upstream Navifuse sync

Synced from Navifuse main at `0667f4f2a3bf07a8bb522f885bb2b416db9f224f` (2026-12-10):

- Ported the RVM display-representation guard: when a parametric native definition has a linked display tessellation, RAi uses the mesh for viewport display and retains the parametric geometry for exact/B-Rep workflows instead of drawing/reconstructing a duplicate.
- Ported the RVM source-black viewport color lift. Original IR material values remain unchanged; only viewport rendering is adjusted.
- Ported the neutral shader floor so source-black CAD materials remain visible against the dark viewport.
- RAi already references the same `cadrum` revision `852e936482ebdb5f4833ff0d6b67dce9cec9818a` used by the recent Navifuse update.
- Did not port any coordination code, restore the right-side task panel, or change `cad-IR`.
- No build or tests were run.
