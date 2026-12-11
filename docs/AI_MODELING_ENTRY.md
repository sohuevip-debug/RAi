# RAi AI modeling entry and architecture plan

## Product intent

The complete platform architecture, including Feature Tree, sketch solver, unified CAD Command API, AI/MCP boundary, and associative drawings, is specified in [ARCHITECTURE.md](ARCHITECTURE.md).

AI should help create editable CAD geometry from engineering intent, not merely produce a mesh or an image. The AI workflow must remain subordinate to the CAD document, geometry kernel, validation, and user approval.

The current ribbon entry has a deterministic plan/preview/apply workflow. The local parser accepts rectangular extrusion, a positioned circular blind Pocket, numbered holes, linear hole patterns, and full-circle hole patterns (2–16 holes). Pattern prompts expand into an ordered Extrude → Pocket → Pocket chain; each generated Pocket owns an independent Sketch and targets the preceding solid. This is deliberately an expanded feature history, not yet a native Pattern feature with shared count/spacing parameters. Linear patterns define count, spacing, X/Y direction, and start point; circular patterns define count, pitch radius, start angle, and optional center (origin by default). A rectangular Pocket is represented by one closed four-line sketch and one native Pocket feature, with optional center offset and rotation. A counterbore is represented by two coaxial native Pocket features: a smaller, deeper pilot hole followed by a larger, shallower cut that creates the flat shoulder. The parser requires the pilot depth to exceed the counterbore depth and validates the larger diameter against the base boundary. A rounded slot is represented by one closed sketch with two straight sides and two exact semicircular end arcs; its total length includes the end caps, width is the cap diameter, and direction angle is measured counter-clockwise from global +X. The planner validates length units, base boundaries, hole overlap, and Pocket depth before preview. The native modeling session validates the chain, rejects branching, supports failure-atomic Pocket batches with per-feature undo, and edits any selected Pocket by stable feature ID while recomputing downstream features transactionally. Selection-aware Fillet/Chamfer prompts consume only persistent edge references already captured from the active native B-Rep selection; they reject missing selections and never infer topology from transient edge indices. Length dimensions accept explicit mm/cm/m units or a declared global unit and are normalized to millimetres; circular pattern start angles require an explicit degree unit. The command plan previews on an isolated session clone and requires explicit user approval before applying. No cloud/local LLM provider is connected.

## User entry

The `AI建模` ribbon tab opens the AI Modeling Workspace. The eventual workspace should have five areas:

1. **Prompt and requirements** — natural-language request plus structured fields for dimensions, units, tolerances, material, standards, and constraints.
2. **Context** — optional references to selected model, selected faces/edges, active document, and user-supplied files. Context inclusion must be visible and user-controlled.
3. **Plan** — a reviewable feature plan with parameters, dependencies, assumptions, and unresolved questions.
4. **Preview** — isolated geometry preview with validation results and a clear diff against the active document.
5. **Approval and history** — explicit Apply / Cancel, generated-operation history, and undo/redo integration.

The prompt panel must never silently apply geometry. Missing units, ambiguous dimensions, invalid Pocket radius/depth, missing topology selection, invalid constraints, or unsupported operations must stop generation or request clarification.

## RAi-side module boundaries

When implementation begins, keep the AI integration in RAi, outside `cad-IR` and `cadrum`. A proposed internal layout:

- `src/ai/provider/`: provider-neutral interface and provider adapters. Credentials are runtime secrets, never source files or committed configuration.
- `src/ai/request.rs`: typed modeling request, explicit units, tolerances, constraints, and reference context.
- `src/ai/planner.rs`: converts a request into a declarative, schema-validated feature plan. It does not call OCCT directly.
- `src/ai/operations.rs`: allowlisted CAD operations implemented using verified RAi/cadrum capabilities.
- `src/ai/preview.rs`: builds in an isolated preview/session and returns geometry plus diagnostics.
- `src/ai/approval.rs`: validates the diff and applies only after explicit user confirmation.
- `src/ai/history.rs`: stores request, plan, validation, approval, and undo linkage.

This is a proposed boundary, not a commitment to create all files immediately.

## Execution pipeline

`User intent → typed request → feature plan → capability check → isolated CAD preview → geometry validation → user approval → document transaction → undo/history`

### Trust and safety constraints

- Treat model output as untrusted data. Validate schemas, numeric ranges, units, topology assumptions, and operation dependencies.
- AI may propose operations; only RAi's deterministic operation layer may execute them.
- Never allow arbitrary generated Rust, C++, Python, shell, or direct kernel pointers to run as modeling instructions.
- Keep preview changes isolated from the active document.
- Apply changes as a transaction with rollback on failure.
- Preserve source model data and imported IR provenance. Generated features must be tracked separately from imported source hierarchy.
- Ask for clarification rather than guessing units, tolerances, standards, or missing dimensions.
- Keep provider credentials outside Git and avoid sending model data to external services without user consent.

## MVP sequence

