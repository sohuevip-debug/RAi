# RAi platform architecture

## 1. Product definition

RAi is an AI-assisted, history-based parametric CAD application. It is not a coordination/review fork and not an AI mesh generator.

The five product pillars are:

1. Parametric Feature Tree.
2. Sketch constraint solving and feature history.
3. One unified CAD command/API.
4. AI Agent and MCP tool interface.
5. Associative automatic engineering drawings.

The design source of truth is the editable RAi CAD document. OCCT is the geometric execution and validation kernel behind the CAD backend. AI proposes intent and plans; it never bypasses the command layer or edits kernel objects directly.

## 2. Non-negotiable boundaries

- Keep RAi independent from Navifuse. Navifuse is an upstream source for selected CAD improvements, not a runtime dependency.
- Port useful CAD/viewport fixes selectively. Do not bring back `coordination/`, clash workflows, BCF, TimeLiner, viewpoints, revision comparison, or the removed right-side task panel.
- Keep `cad-IR` independent. It owns source-format adapters and the canonical interchange/document IR; it does not own RAi's editable feature history, sketch solver, OCCT integration, AI, MCP, or drawings.
- Keep one RAi-side `cad-ir-consumer` as the import boundary. Imported source hierarchy and editable Feature Tree are separate document domains.
- Keep OCCT integration on the RAi side through `cadrum`. Do not move frontend or OCCT responsibilities into cad-IR.
- No generated-code execution from AI. No direct AI access to OCCT pointers or mutable document internals.
- Do not assume units, tolerances, standards, or topology identity when source data is incomplete.
- Do not create or enable build workflows, and do not run builds/tests, unless explicitly requested.

## 3. Target architecture

```text
RAi Desktop (egui / eframe / wgpu)
  ├─ Workspace UI
  │   ├─ Feature Tree panel
  │   ├─ Sketcher + constraint status
  │   ├─ Properties / parameter editor
  │   ├─ 3D viewport + selection
  │   ├─ AI modeling workspace
  │   └─ Drawing workspace
  │
  ├─ Application layer
  │   ├─ document/session lifecycle
  │   ├─ command dispatcher
  │   ├─ preview + transaction + undo/redo
  │   └─ selection/context services
  │
  ├─ CAD domain (source of truth)
  │   ├─ parametric document
  │   ├─ feature tree + dependency graph
  │   ├─ sketches + constraints + solver state
  │   ├─ parameters + expressions + units
  │   ├─ recompute/history
  │   └─ associative drawings
  │
  ├─ CAD backend
  │   ├─ kernel-neutral operation contracts
  │   ├─ cadrum adapter
  │   ├─ OCCT B-Rep construction / booleans / validation
  │   ├─ tessellation / HLR / topology references
  │   └─ geometry cache
  │
  ├─ Integration boundaries
  │   ├─ cad-IR → single cad-ir-consumer → imported source model
  │   ├─ CAD Command API → UI / scripting / AI / MCP
  │   └─ drawing export / import-export adapters
  │
  └─ AI and automation
      ├─ provider-neutral agent runtime
      ├─ intent → typed request → feature plan
      ├─ capability and policy validation
      ├─ MCP server/client boundary
      └─ audit trail + approval
```

## 4. Domain model and document ownership

The application must distinguish three kinds of data:

### 4.1 Imported source model

Owned by the retained `cad_ir::Document` and surfaced through `cad-ir-consumer`. It preserves source hierarchy, placements, provenance, source attributes, mesh/B-Rep/hybrid representations, and diagnostics. It is referenceable context, not a native editable feature history.

### 4.2 Native parametric model

Owned by a new RAi-side `CadDocument`. It contains stable document/object IDs, parameters, sketches, constraints, feature nodes, dependency edges, body/tip state, generated geometry references, and recompute metadata.

The Feature Tree is an ordered, user-facing view of a dependency-aware feature graph. Tree order alone must not be treated as the complete dependency model. A feature stores typed inputs and parameters, not a snapshot mesh as its definition.

