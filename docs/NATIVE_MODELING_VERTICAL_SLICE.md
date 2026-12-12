# RAi native contour modeling vertical slice

Status: implemented in source; build/runtime verification has not been run.

## Current modeling path

1. Open **AI建模 → 原生参数化建模**.
2. Define one or more closed wires on the global XY sketch plane.
3. RAi builds an independent native Sketch feature and Extrude feature in its own `CadDocument`.
4. The profile evaluator groups unordered line/arc entities into closed wires by endpoint connectivity, recognizes standalone circles as closed wires, samples curves for planar containment/intersection classification, and computes exact analytic signed area for lines, arcs and circles.
5. Topology classification requires exactly one outer boundary and supports any number of direct inner holes. Outer wire orientation is normalized counter-clockwise; hole wires clockwise.
6. RAi sends exact OCCT line, three-point arc and circle edges to the pinned cadrum/OCCT `Solid::extrude` path. The resulting B-Rep is checked for validity and its volume is compared with analytic net profile area × extrusion depth.
7. Undo/redo, `.rai` save/open and STEP export all rebuild from the persisted Sketch geometry; failed edits restore the accepted document and leave history unchanged.

## Profile editor syntax

All dimensions are millimetres. The editor accepts legacy polyline input and explicit curve records:

- Legacy: one `x,y` vertex per line; RAi closes the final segment.
- Line: `L,x1,y1,x2,y2`
- Circular arc: `A,cx,cy,r,start_degrees,end_degrees` (signed angular sweep; endpoints must connect to adjacent entities).
- Full circle: `C,cx,cy,r` (standalone closed wire, suitable for a circular hole).

Example: a 100 × 100 square with a Ø20 through-hole:

```text
L,0,0,100,0
L,100,0,100,100
L,100,100,0,100
L,0,100,0,0
C,50,50,10
```

A mixed line/arc example can define a semicircular crown by connecting line endpoints to the arc's angular endpoints.

## Implemented topology and geometry

- The current base creation path produces one native Body, one Sketch and one Extrude feature. The evaluator supports Revolve, placed-frame Pocket, serial Fillet and Chamfer modifiers. Revolve and Pocket have native session/UI commands. Fillet and Chamfer now also have session commands and viewport multi-edge selection, with transactional OCCT recompute.
- Multiple disconnected closed wires in one sketch, with automatic endpoint-based loop assembly.
- Mixed straight-line and circular-arc loops; standalone full-circle loops.
- One outer material boundary plus multiple direct inner holes.
- Clockwise and counter-clockwise input are both accepted; output wire orientation is normalized for OCCT face construction.
- Detects open chains, zero-length edges, zero-area loops, self-intersections, sampled wire-to-wire crossings/touching, holes outside the outer boundary, and multiple disjoint outer boundaries.
- Rejects nested islands (a material island inside a hole) for now; these should become separate Bodies/solids.
- Finite coordinates/radii bounded by the current 1,000,000 mm model range; positive finite extrusion depth.
- Exact OCCT B-Rep extrusion, B-Rep validity check, analytic area/volume check, transactional edits, undo/redo, versioned JSON `.rai` persistence, STEP export.
- Tests authored for mixed arc loops, one and multiple circular holes, topology rejection, persistence and transactional behavior. Tests have not been executed.



## Native Revolve vertical slice

- The native modeling session now creates and edits a typed `FeatureDefinition::Revolve` using the existing RAi-owned feature evaluator and cadrum/OCCT kernel boundary.
- The Revolve document is a single Body with a Sketch input and a Revolve tip. Its axis origin, axis direction, and angle are persisted as native feature parameters; the angle is stored in degrees.
- The UI provides an independent profile editor, current XY-plane axis origin/direction controls, and a 0–360° angle control. The session/evaluator also accept translated or oblique `Placed` sketch frames when the world-space axis lies in the sketch plane; the UI has not yet exposed arbitrary-frame axis picking. The same command creates a new Revolve or transactionally updates the existing Revolve.
- Successful edits are recomputed before commit and participate in undo/redo, `.rai` save/open, full recompute, and STEP export. Failed validation or kernel recompute restores the prior document and history.
- Current scope: one closed profile on GlobalXY or an explicit `Placed`/document-owned `Datum` sketch frame, one straight world-space axis lying in the resolved sketch plane (persisted as a 3D origin and direction), and a single Revolve base feature. Datum-based creation resolves the plane for validation while preserving the stable Datum reference in the Sketch feature; because the axis is currently world-space, moving its parent Datum may make the axis non-coplanar and correctly fail recompute rather than silently relocating it. Serial downstream Fillet/Chamfer modifiers are supported through the same persistent-edge and full-chain recompute path. Support-face sketch placement and automatic self-intersection/axis-contact diagnostics remain future work.
- Regression tests cover a full 360° annular cylinder, JSON and `.rai` save/open rebuild, partial-angle parameter editing, undo/redo, and invalid axis/angle rollback. They have not been executed.

## Native Pocket vertical slice

