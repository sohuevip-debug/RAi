# Upstream modeling reuse audit: MitCad and FerroCAD

Audit target: RAi native modeling, not Navifuse and not cad-IR.

## Decision

Use MitCad's MIT-licensed `mitcad-solver` as RAi's first directly reused modeling component. Keep RAi's own `CadDocument`, `SketchDefinition`, feature IDs, persistence format, UI, and OCCT/cadrum geometry pipeline. Use FerroCAD as an architectural reference for document objects, dependency recompute, shape lineage, and Part feature registration; do not import its LGPL code into RAi at this stage.

Pinned MitCad solver revision:
`0aac068e57630ff8189792266a720de7d63dc0e8`.

## MitCad findings

MitCad is not a pure-Rust OCCT application. Its documented stack is Rust for the model, sketch solver and import, C++17 for the OCCT facade and Qt 6 for the desktop UI; the documented OCCT baseline is 8.0.1. The model itself is deliberately kernel-independent and routes solid operations through a `Kernel` trait. The solver is a standalone Rust crate with no third-party dependencies.

Useful parts:
- `core/solver`: mature planar constraint solver with lines, circles, arcs, splines, geometric/dimensional constraints, Levenberg-Marquardt solving, DOF analysis, and redundant/conflicting constraint diagnosis.
- `core/model`: serializable feature definitions, parameter expressions, feature timeline and dependency-aware recompute.
- `core/model-base/kernel.rs`: a kernel contract that keeps the feature model separate from OCCT.
- `core/sketch`: geometry, constraints, region construction and sketch editing below the document model.

Direct reuse decision:
- The solver and its small vector helper are vendored from the pinned MIT upstream revision because MitCad's Cargo workspace is nested under `core/` and is not a root-level Git dependency. Original SPDX headers are retained.
- RAi's solver adapter translates stable RAi entity IDs and geometry into MitCad solver handles and translates solved geometry back.
- Unsupported semantics are rejected explicitly. Current RAi mappings cover horizontal, vertical, parallel, perpendicular, equal, tangent, concentric, fixed, radius, diameter, line-line distance, line-line angle, and line-endpoint coincidence (nearest unambiguous endpoint pair).
- Constraint values are stored in RAi's document and the solver never owns document state or OCCT shapes.
- The entire MitCad model/Kernel implementation is not imported: it is broad, has its own type graph and feature schema, and its OCCT bridge is not RAi's cadrum API. A wholesale dependency would create two competing native document models.

## FerroCAD findings

FerroCAD is a Rust/GPUI reimplementation of FreeCAD's App core, with a separate Part workbench and OCCT backend. Its workspace is LGPL-2.1-or-later.

Useful parts:
- `ferrocad_core`: document objects, properties, dependency graph, topological recompute, expressions, observers, undo/redo and serialization.
- `ferrocad_geom`: opaque `Shape`, operation history/element maps, and the kernel-neutral `GeometryBackend` trait.
- `ferrocad_occt`: concrete OCCT backend; the crate uses `opencascade-sys` and CXX and documents OCCT 7.8+.
- `ferrocad_part`: Part feature objects, shape properties, booleans, dress-ups and topology lineage; it depends on the geometry seam rather than a concrete kernel.
- `ferrocad_sketch_solver`: another pure-Rust Levenberg-Marquardt solver, but its workspace license is LGPL-2.1-or-later; no source is imported.

Direct reuse decision:
- No FerroCAD source or binary dependency is added.
- Its seam is a useful target architecture, but `ferrocad_geom::Shape` is opaque and cannot be passed to RAi's `cadrum::Solid`; `ferrocad_occt` is a separate backend and ABI.
- Adopting it wholesale would mean replacing or wrapping RAi's geometry boundary, migrating the document/feature model, and meeting LGPL obligations. That is not a drop-in shortcut.

## Changes made in RAi

- Added vendored `mitcad-solver` and `mitcad-vec3` crates from MitCad revision `0aac068e57630ff8189792266a720de7d63dc0e8` (MIT).
- Added `src/cad/solver.rs` to map RAi sketches to/from the solver.
- Added `NativeModelingSession::solve_and_update_sketch`: successful solving feeds the existing transactional Sketch → Extrude → OCCT recompute; failures leave the accepted model untouched.
- Added `K,...` constraint records to the native profile editor. Geometry records may include explicit stable IDs (`L,id,...`, `A,id,...`, `C,id,...`), and constraint records refer to those IDs.
- `profile_to_text` now preserves entity IDs and serializes supported numeric constraints.
- Added a UI action **约束求解并更新**.
- Added regression tests for horizontal/vertical solving, circle radius dimensions, and profile/constraint text round-trip. They are authored but not run.

