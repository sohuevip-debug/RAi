# Third-party notices

## MitCad sketch constraint solver

- Project: https://github.com/mitcad/Mitcad
- Component: `core/solver` (`mitcad-solver`)
- Pinned revision: `0aac068e57630ff8189792266a720de7d63dc0e8`
- License: MIT
- Use in RAi: the `core/solver` and minimal `core/vec3` source crates are vendored under `vendor/` from the pinned revision, with original SPDX headers retained. RAi stores its own sketch/document types and adapts them to the solver. No MitCad model, UI, OCCT bridge, or geometry facade is copied into RAi.
- Required license text: [licenses/MITCAD-SOLVER-MIT.txt](licenses/MITCAD-SOLVER-MIT.txt)

## FerroCAD

- Project: https://github.com/ferrocad/ferrocad
- Reviewed components: `ferrocad_core`, `ferrocad_geom`, `ferrocad_occt`, `ferrocad_part`, `ferrocad_sketch_solver`
- Workspace license: LGPL-2.1-or-later.
- Use in RAi: architecture reference only in this revision. No FerroCAD source is copied or linked.
- Reason: its `ferrocad_geom::Shape` and `GeometryBackend` are a separate opaque shape/backend contract; its OCCT implementation uses `opencascade-sys` and CXX. They are not the same ABI or Rust shape types as RAi's pinned `cadrum` integration. Reuse would require a deliberate kernel boundary and LGPL distribution review.

## OCCT

RAi continues to use its existing `cadrum` dependency and its own project licensing boundary. OCCT's own license and the exact distribution/linkage obligations must be included in the final application notices for the selected OCCT build.


## Zoo / KittyCAD components reviewed but not yet imported

- `KittyCAD/ezpz`: MIT; reviewed upstream revision `1b34059c75b4962517638a3eef8fe6dd88b9e1dc`; exact dependency `ezpz = "=0.2.29"` is used by `src/cad/ezpz_solver.rs` as RAi's preferred sketch solver. The adapter preserves RAi's `SketchDefinition` and entity IDs; MitCad remains the fallback for constraint semantics that do not map one-to-one. Required license text: [licenses/ZOO-EZPZ-MIT.txt](licenses/ZOO-EZPZ-MIT.txt).
- `KittyCAD/modeling-app`: MIT; selected UI/editor/command-pattern reference. No cloud geometry engine or remote session runtime is included.
- `KittyCAD/modeling-app/rust/kcl-syntax`: MIT; evaluated as a small KCL parser/syntax-tree reuse candidate. Not yet vendored or linked.
- `KittyCAD/modeling-api`: MIT; command schema and session organization reference only. No remote API dependency is included.
- `KittyCAD/mcp`: MIT; MCP schema and tool interaction reference only. RAi will own its execution backend.
- `pzfreo/draftwright`: AGPL-3.0 per upstream README; reference only. No code or binary is included in RAi.