- The native modeling window now exposes a separate Pocket profile editor and cut-depth parameter.
- A Pocket is persisted as its own typed `FeatureDefinition::Pocket`, referencing the base solid feature and an independent Sketch feature. It does not overwrite the base Sketch or mutate imported cad-IR data.
- The kernel adapter builds an exact OCCT cutter from the Pocket sketch on its resolved plane and applies a Boolean difference. GlobalXY preserves the established top-face / -Z behavior; canonical YZ and ZX planes cut along their positive normal, while explicit Placed and Datum frames cut along their negative normal. The result must be a valid B-Rep with a strictly reduced positive volume.
- The current scope is one Pocket on the supported single-body feature chain. GlobalXY, canonical YZ/ZX, explicit Placed frames, and document-owned Datum Plane sketches are supported. Blind depth is finite, positive, and bounded against the target body's bounding-box diagonal; Through All derives a cutter length from that diagonal.
- Pocket parameter edits retain any serial downstream Fillet/Chamfer features and recompute the complete chain. Persistent edge references are re-resolved against the edited upstream result; stale or ambiguous references cause an atomic rollback rather than silently dropping or bypassing downstream features.
- Editing the base Sketch/Extrude inputs also recomputes the full supported Pocket and modifier chain. Existing downstream nodes are retained; topology-dependent operations must still resolve their persistent references or the upstream edit is rolled back.
- Blind and Through All are now persisted Pocket extent modes. Through All builds a cutter longer than the target solid's bounding-box diagonal and lets OCCT perform the final Boolean cut; the nominal legacy depth field remains for backward-compatible document shape but is not used to limit a Through All cut. The native command boundary exposes `CreateThroughAllPocket` and the Feature Tree labels the mode explicitly. The UI command changes to **创建 / 更新 Pocket** when the base extrusion exists or a Pocket is already present. Updating replaces only the Pocket sketch/depth inputs and recomputes the Boolean result; it does not rewrite the source extrusion sketch. Selecting persistent OCCT support faces, Up To Face termination, repeated Pocket chains, and multi-body targets are not implemented.
- Pocket creation and parameter editing are transactional: failed validation or Boolean recompute restores the accepted document and does not change undo/redo history. Successful Pocket features participate in `.rai` save/open, full recompute, STEP export, undo and redo.
- Regression tests have been authored for material removal, JSON and `.rai` save/open rebuild, parameter editing, undo/redo, and rejection of a non-intersecting cutter. They have not been executed.

## Topology policy and current limits

- Curve-wire assembly is based on endpoint matching with a fixed geometric tolerance. Circular arcs are evaluated exactly for area and constructed as exact OCCT arc edges.
- Wire-to-wire intersection/containment prechecks use curve sampling; OCCT B-Rep validity and volume checks remain the final acceptance gate. Tangential or near-tolerance cases may be conservatively rejected and should be covered by later kernel-level topology predicates.
- No spline/ellipse support yet.
- Multiple disjoint outer contours are rejected because the current feature returns one `Solid`; multi-body/multi-solid authoring is a later feature.
- Nested islands are rejected rather than silently converted into an incorrect single solid.
- Sketch constraints are persisted and solved through the Zoo EZPZ adapter by default; MitCad is retained as a compatibility fallback for constraint semantics not yet mapped one-to-one.
- The editor is a typed coordinate/curve text editor, not an interactive Sketcher canvas with snapping, dimensions or tangent constraints.
- The feature panel is still a compact history view, not a complete editable Feature Tree.
- `NativeModelingSession::current_edge_count` and `capture_current_edge_references` expose the native OCCT solid's transient edge selection boundary and convert selected indices into RAi-owned persistent geometric references. The viewport now projects each actual `Solid::iter_edge()` edge's OCCT approximation for hit-testing; it no longer derives edge IDs from the flattened display-mesh polyline stream. A successful native edge hit is immediately converted to a persistent geometric reference and held separately from the transient explorer index. Imported models can still be inspected, but their edge hits are explicitly not captured into the native feature history. Explorer indices are not stored in the document; duplicate and stale/out-of-range selections are rejected.
- The viewport supports additive multi-edge selection by repeated clicks; clicking an already selected edge toggles it off. Selected edges are highlighted from the native B-Rep and their persistent references are recaptured atomically after each change. The native modeler commits Fillet/Chamfer using those captured references directly, not by reinterpreting transient explorer indices later. Successful operations rebuild the Body and clear stale edge selections.
- Fillet and Chamfer feature IDs are allocated sequentially (`fillet-main`, `fillet-main-2`, `chamfer-main`, etc.). The validator accepts serial modifiers as long as every modifier consumes the current Body tip; parallel branches, disconnected modifiers and foreign Body references remain rejected.
- The viewport supports multi-edge selection for native solids: click an edge to add it, click it again to remove it, and click empty space to clear the set. Every change recaptures the complete selection as persistent topology references; any stale/ambiguous member clears the selection rather than applying a partial set. Capture also refuses two distinct explorer edges that collapse to the same persistent geometric token, so indistinguishable coincident edges are rejected before they enter feature history. Selected native B-Rep curves are highlighted by projecting the actual OCCT edge approximations after the GPU scene, independently of display-mesh edge ordering.
- RAi now has a first persistent edge-naming layer in `src/cad/topology.rs`: it stores a versioned, orientation-independent geometric fingerprint rather than OCCT TShape IDs or explorer indices. Re-resolution requires exactly one match; stale and ambiguous references fail explicitly. This is a bounded geometric matcher, not a guarantee of identity through arbitrary topology-changing edits. Matching tolerates at most 20 × 10⁻⁶ model units of per-coordinate approximation drift across all nine samples, while still rejecting materially moved geometry; if more than one edge falls inside that tolerance, resolution fails as ambiguous. Reference-set resolution also rejects duplicate tokens before resolving any edge, preserving all-or-nothing Fillet/Chamfer input.
- Multi-body operations and AI-generated feature plans remain future work.
- Imported cad-IR source models remain separate from the native authoring document. Native modeling does not mutate cad-IR source data.

