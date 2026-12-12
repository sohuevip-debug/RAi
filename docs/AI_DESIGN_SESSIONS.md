# RAi mechanical design sessions

Status: engineering-session lifecycle, workbench review controls, append-only local snapshots, native CAD-plan approval gate, OCCT-backed geometry evidence, and revision-based stale invalidation are implemented in source. Build/runtime verification has **not** been run.

## Architectural boundary

A design session records engineering intent, review decisions, and evidence. It does not own geometry and does not replace the native `CadDocument`, Feature Tree, command dispatcher, `cadrum`, or OCCT.

All geometry creation and recomputation remain on RAi's existing native modeling/evaluator path backed by OCCT. The AI layer may interpret requirements and prepare typed native commands; it must not introduce a second geometry kernel, duplicate B-Rep model, or format-specific geometry implementation.

The session model is provider-neutral. No external LLM provider, FreeCAD runtime, PostgreSQL, Neo4j, or cloud service is required by this lifecycle.

## Engineering requirements

`EngineeringRequirements` records purpose, operating sequence, optional dimensional envelope with explicit mm/cm/m/in units, interfaces, loads with units/directions/conditions, motion, material, environment, standards, manufacturing, maintenance, safety constraints, acceptance criteria, and unresolved questions.

Validation rejects non-finite/invalid dimensions and loads. Missing engineering facts are not silently defaulted. Unresolved questions block submission for review. A recorded standard, material, load, or safety constraint is user-supplied design intent; recording it is **not** proof of compliance.

## Lifecycle

```text
Draft
  -> AwaitingReview
      -> Rejected
      -> Approved
          -> Applied
              -> Validated
              -> Stale (observed native document revision/hash change)
```

- Requirement edits increment a requirements revision and clear prior review.
- Only an explicitly reviewed/approved session may pass the AI workbench Apply gate.
- After the native command plan is committed, RAi binds the session to native document ID, revision, and SHA-256 of the canonical serialized `CadDocument` JSON snapshot.
- OCCT evidence is accepted only when its document ID, revision, and snapshot hash match the applied binding.
- The UI observes the native document revision and marks an applied/validated session stale when that revision changes.
- The revision observer is lightweight: it relies on every committed native edit advancing the revision counter. It does not independently hash the document on every UI frame.

## Typed native plan graph

The AI Apply path now validates a typed dependency graph before committing a preview. The graph is derived from `ModelingIntent`; it does not generate geometry or replace `CadPlan`/OCCT.

- Base sketch precedes extrusion; cut sketches and pocket features are ordered after the body they consume.
- Multi-pocket requests become a serial feature history, preserving the dependency of each subsequent cut on the preceding feature.
- Loft requires at least two sections; each section sketch is an explicit dependency of the Loft feature, and Z coordinates must be strictly increasing.
- Boolean plans explicitly model the base solid and tool solid as separate inputs to the Boolean result.
- Fillet/chamfer require explicit selected native edge references; the planner does not infer edges from transient indices.
- Numeric inputs are checked for finite positive dimensions, pocket depth limits, profile containment, and rotated cut-profile bounds before native Apply.

The graph builder is a preflight contract, not a second executor. The existing native command plan remains authoritative for feature creation, dependency resolution, recomputation, transactions, and OCCT shape validity. The current graph models the supported typed intent set; it is not yet a general-purpose arbitrary feature DAG editor.


## Native CAD agent context and edit proposals

The agent-facing native tool adapter now exposes a read-only snapshot containing document identity/revision, Body ownership and tips, ordered Feature Tree dependencies/downstream links, feature kinds/suppression state, and named parameter expressions.

Edits are represented as inert proposals bound to the exact document ID and revision. A proposal must be explicitly approved before it can execute. Applying it rechecks document identity and revision, then delegates to the existing `NativeModelingSession` parameter-expression APIs. Those APIs validate dimensional expressions, dirty dependent features, recompute through the native evaluator/OCCT, and roll back on recompute failure.

The adapter intentionally does not expose arbitrary document JSON mutation, raw B-Rep mutation, shell commands, filesystem access, or an independent geometry executor. A stale proposal is rejected rather than rebased silently. This is a local in-process tool contract; a network-facing agent protocol, provider integration, permission UI, and audit log are not implied by this module.


### Atomic multi-feature edits

