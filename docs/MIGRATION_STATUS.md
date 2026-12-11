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

## Navifuse file-open baseline re-audit (2026-12-10)

Re-read the current Navifuse `main` at `0667f4f2a3bf07a8bb522f885bb2b416db9f224f` and compared the file-open/import path against RAi:

- `open_step` / `open_model_path`: RAi retains the same extension dispatch and background STEP/XDE loading strategy. The loader thread name is RAi-specific.
- `open_interchange`: RAi retains the same parser-to-`cad_ir::Document` dispatch for NWD/NWC, VUE, RVM, RVT, and GLB, followed by the single RAi `cad-ir-consumer`.
- `apply_interchange_import`: RAi retains the scene-to-model/mesh/OCCT binding path, adapted to RAi state and without Navifuse coordination state.
- `poll_step_load`: RAi retains incremental STEP mesh batches, deferred face metrics, import-result panic isolation, and failure cleanup. Panic-log names are RAi-specific.
- The latest Navifuse OCCT safety revision `cadrum@852e936482ebdb5f4833ff0d6b67dce9cec9818a` is already pinned in RAi.
- The latest Navifuse display fixes (RVM parametric/display-tessellation de-duplication and source-black material visibility) are already present in RAi's consumer and viewport shader.

Conclusion: the latest Navifuse file-open/import baseline is already represented in RAi; no wholesale `src/main.rs` replacement is appropriate. Keep RAi's coordination-free UI/state and RAi-specific project/AI architecture. Future Navifuse updates should be reviewed as selective upstream diffs, not copied blindly.


## Native parametric CAD foundation (2026-12-10)

The first RAi-owned parametric domain module is now present under `src/cad/`:

- `document.rs`: versioned `CadDocument`, validated JSON save/load boundary, bodies, feature states, structural validation, deterministic dependency topological order, suppression checks, and transitive dirty propagation.
- `feature.rs`: typed feature definitions for Sketch, Extrude, Revolve, Sweep, Loft, Boolean, Fillet, and Chamfer; parameter values; and persistent topology-reference records.
- `sketch.rs`: sketch plane, geometry, constraint records, and structural/reference validation.
- `mod.rs`: public native CAD domain boundary. Root `serde` derive support was added for document persistence contracts.

The original domain foundation has since been connected to the first native modeling vertical slice documented below. General OCCT feature execution, sketch constraint solving, and the full native Feature Tree editor remain incomplete.


## First native modeling vertical slice (2026-12-10)

- Added RAi-side NativeModelingSession in src/cad/modeling.rs.
- Added a working desktop entry under AI建模 → 矩形拉伸 with width/height/depth inputs, create/update, undo/redo, and .rai save/open.
- The session creates a native Sketch → Extrude feature graph, validates the rectangular profile and document dependencies, and creates an OCCT `BRepPrimAPI_MakePrism` exact rectangular prism through the existing cadrum Solid::cube API.
- The exact solid is volume-checked, then tessellated for the existing viewport. The display mesh is not persisted as the source of truth.
- Parameter edits are transactional. Undo/redo restore document snapshots and regenerate the exact solid. .rai reopen validates the native document and rebuilds geometry from feature parameters.
- Added unit tests for volume, edit/rebuild, failed-edit rollback, JSON round-trip, undo and redo. Tests were authored but not run.
- Deliberate limits: global-XY axis-aligned rectangles only; no general arbitrary-profile prism call, constraint solver, general sketch face construction, or full native Feature Tree editor yet.
- Native modeling currently replaces the active viewport model set; imported cad-IR source documents are not mutated.
- No build, tests, or GitHub Actions workflows were run or created.


## Native modeling follow-up (2026-12-10)

- Replaced the temporary box primitive with an actual closed profile created by cadrum `Edge::polygon` and a `Solid::extrude` operation backed by OCCT `BRepPrimAPI_MakePrism`.
- Added B-Rep validity, topology-count, and exact-volume assertions to the native modeling test.
- Added native STEP export through cadrum's STEP writer and a Part 21 header regression test (not executed).
- Made undo/redo transactional: candidate feature snapshots are rebuilt before the active document or history stacks are mutated. Added failure-path tests (not executed).
- Build and tests remain intentionally unrun; no workflow was created.