Persistent edge naming and Fillet/Chamfer evaluator regression tests have been authored for shape cloning, serialized references, wrong-source rejection, unknown token versions, stale geometry, and valid OCCT result generation. Tests have not been executed. No build, test, or GitHub Actions workflow was run or created.


## Sketch constraints (MitCad solver integration)

RAi now uses the pinned MIT-licensed `mitcad-solver` crate as a numerical solver, while retaining RAi-owned sketch geometry, stable entity IDs, constraints, feature document, and OCCT rebuild. The solver is called through `src/cad/solver.rs`; it receives transient solver handles and returns updated RAi geometry. It never stores native document state or OCCT shapes.

The profile editor accepts stable entity IDs and typed constraint records:

```text
L,base,0,0,80,0
L,right,80,0,80,55
L,top,80,55,0,55
L,left,0,55,0,0
K,horizontal,base
K,vertical,right
K,fixed,base
```

Press **创建 / 更新轮廓实体** when constraint records are present: RAi automatically solves them before rebuilding. **约束求解并更新** is also available as an explicit solve action. Both paths rebuild the current solid transactionally. The status reports remaining degrees of freedom, iteration count and redundant constraints. A failed or conflicting solve does not replace the accepted model.

Current mapped constraints: horizontal, vertical, parallel, perpendicular, equal, tangent, concentric, fixed, radius, diameter, line-line distance, line-line angle, and line endpoint coincidence. Coincident currently infers the nearest unambiguous endpoint pair from two line entities; explicit endpoint references are still needed for a production Sketcher interaction model. Expressions are not evaluated by the solver adapter yet. The adapter rejects unsupported geometry/constraint combinations rather than silently dropping them.

The MitCad solver is vendored from revision `0aac068e57630ff8189792266a720de7d63dc0e8`; its MIT license is retained in `licenses/MITCAD-SOLVER-MIT.txt`. See [UPSTREAM_MODELING_REUSE_AUDIT.md](UPSTREAM_MODELING_REUSE_AUDIT.md) for the MitCad/FerroCAD component and licensing decisions.


## Zoo EZPZ solver and native Revolve evaluator

- The default sketch solver is now Zoo's MIT-licensed `ezpz = "=0.2.29"`, adapted in `src/cad/ezpz_solver.rs`. It receives transient EZPZ datum entities and returns updated RAi geometry; it never owns the `.rai` document or stable entity IDs.
- Supported mappings include horizontal/vertical, parallel/perpendicular, line/circle equality, line-circle/circle-circle tangency, concentricity, fixed geometry, radius/diameter, angle, point coincidence, and unambiguous nearest-endpoint coincidence between lines. Intrinsic arc validity is sent to EZPZ as an arc constraint.
- RAi's line-to-line distance semantics and combinations not represented without loss use the existing MitCad solver fallback. Numerical failures do not silently trigger a different solver.
- EZPZ reports underconstrained variable IDs and warnings, but not exact DOF or redundant-constraint counts. The UI distinguishes these from MitCad's exact DOF/redundancy diagnostics.
- The native feature history is selectable. Selecting a feature opens an inspector showing its stable ID, Body, state/suppression, upstream dependencies, and relevant scalar/topology details (including sketch entity/constraint counts and Fillet/Chamfer persistent-edge counts). Missing selected feature IDs are cleared rather than leaving a stale inspector entry.
- Native model replacement, `.rai` open, undo and redo now invalidate viewport feature/edge selections, cascade-delete previews, modifier-editor targets, imported-model caches and stale file-path state. The editor buffers are reloaded from the restored feature graph; Pocket/Revolve buffers are cleared or reset when those features are absent, and an empty native document restores default base parameters. These are UI state-synchronization safeguards; they do not change the `.rai` schema.
- The inspector now exposes the validated native dependency graph: feature kind, direct upstream dependencies, direct downstream dependents, and current Body tip. Cascade deletion is a two-step operation: preview computes the full transitive dependent closure in reverse recompute order, includes owned Pocket sketches/orphaned base sketches, and reports when the entire Body will be cleared; confirmation executes the plan transactionally.
- Cascade deletion recomputes and validates the remaining feature graph before committing. Deleting Pocket also removes downstream modifiers and its owned sketch while retaining the base Extrude; deleting a base feature removes all dependent features and clears the Body when no solid-producing feature remains. Undo/redo restores the complete prior graph and exact B-Rep.
- The feature inspector now provides **载入到建模编辑器**. It routes the selected base Sketch/Extrude, Revolve (including its shared profile Sketch), Pocket sketch/feature, or terminal Fillet/Chamfer into the matching existing parameter editor. Loading is non-mutating; only the editor buffers change. Intermediate modifiers and unsupported feature kinds remain read-only, and modifier editing is restricted to the current Body tip so downstream persistent edge references are not bypassed.
- The inspector exposes **删除末端特征** only when the selected feature is the current Body tip and is a Pocket, Fillet, or Chamfer. A modifier is removed one at a time; deleting the terminal Pocket also removes its owned Pocket sketch and restores the Body tip to the base Extrude. The operation validates the graph, recomputes the exact solid, and commits to undo history only on success. Base Sketch/Extrude/Revolve and intermediate features remain protected.
- The native modeling panel exposes Fillet and Chamfer controls. They consume multi-edge selections through `NativeModelingSession::create_fillet` / `create_chamfer`, append each operation transactionally, rebuild the full OCCT feature chain, and refresh the displayed native solid only on success. Modifier IDs are allocated sequentially, so repeated Fillet and repeated Chamfer operations can be appended. The panel can edit the scalar parameter of any active Fillet/Chamfer by feature ID while retaining its persistent edge references, and can delete the terminal modifier by restoring the Body tip to its source feature. Parameter edits invalidate and recompute every downstream feature transactionally; stale or ambiguous downstream edge references reject the entire edit instead of guessing a replacement. Deletion of a non-terminal node uses the dependency-aware cascade-delete preview and removes dependent features in reverse dependency order. `.rai` persistence and STEP export use the same feature history.
- The typed feature evaluator registers Sketch, Extrude, Revolve, Pocket, Fillet and Chamfer. Revolve uses the pinned cadrum `Solid::revolve` operation; Fillet and Chamfer resolve RAi-owned persistent edge references against the recomputed source B-Rep, then call cadrum's OCCT edge operations through the `CadKernel` boundary. The feature schema and document ownership remain RAi-owned. The viewport now performs multi-edge selection and exposes the Fillet/Chamfer session commands; selection highlights are drawn from native B-Rep curves rather than flattened display-mesh edge indices.
- `NativeModelingSession::create_fillet` and `create_chamfer` append transactional native features to the current Body tip. Each command converts transient edge selections to persistent geometric references, recomputes the complete feature chain, and commits undo/redo history only after OCCT succeeds. Repeated same-kind modifiers and mixed Fillet/Chamfer chains are supported when each consumes the current Body tip; stale/ambiguous references, branches and invalid OCCT results roll back. The native viewport supplies multi-edge selection and a B-Rep curve highlight overlay. Imported mesh edge indices are never reused for native solids.
- Regression tests have been authored for EZPZ line/radius solving and OCCT Revolve recompute. They have not been executed.