The native modeling session now accepts a batch of feature parameter-expression changes. It validates every target before mutation, rejects duplicate field edits, computes the transitive downstream dependency closure, marks affected features dirty, increments the document revision once, and performs one document-wide native recompute. The batch creates one undo entry. If validation or OCCT recompute fails, the entire document is restored and redo history is preserved.

The AI adapter exposes this as `NativeFeatureEditBatch`: it captures the document ID/revision, reports the changed features plus their downstream impact, requires explicit approval, rejects stale proposals, and delegates to the native batch API. It does not bypass the native evaluator or provide arbitrary FeatureDefinition replacement. This is the first atomic edit path; mixed named-parameter and feature-definition edits, UI review diffs, and provider-driven autonomous planning remain future work.

## OCCT geometry evidence

The AI apply path uses `NativeModelingSession::current_body_solids()`, which routes through RAi's existing document-body evaluator and OCCT-backed feature outputs. It does not create a parallel kernel.

The validator currently requires:
- A non-empty document Body collection.
- Exactly one evaluator output solid for every document Body.
- A valid OCCT B-Rep for each output solid.
- Finite, positive volume for each solid and finite positive total volume.
- Finite, non-degenerate bounds and dimensions on all three axes.

The report now retains per-Body ID, volume, bounds minimum/maximum, and axis dimensions, in addition to aggregate counts and volume. Evidence SHA-256 is calculated over the canonical serialized **native document definition**, not over raw OCCT B-Rep bytes. OCCT geometry is recomputed from that document through the native evaluator.

These checks establish basic geometric integrity only. They do not establish structural strength, fatigue life, tolerances, manufacturability, material suitability, standards compliance, safety, or FEA correctness. Those require separate domain-specific solvers, qualified inputs, and review workflows. The validator's one-output-solid-per-Body assumption must be revisited if RAi later supports legitimate multi-solid or intentionally empty Bodies.

If applying a native plan succeeds but validation fails, the geometry may already have been committed; the UI must report validation as incomplete and must not imply that the operation was rolled back. The current evidence record is a provenance/status record; the detailed metrics are returned in the in-memory report and are not yet persisted as a separate report artifact.

## Design lessons

`DesignLessonCandidate` requires a reusable problem, design decision, applicability, prevention action, evidence IDs, and search terms. Acceptance validates required fields. The current implementation provides a candidate contract only: it does not automatically extract lessons, persist an approved knowledge base, upload customer data, or publish project knowledge.

Do not promote project-private or unsupported claims as reusable lessons. Any future shared knowledge store needs explicit user approval, provenance, access control, and customer-data isolation.

## Local persistence and security boundary

`DesignSessionStore` writes append-only JSON snapshots under an application-selected data root:

```text
<application-data>/design-sessions/<session-id>/00000000000000000001.json
```

Session IDs are restricted to ASCII letters, digits, hyphens, and underscores. Snapshot files use exclusive creation and are flushed to disk; previous snapshots are not overwritten. Windows uses the per-user `%APPDATA%/RAi/design-sessions` root, with a home/temp fallback elsewhere.

This is local per-user persistence, not encrypted storage, a multi-user database, or a synchronization service. It assumes the application-data root is trusted and controlled by the current user. Sensitive customer requirements should not be placed in shared folders without an explicit access-control design.

## Workbench integration

The AI modeling workspace exposes controls to create a session from the current request, submit requirements for review, approve/reject, save append-only snapshots, and restore the latest snapshot. The natural-language request is recorded as purpose; the app must not pretend it extracted unprovided loads, materials, standards, or dimensions.

Supported parsed modeling intents can create a design session and record only dimensions that the parser actually knows. Unsupported or selection-dependent intents must not receive fabricated envelope dimensions. The native Apply action is gated on explicit approval and uses the existing native command/transaction and OCCT execution path.

## Explicitly not complete

- Build, unit-test, GUI runtime, and end-to-end verification have not been run. The new dependency-graph tests are source additions only until explicitly executed.
- A real LLM/provider integration and robust natural-language requirement extraction are not implemented by these lifecycle contracts. The new native context/edit adapter is an in-process tool contract, not a connected agent runtime.
- The current parser is deterministic and limited to its supported command grammar; it is not a general mechanical-design reasoning engine.
- Requirement envelopes are not yet universally compared against measured OCCT bounds with tolerance-aware acceptance rules. The current graph performs preflight geometric plausibility checks, not final dimensional acceptance against the recomputed solid.
- Structural/thermal/kinematic analysis, standards checking, manufacturing validation, and certified engineering sign-off are not implemented by the OCCT geometry validator.
- Design lesson candidates do not yet have an approved persistent knowledge repository or retrieval/ranking pipeline.
- Detailed per-Body validation metrics are returned in memory but are not yet stored as durable report artifacts.


