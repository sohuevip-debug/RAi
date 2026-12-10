# PartMode reference audit for RAi

Audit date: 2026-12-10  
Reference repository: https://github.com/sohuevip-debug/partmode  
Observed default branch: `main`  
Observed license: **AGPL-3.0**

## Decision

Use PartMode as a **design and behavior reference** for RAi's native parametric CAD layer. Do not add PartMode as a runtime dependency, embed its browser application, or copy its source files into RAi.

The repository is a substantial browser CAD product built around TypeScript/JavaScript, a schema-versioned project document, a worker-isolated Replicad/OpenCascade WebAssembly kernel, and a typed agent command service. RAi is a native Rust/egui application using cadrum/OCCT. The product architectures are not drop-in compatible.

The AGPL-3.0 license is materially different from RAi's PolyForm Noncommercial License 1.0.0. This audit therefore authorizes architectural study only; it does not authorize source-code copying, translation, linking, or bundling. Revisit license compatibility before any code-level reuse.

## Relevant architecture observed

| PartMode area | Observed responsibility | RAi application |
|---|---|---|
| `studio-project-v5.js` | Canonical, versioned project/document schema | Define a native, versioned `.rai` document; keep imported source data separate |
| `studio-v5-runtime-document.js` | Normalize and prepare the effective runtime document | Add explicit document validation/migration before recompute |
| `studio-v5-feature-types.js` | Feature type definitions and feature metadata | Use typed Rust feature definitions and validated parameter records |
| `studio-feature-rebuild-plan.js` | Dependency-aware rebuild planning | Build a deterministic dependency DAG and dirty propagation |
| `studio-kernel.worker.js` | Isolated exact-kernel execution | Keep expensive OCCT operations off the egui event/render loop; use a bounded worker boundary |
| `studio-agent-service.js` | Typed operations, detached preview, revision checks, commit | Make the unified RAi Command API the only mutation path for UI, scripts, and AI |
| `studio-brep-evidence.js` and topology modules | Distinguish exact B-Rep results from display tessellation and retain topology evidence | Preserve exact OCCT shape ownership and persistent topology references; never treat a mesh as proof of exact geometry |
| `studio-sketch-solver.js` and constraint editor | Sketch solve, conflict diagnostics, interactive constraint editing | Evaluate a solver behind a RAi-owned interface; establish supported constraints and diagnostics before choosing an implementation |
| `studio-drawing-*.js` | Associative views, annotations, export, and drawing documents | Reuse the data-flow concepts while retaining OCCT HLR and RAi drawing ownership |

These are architectural mappings, not claims that RAi already implements these capabilities.

## Design principles worth adopting

1. **One canonical native document.** Feature history, parameters, bodies, sketches, constraints, and model revision must live in a versioned RAi document rather than UI state.
2. **One exact-kernel boundary.** The viewport is a projection of the document's evaluated result. Keep OCCT evaluation isolated from UI interaction and rendering.
3. **One command path.** Human UI and AI/MCP must invoke the same typed commands and validation rules.
4. **Preview is not commit.** Build previews against a known document revision; reject stale commits; apply accepted changes transactionally.
5. **Exactness needs evidence.** Keep B-Rep validity, topology identity, and export evidence distinct from display mesh counts or screenshots.
6. **Failure is explicit.** Rebuild errors and constraint conflicts must remain attached to the relevant feature/sketch; do not silently keep a stale shape as if it were current.
7. **Authority is explicit.** AI receives typed, scoped capabilities; mutating operations pass policy checks, preview, validation, and approval before commit.

## RAi implementation boundary

PartMode's browser UI, HTTP server, account system, hosted relay, headless sessions, browser storage, and Replicad WASM bundle are not part of the RAi desktop port.

RAi should implement its own native modules in this order:

1. `cad/document`: stable IDs, versioned CadDocument, bodies, imported-source references, and persistence.
2. `cad/features`: typed feature definitions and dependency graph, initially Sketch/Profile and Extrude.
3. `cad/recompute`: topological rebuild plan, dirty propagation, per-feature diagnostics, and deterministic result replacement.
4. `cad/kernel`: a narrow OCCT/cadrum execution adapter, isolated from UI state.
5. `application/commands`: typed preview/validate/apply transactions and undo/redo.
6. `cad/sketch`: sketch geometry and a solver interface; evaluate ezpz separately before selecting or integrating a solver.
7. `ai` / MCP: adapters over the same command dispatcher, not a parallel mutation API.
8. `drawing`: associative drawing documents and OCCT HLR after the native feature/document loop is stable.

## Initial vertical-slice acceptance

The first native parametric slice is not a large feature catalog. It is one persistent, editable path:

`new document → sketch/profile → constrain → extrude → OCCT shape → edit parameter → recompute → undo/redo → save/reopen`

It is complete only when the feature graph, parameter values, exact shape result, diagnostics, and project persistence agree after editing and reopening. Do not count a hard-coded demo solid or a viewport-only mesh as a parametric implementation.