## Terminal modifier suppression

Terminal Fillet/Chamfer features can be suppressed and restored without deleting feature history. While suppressed, Body.tip points to the previous active solid feature. Restoring the modifier re-resolves its stored persistent edge references and recomputes transactionally; stale or ambiguous references roll back the operation. Base features and intermediate modifiers cannot be suppressed.


## Persistent topology reference v2

New edge references use the `rai-edge-v2` token. In addition to the nine orientation-independent, equally spaced geometric samples, v2 stores a quantized total arc length as an independent discriminator. This reduces accidental rebinding when two candidate edges have similar sampled positions but different lengths. Existing `rai-edge-v1` references remain readable; v1 has no length discriminator and retains its original point-only matching behavior. Resolution still requires exactly one match and never falls back to explorer order. A regression test covers v1 compatibility and v2 length rejection. Tests have not been executed.

## Intermediate modifier editing

Any active Fillet/Chamfer in the serial modifier chain can be edited by feature ID. Editing invalidates that node and all transitive dependents, then recomputes the complete graph. Downstream persistent edge references must resolve uniquely against the changed upstream solid; stale or ambiguous references cause full transaction rollback. RAi does not guess or silently rebind an edge.


## Native Feature Tree and transactional edit core

- Added persistent feature renaming through `NativeModelingSession::rename_feature`. Names are trimmed and validated, stable FeatureIds and geometry remain unchanged, the document revision advances, and rename participates in Undo/Redo. The desktop Feature Tree inspector now has an inline rename editor; the name is stored in the native document. Subsequent parameter edits preserve user-defined labels.
- Strengthened persisted document invariants: a Body tip must resolve to a non-suppressed solid-producing feature, and feature labels must be non-empty, control-character-free, and at most 128 characters. Invalid serialized documents are rejected before evaluation.
- Added `CadCommand::RenameFeature` so rename operations can also pass through isolated command preview and apply.

