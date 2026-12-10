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