### 4.3 Drawing model

Owned by the RAi document and associatively references native features/bodies and selected imported geometry where supported. Drawing views and dimensions must record their model references and update status. A drawing is not a static screenshot of the viewport.

## 5. Parametric Feature Tree

Proposed domain concepts:

- `FeatureId`: stable identity, never derived from row index or display name.
- `FeatureKind`: Sketch, DatumPlane, DatumAxis, Extrude, Revolve, Sweep, Loft, Boolean, Fillet, Chamfer, Hole, Shell, Pattern, Mirror, Draft, ImportedBody, and later domain-specific features.
- `FeatureParameters`: typed values with explicit units and optional expressions.
- `FeatureInputs`: references to sketches, planes, axes, faces/edges, bodies, and upstream features.
- `FeatureState`: Healthy, Dirty, Computing, Failed, Suppressed, or NeedsReferenceRepair.
- `FeatureResult`: backend-neutral result identity plus validated B-Rep handle/cache reference and diagnostics.
- `FeatureGraph`: dependency DAG, cycle detection, dirty propagation, recompute ordering, and rollback.

Required behavior:

1. Add, rename, reorder where semantically valid, suppress/unsuppress, edit parameters, and delete with dependent-feature impact analysis.
2. Recompute only affected descendants after a parameter or upstream change.
3. Preserve failed feature inputs and diagnostics; do not silently replace a failed solid with an unrelated mesh.
4. Keep stable references to generated topology. Do not persist raw OCCT face/edge array indices as durable references. Use a persistent naming/reference strategy and report ambiguous or broken references.
5. Imported bodies remain explicit imported/reference features; do not fabricate editable history for imported geometry.

## 6. Sketcher and constraint solving

Sketches are 2D parametric entities on a plane with explicit coordinate frame and units.

Initial geometry: point, line, arc, circle; add polyline/rectangle and construction geometry as compositions of these primitives.

Initial constraint families:
- Coincident, horizontal, vertical, parallel, perpendicular, tangent, equal.
- Concentric, point-on-object, midpoint, symmetry, fixed/lock.
- Distance, horizontal/vertical distance, angle, radius, diameter.

Solver output must include status, remaining degrees of freedom, residual/error, conflicting constraint IDs, and diagnostics. UI states: under-constrained, fully constrained, over-constrained, inconsistent, and solver failure.

Constraints are first-class persistent objects. Dimensions are constraints with display metadata, not detached annotations. Solver choice is an implementation decision to be benchmarked against required geometry/constraint coverage; do not embed a solver choice into the document format.

A sketch edit is a command transaction. Downstream features become dirty only after a valid sketch state is accepted.

## 7. Unified CAD Command/API

Every modeling action enters through one typed command dispatcher. UI buttons, keyboard shortcuts, future scripting, AI Agent, and MCP all call the same command contracts.

Command envelope:
- command ID and schema version
- document/session ID
- typed operation and typed arguments
- explicit unit context
- referenced object IDs / selection context
- execution mode: validate, preview, or apply
- idempotency/correlation ID where external callers need it

Command result:
- success/failure and structured diagnostics
- created/updated/deleted object IDs
- geometry/feature revision
- preview artifact or transaction ID
- undo token / history reference

Command pipeline:

`parse → schema validation → capability/policy checks → dependency checks → preview or transaction → kernel operation → topology/geometry validation → commit → history/event`

The dispatcher owns transactions, undo/redo, cancellation, and error normalization. UI and agent code must not implement private geometry paths.

## 8. AI Agent and MCP

AI is an untrusted planner and command client, not a geometry kernel.

Agent workflow:

`user intent → context selection → typed request → feature plan → plan validation → command preview → geometry validation → explicit approval → apply transaction → audit/history`

MCP exposes a curated subset of the same CAD Command API. Tools should be task-level and typed, for example:

- inspect_document / inspect_selection
- create_sketch / add_sketch_geometry / add_constraint
- create_extrude / create_revolve / apply_boolean
- edit_feature_parameters / suppress_feature / recompute
- preview_command / validate_model / apply_transaction
- create_drawing / add_drawing_view / export_drawing

Tool contracts must declare units, accepted object kinds, required permissions, side effects, and whether the operation is preview-only or mutating. Read tools are separate from mutating tools. Mutations require a preview/validation and explicit approval unless the user has deliberately configured a narrower trusted automation policy.

MCP is a transport adapter over the command dispatcher, not a second CAD API. Provider credentials and MCP transport settings remain runtime configuration and are never committed.

## 9. Automatic engineering drawings

The drawing subsystem is a first-class parametric document component.

Core entities:
- DrawingDocument, Sheet, Template, DrawingView, SectionView, DetailView.
- View orientation, projection method, scale, hidden-line mode, and model reference.
- Dimension, leader, centerline, datum, note, tolerance, symbol, table, title block.
- Model-to-view association and drawing revision/update state.

Generation pipeline:

`model revision → view definition → OCCT HLR/projection → drawing curves → annotation/layout → validation → export`

MVP:
1. Sheet/template and units.
2. Front/top/side/isometric projected views.
3. Hidden-line and visible-line representation.
4. Basic linear, angular, radius, and diameter dimensions.
5. Centerlines, notes, title block, and scale.
6. PDF and DXF output through verified exporters.

Next:
- Section/detail views, ordinate/baseline dimensions, GD&T and standards profiles, BOM/parts list, automatic placement, drawing update/review.

Dimensions and view geometry must remain associative. If a referenced model feature changes or disappears, mark affected drawing entities stale/invalid and request repair; never silently leave misleading dimensions.

## 10. Persistence and interoperability

The native `.rai` project format must be versioned and serialize:
- native parametric document and stable IDs
- sketches, constraints, expressions, feature graph, suppression and recompute state
- imported source references/provenance and optional embedded source data
- drawing sheets, views, annotations, templates and associations
- units, tolerances, materials, display settings, and document metadata

Do not serialize raw process pointers. Kernel B-Reps may be cached as rebuildable artifacts with explicit kernel/schema version metadata; the feature definitions remain authoritative.

Import adapters continue to feed the imported-source domain through cad-IR. Exporters consume validated command/document results. STEP remains on the standalone OCCT path unless a future adapter is explicitly adopted.

## 11. Proposed RAi source layout

This is the target layout, not a claim that these modules already exist:

```text
src/
  app/                 # desktop lifecycle, workspace composition
  ui/
    workspace/         # document, viewport, docks, ribbon
    feature_tree/      # native feature tree UI
    sketcher/           # sketch canvas, constraints, dimensions
    properties/         # parameter/property editor
    ai_workspace/       # prompt, plan, preview, approval
    drawing/            # sheets, views, annotations
  application/
    commands/           # command contracts, dispatcher, handlers
    transactions/       # preview, commit, rollback, undo/redo
    sessions/           # document/session state
  cad/
    document/           # CadDocument, object IDs, serialization
    features/           # feature definitions and graph
    sketch/             # geometry, constraints, solver interface
    parameters/         # expressions, units, tolerances
    recompute/          # dirty propagation and rebuild scheduler
    topology/           # persistent topology references
    backend/
      mod.rs             # kernel-neutral backend contract
      cadrum/            # OCCT/cadrum adapter
    drawings/            # drawing model, projection, annotations
  import/
    cad_ir/              # one cad-ir-consumer integration boundary
  ai/
    agent/               # orchestration and planning
    providers/           # provider-neutral adapters
    policy/              # capabilities, approval, permissions
    mcp/                 # MCP server/client adapters over commands
  persistence/           # .rai schema, migrations, project IO
  diagnostics/           # structured errors, logs, audit trail

cad-ir-consumer/         # sole format-neutral import consumer
docs/
  ARCHITECTURE.md
  ROADMAP.md
  CAD_WORKSPACE.md
  AI_MODELING_ENTRY.md
  MIGRATION_STATUS.md
```