- Added a revision-stamped `FeatureTreeSnapshot` projection from the validated native dependency graph. Each entry exposes stable feature ID, kind/name, deterministic recompute ordinal, dependency depth, direct upstream/downstream edges, Body-tip status, suppression state, recompute state, and last error.
- The desktop native feature history now consumes this snapshot rather than assembling an independent UI-only graph. Rows show dependency depth and Dirty / UpToDate / Suppressed / Failed state; the inspector shows node state, hierarchy depth, and document revision.
- The legacy dependency-graph API is now a compatibility projection of the canonical Feature Tree snapshot, avoiding two independent graph-building implementations.
- Added `NativeModelingSession::edit_feature_definition` and `edit_feature_definitions`. Single-node and compound edits share one transaction path: preserve feature kind/identity, refresh feature labels from typed parameters, validate definitions, mark the transitive dependency closure dirty, recompute the supported feature chain once, update feature states, and commit one undo snapshot only after a valid OCCT result. Any validation, stale topology, or kernel failure restores the accepted document and history.
- Routed the existing Sketch/Extrude, Revolve, Pocket, Linear/Circular Pattern, and Fillet/Chamfer parameter-edit session methods through the shared transaction path. The UI's existing parameter editors therefore use the same invalidation/recompute/rollback semantics rather than maintaining independent edit transactions.
- Added `CadCommand::EditFeatureDefinition` and `EditFeatureDefinitions`, so single-node and compound native parameter edits can be previewed on an isolated session and applied through the same command-plan boundary used by creation commands.
- Corrected suppressed terminal Pocket Pattern validation so its seed Sketch remains in the active graph while the suppressed pattern remains in history and Body.tip rolls back to the input solid. Suppressed nodes are now included in cascade-delete planning, and their persisted FeatureState is `Suppressed`.
- Regression tests were added for single-feature edit, compound multi-feature edit, edit-command preview/apply, Feature Tree projection, typed dependency validation, Body-tip/feature-label invariants, cross-Body rejection/Boolean tool allowance, suppressed-pattern state, and cascade deletion of a suppressed pattern. Tests have not been executed; no build or test was run.

## Native circular extrusion intent

- The AI request grammar now accepts explicit cylinder/circular-extrusion prompts using either radius or diameter plus extrusion depth, with explicit mm/cm/m units (or one declared global unit).
- The plan creates one exact circular Sketch entity and routes it through the generic native sketch-extrusion command; it does not approximate a cylinder with a polygon or substitute a box primitive.
- The plan reports analytic volume and requires the ordinary isolated OCCT B-Rep preview and explicit Apply before modifying the active native document.
- Scope remains an XY-plane circle centered at the global origin and +Z extrusion. Arbitrary placement, taper, hollow cylinders, and axis transforms are not inferred.
- Parser and command regression tests were added but have not been run.


### Terminal feature lifecycle

Terminal Pocket patterns (linear/circular) and Fillet/Chamfer modifiers now share `NativeModelingSession::set_terminal_feature_suppressed`. Suppression preserves the feature definition and stable ID, moves the Body Tip to its source, validates and recomputes the resulting document, and commits one undo snapshot only after successful recompute. Restore requires exactly one suppressed supported feature whose source is the current Body Tip. The older pattern/modifier entry points remain as compatibility wrappers. Pocket suppression is intentionally not exposed yet because the current document validator still treats Pocket as an always-active chain node.


### Incremental recompute and transient B-Rep output cache

The native document exposes `recompute_scope_from(changed_feature)` for dependency-closed affected-node planning. The OCCT evaluator now also retains a process-local output cache in each `NativeModelingSession`: every feature output is keyed by a fingerprint of its typed definition, Body ownership, document schema/unit context, evaluator contract version, and upstream feature fingerprints. A changed sketch or parameter therefore invalidates its transitive dependents while independent upstream branches can reuse their existing Sketch/OCCT Solid outputs. Reused solids are cloned through cadrum's existing `Solid: Clone` support; the cache never serializes OCCT handles into `.rai`.

The cache is committed only after a complete successful recompute. Failed recomputes leave the previously accepted cache intact, matching the document transaction rollback behavior. Suppressed and removed features are pruned after a successful recompute. `NativeModelingSession::recompute_cache_stats` exposes last-pass hit/miss counts for diagnostics, and `clear_recompute_cache` drops transient geometry without changing the document. The revision-stamped `FeatureTreeSnapshot` also carries these counters so tree/inspector UI can show actual reuse and rebuild activity alongside each node's Dirty/UpToDate/Failed/Suppressed state. The stateless `recompute_document` API remains as a compatibility wrapper and intentionally uses a temporary cache.

The cache is process-local and uses a versioned in-process fingerprint; it is not a persistent geometry cache and does not claim cross-session reuse. A regression test covers unchanged recompute hits, parameter-edit downstream invalidation with upstream reuse, failed-recompute cache preservation, and explicit cache clearing. Tests have not been executed.


### Native Boolean feature evaluation

- Registered the existing `FeatureDefinition::Boolean` in the native evaluator; no parallel geometry implementation was added.
- Union, Cut, and Common are dispatched directly to cadrum's OCCT-backed Boolean expression API. The result must be one valid positive-volume B-Rep solid.
- Added a transactional `NativeModelingSession::create_boolean_from_sketch` path. It creates a separate tool Body with a native Sketch and Extrude, then appends the Boolean feature to the primary Body tip. The tool Body remains in the feature graph but is not emitted as a second final viewport solid.
- Exposed the operation through `CadCommand::CreateBooleanFromSketch`, so the same isolated preview/apply boundary can drive it from AI planning and automation.
- Boolean documents are validated as a two-Body graph with one Boolean terminal feature; dependency and cross-Body rules remain enforced by `CadDocument::validate`.
- Regression coverage includes all three Boolean operations, expected analytic volumes, B-Rep validity, transaction rollback through undo/redo, and cache/evaluator integration. Tests have been added but not executed; no build or test was run.

### Native Sweep evaluator (OCCT-backed first slice)