## AI plan-only vertical slice (2026-12-11)

- Added RAi-side src/ai/request.rs typed request and explicit length-unit contracts.
- Added src/ai/planner.rs strict local parser for rectangular-extrusion prompts in Chinese/English; dimensions require explicit mm/cm/m units and are normalized to millimetres.
- Added typed RectangularExtrusion intent, declarative feature steps, volume estimate, and explicit assumptions.
- Replaced the static AI workspace placeholder with prompt entry, plan generation, dimensions/steps/assumptions review, validation errors, and a non-mutating parameter handoff to the native modeling editor.
- No model provider, generated-code execution, OCCT direct access, or automatic model mutation was introduced. The user must still review and invoke the native CAD command.
- Added focused parser tests; not run. No build/test/workflow was run.


## AI command/preview vertical slice (2026-12-11)

- Added `src/cad/command.rs`: typed `CadCommand`, isolated `CommandPreview`, execute and preview methods.
- Added `FeaturePlan::to_command`; the AI layer produces a typed command rather than touching OCCT directly.
- AI workspace now provides plan generation → isolated OCCT B-Rep preview → explicit Apply. Preview shows actual kernel volume and bounding box, and does not mutate the active native document.
- Apply checks the source document revision, re-executes through NativeModelingSession transaction, and updates the viewport only after success.
- Focused command tests added; not run. No build/test/workflow run.


## Native Feature Tree and edit transaction core (2026-12-11)

- Added undoable native feature renaming, command-plan preview/apply support, and an inline desktop inspector editor. User-defined names survive subsequent parameter edits.
- Strengthened document validation for Body tips and persisted feature labels, rejecting Sketch/suppressed Body tips and malformed or overlong names.

- Added the canonical revision-stamped Feature Tree read model and connected the desktop native feature history/inspector to it.
- Added shared single-feature and multi-feature edit transactions, including parameter-derived Feature Tree labels, dependency dirty propagation, one recompute per compound edit, feature-state refresh, atomic rollback, and one-step undo/redo.
- Routed the existing Sketch/Extrude, Revolve, Pocket, Pocket Pattern, and Fillet/Chamfer editor paths through the shared edit transaction instead of independent mutation/recompute implementations.
- Added single-feature and compound-feature edit commands to the native CAD command/preview/apply boundary.
- Strengthened `CadDocument::validate` with typed feature-input contracts and Body ownership checks, while explicitly allowing cross-Body Boolean tool inputs.
- Fixed terminal pattern suppression validation and ensured suppressed nodes remain visible in the tree and included in cascade-delete plans.
- Regression tests authored; not run. No build/test/workflow was run.

## AI native circular extrusion extension (2026-12-11)

- Added a generic typed `CreateSketchExtrusion` command that routes arbitrary supported SketchDefinition profiles through the existing native modeling transaction.
- Added a first circular-extrusion AI intent: cylinder prompts accept explicit radius or diameter and extrusion depth, with mm/cm/m units or a declared global unit.
- The planner builds an exact circle sketch and a native sketch-extrusion command; volume is analytically estimated, while actual acceptance still requires isolated OCCT B-Rep preview and explicit Apply.
- Added focused parser/command-plan regression tests. They have not been executed; no build or test was run.


### Terminal feature lifecycle

Terminal Pocket patterns (linear/circular) and Fillet/Chamfer modifiers now share `NativeModelingSession::set_terminal_feature_suppressed`. Suppression preserves the feature definition and stable ID, moves the Body Tip to its source, validates and recomputes the resulting document, and commits one undo snapshot only after successful recompute. Restore requires exactly one suppressed supported feature whose source is the current Body Tip. The older pattern/modifier entry points remain as compatibility wrappers. Pocket suppression is intentionally not exposed yet because the current document validator still treats Pocket as an always-active chain node.


### Incremental recompute planning

The native document now exposes `recompute_scope_from(changed_feature)`. It computes the transitive dependent closure, returns the affected active features in topological order, identifies unchanged upstream dependencies as reusable inputs, and reports suppressed nodes separately. This is the dependency-planning layer for incremental B-Rep evaluation; the current OCCT evaluator still performs a full rebuild until transient feature-output caching is implemented. Regression tests cover downstream closure, preserved external sketch inputs, and missing change roots.