## Native sketch constraint proposals

RAi exposes a solver-backed `NativeSketchConstraintProposal` for AI-assisted
design intent. A proposal is created against an existing native Sketch and the
current document revision, adds one typed constraint to a copy, validates the
sketch, and runs RAi's configured solver (Zoo EZPZ with the existing MitCad
fallback). The proposal records solver diagnostics and remains inert until
explicitly approved. Applying it checks document identity/revision, replaces
the existing Sketch feature definition through the native modeling transaction,
and lets the native evaluator recompute downstream features through OCCT.
A failed native recompute follows the existing rollback path. This does not
introduce a second sketch/document model or claim that underconstrained sketches
are fully defined; solver diagnostics remain visible to the caller.


## Provider-neutral agent context brief

`NativeAgentBrief` compacts a captured native context into deterministic, revision-stamped prompt material. It includes document identity/unit, active Bodies, Feature Tree dependencies and downstream links, sketch solver status, named parameters, and explicit context issues. It flags missing Bodies/active Body, solver failures, suppressed features, and dangling feature dependencies so an agent can request clarification rather than inventing targets.

The brief is a read-only projection. It is not a CAD document, does not resolve expressions or generate geometry, and must be refreshed after every document revision. Blocking issues are surfaced to the caller; they do not silently mutate or repair the model.


## Provider-neutral native agent tool dispatch

The agent layer now exposes a closed tool catalog through `src/ai/agent_protocol.rs`:

- `inspect_native_model`: captures the live native document and returns both the complete typed snapshot and the compact `NativeAgentBrief`.
- `propose_feature_parameter_batch`: validates a set of Feature Tree parameter edits and returns an inert, revision-bound `NativeFeatureEditBatch`, including downstream impact.
- `propose_sketch_constraint`: validates an existing Sketch entity reference, runs the native solver against a copy, and returns an inert, revision-bound constraint proposal.
- `propose_native_modeling_plan`: parses a strict RAi modeling request and validates its native Feature dependency graph without creating geometry.
- `validate_native_document`: invokes the existing OCCT-backed native validator and returns per-Body geometry metrics and snapshot-bound evidence.

Each tool has a strict JSON Schema with unknown properties rejected. The dispatcher accepts typed requests after provider-side JSON parsing/schema validation; it has no provider SDK dependency. The catalog is deliberately closed and does not expose shell, filesystem, arbitrary document mutation, raw B-Rep input, or a generic code-execution tool.

**Safety boundary:** dispatching a batch only creates a proposal. The application must present the diff/impact and obtain explicit user approval before calling the proposal's native apply method. The proposal itself rechecks document ID and revision. Validation is read-only and establishes geometric integrity only, not engineering fitness or standards compliance. This protocol is an in-process integration seam; network transport, provider credentials, conversation orchestration, and UI approval wiring remain separate work.


The protocol also provides `parse_native_agent_tool_call(name, arguments_json)`, which independently validates untrusted provider payloads at runtime rather than relying on advertised JSON Schema alone. It rejects unknown tool names, extra properties, malformed types, empty edits, and unsupported feature fields before a typed request can reach the native model adapter.


## Bounded multi-tool agent turns and approval barrier

The native agent protocol now includes a bounded turn orchestrator. A provider adapter can submit up to eight tool calls from one model response; RAi parses each payload again, dispatches only the closed native tool catalog, and records structured per-call results against one captured document ID/revision.

Read-only inspection and OCCT validation calls can complete within the turn. When a feature-edit batch proposal is returned, execution pauses in `AwaitingUserApproval`; all later tool calls are returned as deferred work. The orchestrator never approves or applies the proposal. The UI must display the proposal and downstream impact, obtain explicit user approval, and then call the existing revision-checked native proposal apply method. Deferred calls must be reconsidered after approval/recompute against a fresh document snapshot, not blindly replayed against the old revision.

This creates a safe orchestration boundary for a future provider loop, but it is not itself an LLM client or autonomous engineering solver. Provider transport, conversation state, cancellation, token budgets, and UI review remain integration work.