- Registered the existing `FeatureDefinition::Sweep` in the typed evaluator; profile and path are resolved from upstream Sketch outputs.
- The kernel adapter delegates solid construction to cadrum's `Solid::sweep` and `Frame::Torsion`; RAi does not implement sweep surfaces or B-Rep topology.
- Initial supported input is deliberately explicit: a closed GlobalXY profile plus an ordered, connected GlobalXY polyline path. Unsupported datum planes, arc/curve path segments, disconnected paths, and non-Sketch inputs fail with actionable errors rather than being approximated.
- The produced result is checked for valid B-Rep topology and finite positive volume. Evaluator contract fingerprint was bumped to invalidate stale cached outputs.
- A regression test covers a two-segment polyline sweep. This is evaluator/kernel support only: a dedicated transactional creation command, arbitrary datum-plane transforms, curved paths, and Loft remain follow-up work. Tests have not been executed; no build or test was run.

### Sweep command and transaction lifecycle

- Added `CadCommand::CreateSweep`, so Sweep now uses the same isolated preview/apply plan boundary as other native modeling commands.
- `NativeModelingSession::create_sweep` records two independent Sketch features and one terminal Sweep feature in a native Body, recomputes through the OCCT-backed evaluator, and commits only after a valid solid is returned.
- Undo restores the pre-command document; failed validation or recompute restores the original document without adding an undo entry.
- This first creation command intentionally targets an empty document and one Body. It does not silently append to or replace an existing solid chain. The current path contract remains connected straight segments on GlobalXY; curved spines, datum transforms, and adding Sweep into arbitrary existing Body histories remain future work.
- Added a command-level regression test for preview isolation, apply, Body Tip, and undo. Tests have not been executed; no build or test was run.

### Native Loft evaluator and command (OCCT-backed first slice)

- Extended the serializable Loft feature with per-section 3D placement offsets and a ruled/smooth mode; old serialized Loft definitions deserialize with defaults and are rejected by validation until valid offsets are supplied.
- Added a typed Loft evaluator. Each closed sketch profile is converted to transient OCCT edges, translated to its explicit section offset, and passed to cadrum's Solid::loft; RAi does not construct loft surfaces or B-Rep topology.
- Added CadCommand::CreateLoft and a transactional NativeModelingSession::create_loft path. It creates one Body, N independent Sketch features, and one terminal Loft feature; preview remains isolated, apply commits only after valid OCCT output, and Undo restores the prior document.
- The current first slice accepts GlobalXY closed profiles with explicit 3D offsets and requires at least two distinct adjacent section placements. Curved profile edges are supported only to the extent the existing profile builder supports them. Arbitrary datum-plane transforms and adding Loft into an existing Body history remain follow-up work.
- Added kernel and command regression tests for a three-section tapered square loft, preview isolation, apply, Body Tip, and Undo. Tests have not been executed; no build or test was run.

### AI Planner integration for Loft

- Added a typed `LoftedRectangularSections` modeling intent and strict dimension grammar. Example: `放样 截面1宽=40mm 截面1高=30mm 截面1Z=0mm 截面2宽=25mm 截面2高=20mm 截面2Z=30mm`.
- Supports 2–8 sequentially numbered rectangular sections, explicit units (`mm`, `cm`, `m`), signed global Z coordinates, and optional `直纹` mode. Missing units, duplicate fields, incomplete sections, invalid dimensions, and non-increasing Z positions are rejected rather than guessed.
- Planner compiles the intent into one `CadCommand::CreateLoft` with centered closed rectangular Sketch profiles and explicit section offsets. The UI displays every section and the estimated trapezoidal-integral volume before the isolated OCCT preview/apply flow.
- The volume shown in the plan is an estimate; OCCT preview remains authoritative for the actual B-Rep and volume. This grammar currently creates centered rectangular sections only; arbitrary section profiles and datum-plane orientation remain future work.
- Added parser tests for command compilation, preview, missing units, invalid section ordering, unit conversion, signed Z offsets, and duplicate dimensions. Tests have not been executed.


## AI-driven native Boolean operations

The strict AI planner accepts a rectangular base followed by an independently extruded rectangular Boolean tool:

`长方体 宽=80mm 高=55mm 深=35mm 布尔切除 工具宽=20mm 工具高=15mm 工具深=25mm 工具中心x=5mm 工具中心y=0mm`

Supported operations are `布尔切除`, `布尔合并`, and `布尔交集` (or the corresponding English Boolean keywords). Each dimension requires an explicit `mm`, `cm`, or `m` unit unless a global unit is supplied. The planner compiles this into a base extrusion followed by the existing `CreateBooleanFromSketch` command. The command creates a separate tool Body and delegates Union/Cut/Common to the OCCT-backed kernel; RAi does not implement a second Boolean geometry engine.

Cut and Common currently require the rectangular tool to remain fully inside the base bounds. Union requires an actual overlap. The planner's volume is an input-stage estimate only; isolated OCCT B-Rep preview is authoritative, and the existing reviewed batch transaction commits only after every step succeeds.


## Sequential Boolean history

The native Boolean path now supports multiple ordered Boolean features on the
same primary Body. Each operation owns a separate tool Body containing one
Sketch and one Extrude; the primary Body tip advances to the newest Boolean
result. The validator follows the target dependency chain, rejects branches,
cycles, duplicate tool bodies, detached Boolean nodes, and invalid tool-body
ownership. This enables a reviewed command plan to perform successive cuts,
unions, or intersections without flattening the model into disconnected solids.
All geometry remains OCCT B-Rep output; no second Boolean kernel is introduced.