Do not split the current monolithic `main.rs` by arbitrary line ranges. Extract modules by domain boundaries, preserving behavior at each step. The current main.rs remains the compatibility shell until a focused extraction can be made and reviewed.

## 12. Delivery sequence and acceptance gates

### Phase 0 — Architecture baseline
- Freeze the boundaries and target document model.
- Inventory existing Navifuse CAD capabilities and selectively port only non-coordination fixes.
- Keep the current app runnable; no speculative feature implementation.

### Phase 1 — Native document + command core
- Define stable IDs, CadDocument, typed command envelope/result, transactions, undo/redo, and versioned .rai persistence.
- Acceptance: commands can create/edit/delete a simple native object through one dispatcher; save/reopen preserves IDs and state; failures roll back.

### Phase 2 — Feature Tree + deterministic recompute
- Add dependency graph, feature state, dirty propagation, suppression, parameter editing, and first primitive features.
- Acceptance: editing an upstream parameter recomputes descendants deterministically and reports broken references.

### Phase 3 — Sketcher + solver
- Add 2D geometry, constraint objects, solver interface, DOF/status diagnostics, and sketch-based extrusion/revolution.
- Acceptance: under/fully/over-constrained sketches behave predictably; feature history survives save/reopen.

### Phase 4 — Unified API + scripting/MCP
- Stabilize command schemas; expose read-only inspection first, then preview-only, then approved mutation tools.
- Acceptance: UI and MCP produce identical command results for the same typed operation; unauthorized mutations are rejected.

### Phase 5 — AI Agent
- Implement plan-only agent, capability validation, preview, approval, and audit history; connect a model provider only after provider/privacy decisions.
- Acceptance: malformed or unsupported plans cannot mutate the document; every applied change maps to a command transaction.

### Phase 6 — Automatic drawings
- Add associative projected views and basic dimensions, then sections/details and standards-aware annotation.
- Acceptance: changing a referenced feature marks drawing views/dimensions for update and export reflects the accepted model revision.

## 13. Explicitly deferred

- Reintroducing Navifuse coordination/review features.
- Editing cad-IR or moving OCCT/frontend responsibilities into it.
- AI-generated source-code execution.
- A provider-specific AI implementation before provider/deployment decisions.
- A guessed solver/kernel dependency before a capability benchmark.
- Claiming full standards-compliant detailing before standards, symbol libraries, and validation are implemented.


## Implementation status update — 2026-12-10

The first native domain slice has been added under `src/cad/`:

- `document.rs` owns versioned document/body records, feature graph validation, deterministic topological ordering, suppression checks, and dirty propagation.
- `feature.rs` owns typed feature definitions and persistent topology-reference records.
- `sketch.rs` owns sketch geometry and constraint data contracts.

A first narrow vertical slice is now wired: global-XY rectangular Sketch → parameterized Extrude feature graph → OCCT `BRepPrimAPI_MakePrism` exact rectangular prism → viewport tessellation, with parameter edit/rebuild, undo/redo, and versioned .rai save/reopen. The current adapter uses the existing Solid::cube exact-solid primitive for the axis-aligned rectangle; it is not yet a general arbitrary-wire prism operation. The next kernel step is to implement verified closed-wire/face construction and a general profile extrusion adapter, then add sketch solving and a native Feature Tree editor. Build/runtime verification remains pending an explicit request.


## Native modeling follow-up (2026-12-10)

- Replaced the temporary box primitive with an actual closed profile created by cadrum `Edge::polygon` and a `Solid::extrude` operation backed by OCCT `BRepPrimAPI_MakePrism`.
- Added B-Rep validity, topology-count, and exact-volume assertions to the native modeling test.
- Added native STEP export through cadrum's STEP writer and a Part 21 header regression test (not executed).
- Made undo/redo transactional: candidate feature snapshots are rebuilt before the active document or history stacks are mutated. Added failure-path tests (not executed).
- Build and tests remain intentionally unrun; no workflow was created.
