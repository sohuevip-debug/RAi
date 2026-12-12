# RAi — Navifuse AI Assistant

RAi is the foundation for an AI-assisted CAD platform, derived from the native desktop CAD workspace of Navifuse.

## Current application foundation

- Rust 2024 desktop application using egui/eframe 0.38 and wgpu 30.
- OCCT-backed geometry integration through `cadrum`.
- Independent `cad-IR` contract with one RAi-side `cad-ir-consumer`.
- Native CAD workspace with model tree, 3D viewport, selection, visibility, camera controls, display modes, STEP import/export, and project save/open.
- Interchange import through the single `cad-ir-consumer`: RVT, RVM, NWD/NWC, VUE, GLB/GLTF, and SolidWorks SLDPRT/SLDASM (display-mesh representation; editable native feature history is not inferred).
- Five compact ribbon tabs: 文件、视图、导出、AI建模、帮助. The AI workspace is an explicitly labeled planning preview; no generation provider is connected. The former right-side task sidebar and coordination-oriented ribbon tabs have been removed from the RAi UI.

## Native parametric foundation

RAi now has a first native modeling vertical slice under `src/cad/`: a global-XY rectangular sketch, parameterized extrusion depth, an OCCT `BRepPrimAPI_MakePrism` exact rectangular prism, viewport tessellation, dimension-edit/rebuild, undo/redo, versioned `.rai` save/open, and exact-B-Rep STEP export. The current profile/kernel path is intentionally limited to axis-aligned rectangles; general wire extrusion and sketch solving are not yet implemented. Imported cad-IR source models remain a separate domain. See [docs/NATIVE_MODELING_VERTICAL_SLICE.md](docs/NATIVE_MODELING_VERTICAL_SLICE.md).

## Automatic engineering drawings

RAi now has an end-to-end native drawing pipeline built around the live model revision and exact OCCT geometry: standard-view HLR and section projection, multi-sheet layout, persistent-topology dimension resolution (linear, coordinate, radius, diameter, angular dimensions from two OCCT Edges sharing one actual vertex in the same feature output, and native Hole callouts), and complete-sheet DXF, SVG, and multi-page vector PDF export. A renderer-independent pre-release audit checks model/revision identity, projection coverage, sheet bounds, view overlap, annotation placement, serialized dimension leaders, title-block/note-band collisions, and note capacity. Unsupported or ambiguous topology references fail closed rather than generating guessed dimensions.

The remaining production gaps are GD&T sheet planning/rendering and standard-specific dimension styles, embedded Unicode/CJK PDF fonts, certified NURBS PDF approximation, and a native drawing approval/release UI. A revision-bound checked/approved/released ledger now commits to spec, plan, audit, and artifact digests with a verifiable SHA-256 event chain; payload re-verification and external chain-head anchoring are exposed for release controls. Structured GD&T intent now models topology-bound datum feature symbols, ordered datum references, and feature-control frames with fail-closed semantic validation; the contract is not yet wired into sheet layout or vector rendering. Angular dimensions now resolve exact shared-topological-vertex OCCT Edge tangents and export as angular arcs/entities; ambiguous, stale, non-coplanar, or degenerate references still fail closed. This is a substantial delivery path, not a claim of full ISO/ASME certification. The design reference is [Draftwright](https://github.com/sohuevip-debug/draftwright), used for architecture and drawing scope only; its AGPL-3.0 source is not copied. See [docs/AUTOMATIC_DRAWING_ARCHITECTURE.md](docs/AUTOMATIC_DRAWING_ARCHITECTURE.md).

## AI mechanical design lifecycle

RAi includes provider-neutral engineering requirement, design-session review/approval, model-version-bound validation evidence, and reusable design-lesson contracts. These lifecycle records complement the native CAD command/Feature Tree path; they do not introduce a second geometry kernel or a mandatory external database. See [docs/AI_DESIGN_SESSIONS.md](docs/AI_DESIGN_SESSIONS.md).

## Architecture boundaries

The project-wide architecture, document model, module boundaries, API contracts, and delivery phases are defined in [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md).

- `cad-IR` remains an independent repository. It owns the format-neutral IR contract and parser adapters; it does not own OCCT or frontend integration.
- RAi owns the single format-neutral consumer and OCCT/frontend integration.
- AI workflows will be added as RAi-side modules, not embedded in cad-IR.
- Coordination/review workflows are out of product scope for RAi. The coordination extraction has removed the right task panel, coordination workflows, state, viewport overlays, crate dependency, and the entire `coordination/` directory. This cleanup was source-reviewed but not compiled, by request.
- STEP remains on the standalone OCCT path until a suitable IR adapter exists.
- No GitHub Actions build workflow is created or copied. Builds and tests are only run when explicitly requested.

## Private Git dependencies

Private Git dependencies use the GitHub repository secret named `saicad` (GitHub PAT). The token must be provided at runtime and must never be committed to source files, Cargo manifests, Cargo.lock, scripts, or Git configuration. See [docs/PRIVATE_DEPENDENCIES.md](docs/PRIVATE_DEPENDENCIES.md) and [scripts/cargo-private.ps1](scripts/cargo-private.ps1).

## Migration status

See [docs/MIGRATION_STATUS.md](docs/MIGRATION_STATUS.md) for the source migration inventory and remaining extraction work.

## License

The initial codebase is derived from Navifuse and remains subject to the **PolyForm Noncommercial License 1.0.0**. This repository does not grant additional commercial rights. See [LICENSE](LICENSE) and review all third-party licenses before redistribution or commercial use.


Topology-resolved GD&T now has a separate placement contract: each datum/frame must be attached to an exact persistent OCCT Face/Edge reference and a projected sheet-space anchor. The planner creates datum symbols and segmented feature-control frames, and an independent audit checks coverage, view/sheet identity, finite geometry, printable bounds, and collisions with views, dimensions, and the title block. The GD&T-aware SVG sheet/batch exporters render the symbols and characteristic glyphs. This is an additive export path; the legacy drawing plan remains unchanged. PDF/DXF GD&T rendering and full standard/font conformance remain outstanding.


GD&T export now has native vector paths for all three drawing formats. `write_drawing_pdf_with_gdt` adds vector datum leaders/circles and segmented feature-control frames to the multi-page PDF renderer. `write_sheet_dxf_with_gdt` and `write_drawing_dxf_sheets_with_gdt` emit native LINE/CIRCLE/TEXT entities on a dedicated `GDT` layer; batch DXF export is all-or-nothing. PDF and DXF use portable ASCII characteristic labels (for example POS, PAR, PERP, DIA) because the current base-font/PDF and broadly interoperable DXF text path does not embed a dedicated ISO 3098/Unicode GD&T symbol font. The semantic intent and exact topology evidence remain preserved in the release digest.