## Mixed Pocket and Boolean feature history

The primary Body machining chain can now alternate native Pocket and Boolean
features. Pocket appends to the current primary Body tip even when separate
Boolean tool Bodies exist; Boolean can then consume the latest Pocket result.
The shared validator walks the combined dependency chain, rejects branches and
detached operations, and validates Pocket sketches/depths plus each Boolean
tool's ownership. Tool Bodies remain separate construction inputs and are not
promoted to independent final solids. Geometry evaluation remains delegated to
the existing OCCT-backed feature evaluators.

## Mixed Pocket / Boolean / Edge Modifier History

The primary Body now treats Pocket, Boolean, Fillet, and Chamfer as one ordered
material-operation chain. Fillet and Chamfer continue to execute through the
existing OCCT-backed cadrum kernel; the feature graph stores persistent edge
references tied to the immediate source feature. The mixed-history validator
rejects branches, cycles, stale source-feature ownership, duplicate edge
references, invalid units, and a Body tip that does not match the final operation.

This does not replace OCCT topology or introduce a second geometry kernel. Edge
selection indices remain transient viewport coordinates and are converted to
persistent topology references before the feature is committed.

## Axis-Aligned Datum Sketch Planes

Native Sketch profiles now retain local 2D coordinates and can be evaluated on
GlobalXY, GlobalYZ, and GlobalZX. The OCCT extrusion adapter maps those local
coordinates into the corresponding world plane and extrudes along its positive
normal; the resulting B-Rep remains an ordinary OCCT Solid in the same feature
history. Pocket resolves its own cutting direction from the sketch frame; Revolve
maps profiles through GlobalXY or explicit Placed frames and requires its axis to
lie in that plane. Sweep and Loft retain their explicit GlobalXY guards until their
placement semantics are implemented. A serialized
`Datum(String)` reference is not silently interpreted: unresolved arbitrary
Datum planes are rejected rather than assigned a guessed transform.


## Arbitrary placed sketch frames

Sketch placement now also supports an explicit local frame through
`SketchPlane::Placed { origin, u_axis, v_axis }`. The origin and two local
basis vectors are persisted with the Sketch definition; the normal is derived
as `u_axis × v_axis`. Validation rejects non-finite values, non-unit axes,
non-orthogonal axes, and degenerate frames. Existing serialized
`global_xy`, `global_yz`, `global_zx`, and unresolved `datum` variants
retain their previous representation.

The profile-to-OCCT boundary maps every line, arc, and circle from local 2D
coordinates through the same frame, and Extrude follows its derived positive
normal. This explicit frame can be used by Extrude and Pocket. Named Datum references
are resolved through document-owned construction planes with dependency-aware
edit propagation; Revolve resolves document-owned Datum planes through the session before validating its world-space axis, while Sweep and Loft retain their existing GlobalXY guards.


## Document-owned Datum Planes

Native documents now persist construction planes in a dedicated
`datum_planes` collection. Each plane has a stable string ID, display name,
world-space origin, and orthonormal local X/Y axes; its positive normal is
derived as X × Y. The collection is omitted from JSON when empty, and older
documents without the field continue to deserialize.

A sketch may reference a plane with `SketchPlane::Datum(id)`. Document
validation rejects missing references and invalid frames. During recompute,
the sketch's local geometry is resolved through the referenced plane before
it reaches the OCCT kernel. The resolved frame participates in the sketch
cache fingerprint, so changing a datum plane invalidates the sketch and its
downstream feature outputs rather than reusing stale OCCT geometry.

`NativeModelingSession` now exposes transactional create, update, and delete
operations for datum planes. Deletion is refused while any sketch references
the plane; edits participate in Undo/Redo and rebuild the affected model.
Datum planes are currently document construction objects rather than
solid-producing FeatureNodes. Parent-normal offset and in-plane angular attachments are supported. Child
planes inherit their parent's resolved frame, apply a signed normal offset,
then rotate their local X/Y axes around the inherited normal. Attachment
offsets and angles are persisted, validated as finite values, and default to
zero degrees when loading documents written before angular attachments.
`create_offset_datum_plane` remains the zero-angle compatibility API; `create_angled_offset_datum_plane` and `update_datum_plane_attachment` create and edit the combined relationship transactionally. Parent edits propagate through attachment chains and invalidate dependent Sketch outputs. Persistent OCCT face/edge attachments remain future work.


### Datum Plane construction tree projection

- Document-owned Datum Planes now have a deterministic construction-tree projection with stable IDs, display names, ordering, and the Sketch feature IDs that reference each plane.
- The canonical FeatureTreeSnapshot carries these construction rows separately from solid-producing FeatureNodes. This keeps construction geometry visible without polluting the OCCT solid recompute graph or pretending a datum plane is a B-Rep feature.
- The desktop model-history panel displays a dedicated “构造几何” group and the number of Sketch consumers for each plane, including documents that contain construction planes before a solid Body exists.
- Datum Plane create/update invalidation now targets only Sketches that reference the edited plane instead of marking every datum-based Sketch dirty. IDs and labels are bounded and reject control characters.
- Datum Plane rows are currently read-only in the tree; selection, inline rename, attachment expressions, and topology-attached references remain follow-up work. No build or tests were run.


