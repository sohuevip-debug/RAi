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