Example:

```text
L,base,0,0,80,0
L,right,80,0,80,55
L,top,80,55,0,55
L,left,0,55,0,0
K,horizontal,base
K,vertical,right
K,fixed,base
```

Supported constraint syntax:
- `K,horizontal,entity`
- `K,vertical,entity`
- `K,fixed,entity`
- `K,parallel,entity1,entity2`
- `K,perpendicular,entity1,entity2`
- `K,equal,entity1,entity2`
- `K,tangent,entity1,entity2`
- `K,concentric,entity1,entity2`
- `K,coincident,line1,line2` (nearest unambiguous endpoints)
- `K,radius,circle-or-arc,value,mm`
- `K,diameter,circle-or-arc,value,mm`
- `K,distance,line1,line2,value,mm`
- `K,angle,line1,line2,value,deg`

## Next feature architecture decisions

1. Keep RAi's `CadDocument` as the only native authoring document; imported cad-IR documents remain separate.
2. Introduce an RAi-owned `CadKernel`/feature evaluator boundary around cadrum. Do not expose cadrum types in feature definitions or persistence.
3. Replace the current hard-coded Sketch/Extrude rebuild path with a typed evaluator registry and dependency-ordered feature recompute.
4. Add feature output/topology lineage and persistent naming before fillet/chamfer depend on selected edges/faces.
5. Grow the native feature set in a useful sequence: Pad/Extrude, Pocket/Cut, Revolve, Boolean, Fillet, Chamfer, then Sweep/Loft. Each feature definition remains serializable and kernel-independent.
6. Add explicit sketch endpoint references to RAi constraints. The current two-entity Coincident record infers the nearest unambiguous endpoint pair; this is transitional, not the final interaction model.
7. Keep AI as a client of the typed command API: propose, validate, preview, require user approval, then commit one transaction.

## Verification and licensing

- No build or tests were run, and no GitHub Actions workflow was created.
- MitCad solver is an external MIT dependency pinned to a specific commit; its license text is retained in `licenses/MITCAD-SOLVER-MIT.txt`.
- FerroCAD source was not copied or linked. Its LGPL-2.1-or-later license is a reason to keep it at the architecture-reference boundary until a separate compliance decision is made.


## Zoo / KittyCAD reuse priority (2026-12-11)

The user-selected priority is Zoo first, with MitCad used to fill concrete gaps. This does not change RAi's native architecture.

### Direct reuse candidates

- `KittyCAD/ezpz`: MIT-licensed standalone Rust constraint solver. It has explicit geometric inputs (`DatumPoint`, `DatumLineSegment`, `DatumCircle`, `DatumCircularArc`), priority-weighted constraints, nonlinear solving, and freedom analysis. Direct dependency `ezpz = 0.2.29` is now integrated through `src/cad/ezpz_solver.rs`. The adapter preserves RAi's sketch/document schema and uses EZPZ first; MitCad remains the fallback for line-to-line distance and unsupported tangent/equality combinations. EZPZ's underconstrained-variable count is reported separately from exact DOF, and its lack of a redundant-constraint count is surfaced honestly.
- `KittyCAD/modeling-app`: MIT. Reuse selectively for KCL editor integration, UI interaction patterns, feature/command UX, and language tooling. Do not port its cloud-engine-dependent rendering/session runtime or replace RAi's egui/OCCT viewport.
- `KittyCAD/modeling-app/rust/kcl-syntax`: MIT and comparatively small (lossless KCL syntax trees; its direct runtime dependency is `logos`). It is the preferred KCL component to evaluate for source parsing/formatting. Do not bring in the full `kcl-lib` merely to parse source: that package includes the Zoo KittyCAD client, engine, and large execution dependency graph.
- `KittyCAD/modeling-api`: MIT Rust workspace, useful as a reference for typed command definitions, argument schemas, and session command organization. Do not make RAi's native modeling depend on the remote KittyCAD modeling API.
- `KittyCAD/mcp`: MIT Python MCP server. Reuse tool names/schema concepts and interaction patterns where useful, but implement RAi-owned MCP tools and execute them through RAi's typed command API and local OCCT kernel. Do not import Zoo cloud engine/session calls as the execution backend.