### Parametric Datum Plane offsets and placed-plane Pocket

- Added document-owned Datum Plane attachment records. An attached plane stores a parent Datum Plane ID and a signed offset in millimetres along the parent's positive normal; its in-plane axes are inherited from the parent.
- Datum resolution is recursive, rejects missing parents, non-finite offsets, self-links, and cycles, and is persisted separately from the fixed-frame Datum Plane records. The new attachment collection is optional in JSON, preserving older document deserialization.
- Parent edits invalidate Sketches on all attached descendants. Sketch cache fingerprints use the resolved world-space plane, so changes to any ancestor produce a cache miss and rebuild downstream OCCT geometry.
- Added transactional create/update APIs for offset attachments. Attached planes cannot be edited as fixed world frames, and a parent cannot be deleted while another plane depends on it. The Feature Tree labels fixed versus offset planes and shows the parent and signed offset.
- Pocket now builds its cutter from the Sketch plane's 3D frame and sends the cutter to OCCT for the Boolean cut. GlobalXY retains the previous top-face behavior; placed frames and Datum-backed Sketches cut inward along their negative normal, while canonical YZ/ZX planes cut along their positive normal.
- Added regression tests for parent-driven attached-plane movement, offset editing, cycle rejection, JSON roundtrip, Undo/Redo, attached-plane Sketch extrusion, and placed-plane Pocket volume. These tests were added but not executed. No build was run.


## Cascaded OCCT topology history for native edits

- Parameter-expression edits, multi-parameter batches, full feature-definition edits, and Suppress/Unsuppress now propagate topology history through affected active downstream modifier chains in native dependency order. If a cascade crosses an already-suppressed intermediate feature whose pass-through alias lacks a fresh Builder History, the operation is rejected and rolled back rather than reusing its stale cached output.
- Each hop first rebinds persistent selections with the exact OCCT Builder History for the preceding output, then recomputes that downstream feature through its existing evaluator, and finally transfers that feature's own output history to the next consumer. This supports chains such as Pocket → Chamfer → Fillet without adding a second topology resolver or relying on explorer indices.
- The cascade is part of the enclosing native transaction. Missing cached predecessor outputs, stale/ambiguous Builder History, or a downstream OCCT recompute failure aborts the operation and restores the document and output cache.
- Added a regression test covering an unchanged upstream Pocket edit across a two-level Chamfer → Fillet history chain, including document/undo preservation on invalid edits.

- Parameter-expression batches and full Feature Definition batches now support multiple edits along one connected topology-history chain (for example, Pocket + Chamfer while Fillet consumes the Chamfer output). The earliest changed history-sensitive feature is the single migration root; downstream edited modifiers are recomputed and publish their own Builder History in dependency order. Multiple independent history roots remain rejected.
- A batch that also changes an upstream dependency of its history root is rejected before mutation because the old and new root outputs no longer share the same builder-input TShapes. This preserves the exact OCCT ancestry contract while allowing meaningful downstream multi-feature edits.
- Added a regression test for a single atomic Pocket + Chamfer parameter batch across a Fillet consumer, including one-step Undo/Redo and rejection of an upstream-input batch.
- This is a conservative history-driven cascade, not a guarantee that every topology selection survives every geometric edit. If OCCT reports deletion, splitting, merging, or ambiguous ancestry, the edit is rejected rather than silently selecting a different edge or face. Build and tests have not been run.


### Atomic cascade deletion hardening

- Single-Body and document-wide cascade deletion now treat the OCCT output cache as part of the same transaction as the feature graph. Any failed deletion restores both the document and the exact pre-edit cache snapshot.
- Both deletion paths reject document-revision overflow instead of saturating the revision counter and committing a mutation with an unchanged revision.
- Added regression coverage for revision-overflow rejection in single-Body and multi-Body cascade deletion, including preservation of feature/Body membership, undo depth, and cache statistics. Tests were added but not executed.


### Independent OCCT history roots in atomic edit batches

- Parameter-expression batches and full Feature Definition batches now accept multiple independent topology-history roots when their downstream dependency closures are disjoint. Each root retains its own pre-edit OCCT output snapshot and is migrated/recomputed only within its own closure, in deterministic root order.
- A batch is still rejected before mutation when two roots share any downstream feature, or when an edit changes a history root's upstream input TShape. These cases require a coordinated multi-input Builder History contract and are not approximated by serially replaying unrelated histories.
- Added a two-Body regression scenario with independent Fillet → Fillet chains. It covers simultaneous root parameter edits, full-definition edits, one-step Undo/Redo, and valid rebuilt OCCT solids. Tests were added but not executed.


## Atomic multi-feature edits and rollback

`NativeModelingSession::edit_feature_definitions` applies a batch of same-kind feature-definition edits as one undoable operation. It snapshots both the native document and the OCCT feature-output cache before mutation. If dependency validation, OCCT recompute, downstream evaluation, or document validation fails, both snapshots are restored. Revision increments use checked arithmetic and reject overflow rather than saturating, so every accepted edit remains uniquely revisioned. This preserves the single-kernel boundary: all solid recomputation continues through the existing OCCT evaluator.