Tool responses and complete turn results can now be serialized into provider-neutral JSON envelopes. Context results expose compact engineering context and diagnostics; edit proposals expose exact changes and downstream impact with `requires_user_approval=true` and `applied=false`; validation results expose snapshot-bound evidence and per-Body metrics. The turn envelope includes tool-call IDs, document revision, approval-barrier status, and deferred calls, allowing an adapter to feed results back to a model without serializing internal OCCT objects.


## OpenAI-compatible provider transport

RAi now includes a provider transport for Chat Completions-compatible services.
It reads `RAI_AI_API_KEY`, `RAI_AI_MODEL`, and optional `RAI_AI_BASE_URL`
from the process environment (default base URL: `https://api.openai.com/v1`).
The API key is held only in the in-memory client and is not written to project
files, logs, or design-session snapshots. Remote endpoints require HTTPS; HTTP
is permitted only for localhost development servers.

The provider receives only the closed native tool catalog: `inspect_native_model`,
`propose_feature_parameter_batch`, `propose_sketch_constraint`, `propose_sketch_geometry`, `propose_create_sketch`,
`propose_native_modeling_plan`, and `validate_native_document`. The adapter preserves the assistant tool-call
message for the next tool-result round and converts calls into the existing
strict native request parser. Tool schemas are not treated as a security
boundary; runtime parsing remains authoritative. Network calls should run on a
worker thread rather than the egui frame thread.

This transport is a first real provider connection layer, not yet a complete
autonomous agent loop or UI-managed provider settings screen. Model-generated
edits remain proposals and cannot bypass explicit user approval.


## AI workspace provider integration

The AI modeling workspace now has a `发送给 AI 模型` action. It captures the
current native Feature Tree context, submits the request on a background thread,
and processes returned tool calls through the strict native dispatcher. The
provider loop is bounded to five model/tool rounds per submitted request and
provider-side parallel tool calls are disabled so an approval barrier cannot
silently strand sibling calls.

Read-only inspection and OCCT validation results are returned to the model.
A proposed feature-parameter batch is displayed in the workspace with its
changed fields, impacted downstream Features, and source document revision.
The user can explicitly approve-and-apply it through the native transactional
batch API, or reject it. After approval, the model receives a fresh-revision
notice and may continue; stale proposals are rejected by the native API.
Network I/O runs off the egui frame thread. Native CAD dispatch and approved
model recomputation remain on the application thread.

Configure the process environment before launching RAi:
- `RAI_AI_API_KEY`: provider API key (required).
- `RAI_AI_MODEL`: model identifier (required).
- `RAI_AI_BASE_URL`: optional API base URL; defaults to
  `https://api.openai.com/v1`. Use an HTTPS endpoint for remote providers;
  localhost HTTP is allowed for local inference servers.

This is an initial single-user provider workflow. It does not yet include
streaming tokens, persisted conversation history, provider selection UI,
automatic design approval, or arbitrary CAD/script execution.


## Model-generated native Feature plans

The provider tool catalog now includes `propose_native_modeling_plan`. The model
must return a `request_text` string in RAi's deterministic Chinese modeling
grammar, with explicit `mm`, `cm`, or `m` units for every dimension. RAi
parses that text through the existing planner and validates its dependency
graph with `NativePlanGraph`; the tool does not create geometry or mutate the
document.

The application receives the validated `FeaturePlan`, creates a design
session, submits the engineering requirements for review, and displays the
plan in the existing AI workspace. The user must approve the design session,
run the isolated native preview, and explicitly apply the result. The existing
native `CadPlan`/OCCT execution path remains the only geometry implementation.
Selected-edge Fillet/Chamfer is intentionally not exposed through this model
tool because the provider tool cannot invent persistent topology selections.

The current agent supports two distinct proposal classes:
- Existing model edits: revision-bound feature parameter batches, one native
  transactional recompute, and explicit approval.
- New geometry: typed native modeling plan, deterministic parser, dependency
  graph validation, isolated OCCT preview, engineering review, and explicit
  apply.

No model-generated source code, shell commands, arbitrary file operations, or
raw B-Rep payloads are accepted by this tool surface.


After the user approves the generated design session and applies the isolated
native preview, RAi resumes the same provider conversation with the new native
document ID/revision. The agent is instructed to inspect the updated Feature
Tree and validation evidence rather than replaying the previous plan. A pending
model-generated plan disables starting a competing provider turn; clearing the
plan explicitly releases that local guard.


## AI-assisted native sketch constraints