### Not to import

- Zoo's hosted geometry engine, cloud-rendered viewport, Zoo account/session service, and API-backed KCL execution are not RAi's local OCCT kernel and are not to become runtime requirements.
- `pzfreo/draftwright`: the README identifies the project as AGPL-3.0. It is valuable as a technical-drawing capability reference (STEP feature recognition, view selection, dimensions, sections, title blocks, SVG/PDF/DXF), but no source or binary dependency is to be copied into RAi under the current PolyForm Noncommercial project license without a separate explicit licensing decision. The drawing workflow should be implemented against RAi's own OCCT/cadrum geometry and drawing model.

### Current RAi changes

- Added `src/cad/evaluator.rs`: a RAi-owned typed evaluator registry for Sketch and Extrude, plus the `CadKernel` seam and local `CadrumKernel` adapter.
- Native Sketch → Extrude creation, edit, open/rebuild, undo/redo rebuild, and STEP export recompute now route through the registry. Feature definitions and `.rai` persistence remain kernel-independent; OCCT `Solid` values exist only as transient evaluator outputs.
- The registry deliberately rejects feature kinds without registered evaluators. Revolve, Pocket/Cut, Boolean, Fillet, Chamfer, Sweep and Loft remain future evaluators; their serialized definitions are not falsely reported as implemented.
- Existing polygon-only helper path now also routes through the same document evaluator after it has created its Sketch and Extrude nodes.

### Next implementation order

1. Complete EZPZ constraint parity, especially explicit point/endpoint selectors and remaining line-distance semantics; keep the MitCad fallback until the RAi schema can represent the full intent without inference.
2. Add the user-facing Revolve command and Pocket/Cut feature creation path on top of the now-registered evaluators; retain the existing CadDocument and CadKernel boundary.
3. Evaluate direct reuse of `kcl-syntax` as an optional source-language frontend that compiles into RAi-owned typed commands/features. Do not persist a second KCL-owned document model.
4. Add persistent topology naming before Fillet/Chamfer and topology-dependent selections.
5. Add RAi-owned MCP tool schemas over the same typed command API; keep AI/MCP as clients of the native modeling system, not alternate document owners.
6. Keep Draftwright at reference-only status unless its AGPL implications are explicitly accepted and addressed.

No build, test, or workflow was run or created for this change.


## Zoo EZPZ adapter implementation (2026-12-11)

- Added the MIT-licensed crates.io dependency `ezpz = 0.2.29` and preserved the upstream license text in `licenses/ZOO-EZPZ-MIT.txt`.
- Added `src/cad/ezpz_solver.rs`, which translates RAi's stable sketch geometry into EZPZ datum points, line segments, circles and circular arcs; solves a copy; then maps results back into the RAi `SketchDefinition`.
- EZPZ is the default backend for supported constraint semantics: horizontal, vertical, parallel, perpendicular, line equality, circle equality, line-circle/circle-circle tangency, concentricity, fixed geometry, radius, diameter, angle, point coincidence, line-line endpoint coincidence, and intrinsic arc validity.
- MitCad remains the compatibility fallback for RAi's line-to-line distance constraint and constraint combinations not yet represented without semantic loss. The fallback is selected only for explicitly tagged `EZPZ_UNSUPPORTED` cases; numerical/convergence failures are not silently hidden by switching solvers.
- The current RAi schema does not yet encode endpoint selectors. Coincident line endpoints therefore retain the transitional nearest-endpoint inference; ambiguous cases are routed to the MitCad fallback. Explicit endpoint selectors remain a schema-level follow-up, not a change to the persisted document architecture.
- Diagnostics distinguish exact DOF (available from MitCad) from EZPZ's count of underconstrained variables. EZPZ does not expose a redundant-constraint count in its public API; the UI now reports that as unavailable instead of inventing a value.
- No build or tests were run. Static source review only.


### Additional native evaluator work

- `src/cad/evaluator.rs` now registers Revolve alongside Sketch and Extrude.
- The RAi-owned `CadKernel` seam delegates Revolve to the already-pinned cadrum/OCCT `Solid::revolve` API. This avoids copying another kernel wrapper when the current local kernel already provides the operation.
- The evaluator validates the axis, angle, B-Rep validity and positive finite volume. A regression test is authored but not run.
- A dedicated UI command and transactional session method for creating Revolve features remain to be implemented; this change only enables recompute of a valid persisted Revolve feature.