1. **Entry shell** — complete the ribbon/window shell and establish the request/context/plan/preview layout. Complete.
2. **Plan-only mode** — typed request and deterministic local prompt grammar for rectangular extrusion; explicit units, range validation, visible assumptions, and parameter handoff to the native modeling editor. Implemented as a narrow MVP; no LLM provider is connected.
3. **Deterministic primitive operations** — implement only operations whose cadrum/OCCT support and validation have been verified. Start with simple solids and explicit dimensions.
4. **Feature operations** — add sketch/extrusion/revolution and Boolean workflows only after their parameter and topology semantics are defined.
5. **Transactional apply** — add preview diff, explicit approval, rollback, and undo/history.
6. **Provider integration** — choose a provider only after deciding cloud/local deployment, privacy, latency, cost, and credential management.

## Not in scope for the initial AI MVP

- Training or fine-tuning a foundation model.
- Arbitrary code execution generated by an LLM.
- Autonomous edits to the active document.
- Replacing cad-IR, cadrum, or the OCCT geometry kernel.
- Treating a generated triangle mesh as an editable parametric CAD feature.
- Coordination, clash review, BCF, TimeLiner, or revision comparison.


## Command execution and isolated preview milestone

- Introduced `cad::command::CadCommand` as a native command boundary. The first supported command is rectangular Sketch → Extrude.
- AI FeaturePlan compiles to a typed allow-listed CadCommand; the AI planner does not call the kernel directly.
- Added isolated preview: clone the NativeModelingSession, execute the command on the clone, validate the OCCT B-Rep, and report volume and bounding box. The live document and undo stack remain unchanged.
- Added explicit Apply after preview. Apply re-executes the same command against the live session through the existing native transaction. A source document revision check rejects stale previews.
- Added command boundary tests for preview non-mutation, transactional apply/undo, and rejection when a new body cannot be created. Tests are authored but not run.


## Multi-step native command plan milestone

- Expanded the allow-listed native command API to cover rectangular extrusion, Revolve, Pocket, Fillet, and Chamfer. Topology-dependent commands require explicit persistent edge references; the planner never guesses edge indices or topology.
- Added ordered `CadPlan` with per-step B-Rep validity, volume, bounding-box, and document-revision results.
- Preview executes the complete sequence on a cloned `NativeModelingSession`; failure at any step leaves the active session untouched.
- Apply requires the same command list and source document revision as the preview. It replays the reviewed sequence on a clone and replaces the active session only after every step succeeds.
- Successful commands preserve native per-feature undo entries. A failed batch does not alter the original document or undo/redo history.
- The deterministic local parser now generates rectangular extrusion, single/numbered Pocket, stepped counterbore, native linear and circular hole-pattern plans, plus selection-aware Fillet/Chamfer plans. Linear and Circular Pocket Pattern are shared-parameter native features; multi-body and non-XY patterning remain future work. Slot Pocket is currently one native Pocket with an editable four-curve sketch. Multi-operation language understanding beyond this allow-listed grammar and an LLM provider are not yet implemented.
- Static code review only; builds and tests have not been run for this milestone.


### Native linear Pocket Pattern

A linear hole pattern is stored as one `LinearPocketPattern` feature instead of N independent Pocket nodes. Its seed sketch is persisted once; count, spacing, direction and depth drive recompute. The current native implementation supports 2–128 instances along a normalized XY direction, applies each cut sequentially through the OCCT kernel, and participates in feature-tree inspection, save/load, undo/redo and terminal deletion. The AI linear-hole command compiles to this native feature; circular-hole commands also compile to a native `CircularPocketPattern` feature, rotating the seed sketch at equal angular intervals around a stored center. A transactional parameter-edit API updates the seed sketch/count/spacing/direction/depth and recomputes dependent features. The feature tree shows its parameters, but a dedicated ribbon editor is not yet connected.


### Native circular Pocket Pattern

A circular hole array is stored as one `CircularPocketPattern` node. It persists the seed sketch, count, center and depth; recompute rotates all sketch geometry around the center in equal angular increments. The API exposes parameter read/edit operations, with downstream recompute and rollback on failure. Save/load, feature-tree display, undo/redo and terminal deletion are included. Linear and circular pattern nodes can be chained in either order. Current scope is a single Body and Global XY plane.


### Native Pattern Feature Inspector

The model-tree inspector exposes editable parameters for selected native Linear Pocket Pattern and Circular Pocket Pattern nodes. Loading a pattern copies its persisted seed sketch and dimensions into an edit draft without mutating the document. The editor supports seed-profile text, pocket depth, and instance count; linear patterns additionally expose spacing and XY direction, while circular patterns expose the XY center. Applying the draft calls the corresponding transactional modeling API, recomputes downstream features, and records undo history. A failed parse, validation, or downstream recompute leaves the original model unchanged. Cancel discards the draft. The editor remains scoped to the existing single-Body XY sketch-pattern implementation; it does not imply arbitrary 3D pattern support.

Terminal Linear/Circular Pocket Pattern nodes can also be suppressed and restored from the feature inspector. Suppression preserves the pattern node and owned seed sketch while moving the Body tip back to the pattern input; restoration recomputes the pattern transactionally. This toggle is intentionally limited to the current Body tip (no downstream features), so intermediate pattern changes cannot silently invalidate dependent features. Undo/redo records both transitions.