The provider tool catalog includes `propose_sketch_constraint`. The model must
first inspect the native model and use the exact existing Sketch feature ID and
entity IDs returned by RAi. The tool accepts only a closed set of native
constraint kinds and explicit units for dimensional constraints.

RAi constructs a typed `SketchConstraint`, validates entity references and
arity against a copy of the existing Sketch, and runs the configured native
sketch solver. The resulting `NativeSketchConstraintProposal` is bound to the
document ID/revision and remains inert until the user approves it in the AI
workspace. Approval replaces the native Sketch definition through the existing
transaction, then recomputes downstream features through the native evaluator
and OCCT. Rejected, stale, invalid, or unsolved proposals do not mutate the
document. This is a constraint proposal tool, not a free-form sketch editor;
the model cannot invent entity IDs or directly alter geometry.


## AI-assisted native sketch geometry

The provider tool catalog also includes `propose_sketch_geometry`. It adds bounded
batches of points, lines, circles, or arcs to an existing native Sketch. The model
must inspect the document first and use a real Sketch feature ID. Coordinates and
radii are interpreted in millimetres; each entity has a stable caller-supplied ID.

RAi rejects malformed geometry, duplicate IDs, non-finite coordinates, invalid
radii/arc ranges, and batches outside the 1–128 entity limit. It validates and
solves the candidate Sketch on a copy. The resulting proposal is revision-bound
and inert until explicit user approval. Approval replaces the native Sketch via
the existing document transaction and invokes downstream recompute through the
existing evaluator/OCCT path. This does not introduce a separate sketch engine,
and it does not infer constraints automatically. This geometry-edit tool targets an existing Sketch; new native Sketch Features are created through the separate `propose_create_sketch` approval workflow.


## AI-created native Sketch Features

The `propose_create_sketch` tool creates a new Sketch Feature on an existing
native Body. It requires a real Body ID from model inspection, a unique Feature
ID, a name, and either a global XY/YZ/ZX plane or an existing document-owned Datum Plane ID (`datum:<id>`). Datum-backed proposals are solved in the resolved world frame but persist the stable plane reference, so changing the Datum Plane can drive downstream recompute. Geometry is parsed by
the same strict point/line/circle/arc parser used for edits to existing sketches.

RAi validates and solves the candidate definition before it can be approved.
The approval action calls `NativeModelingSession::create_sketch_on_body`, which
inserts a normal `FeatureDefinition::Sketch` node into the existing Body history
as one undoable document transaction. It does not create a second sketch store
or produce solid geometry. The new Sketch is now a first-class native Feature
Tree object; solid-producing operations remain separate native operations that
must declare their dependencies and use the existing OCCT evaluator.

## Existing Sketch to native solid feature

The native modeling layer now supports consuming a first-class Sketch Feature by stable ID instead of copying its SketchDefinition into a second node:

- create_extrude_from_sketch_feature creates the first solid-producing Extrude on a Body that contains one or more Sketch Features but no solid history.
- create_revolve_from_sketch_feature creates the first Revolve from an existing Sketch Feature under the same Body.
- create_pocket_from_sketch_feature appends a Pocket to the current solid Tip and references the existing Sketch Feature directly.

Each operation verifies Sketch type and Body ownership, persists the real profile dependency in FeatureDefinition, performs a native document transaction, and recomputes through the existing evaluator/OCCT path with rollback on failure. Undo removes the solid feature while retaining the pre-existing Sketch. These are native modeling APIs; the closed AI provider tool catalog does not yet expose dedicated Extrude/Revolve/Pocket-from-Sketch calls, so this work does not claim that the LLM can invoke these operations directly yet.



## AI tool: Sketch-driven solid feature proposal

The closed provider catalog now includes propose_sketch_solid_feature for Extrude, Revolve, and Pocket from an existing native Sketch Feature. The request must identify a real Body and Sketch Feature returned by native inspection. Extrude and Pocket values are millimetres; Revolve values are degrees and require both a world-space axis and a sketch-local axis. Pocket extent is explicitly blind or through_all. The runtime parser rejects extra fields, partial axes, invalid units/values, and unsupported operation combinations.

The dispatcher returns a NativeSketchSolidProposal bound to the current document ID and revision. It is inert until the user approves it in the AI workspace. Approval rechecks the document binding and delegates to the corresponding NativeModelingSession API; Feature Tree dependency creation, document transaction, rollback, and OCCT recompute remain in the native modeling layer. The provider never receives direct document mutation or B-Rep write access.
