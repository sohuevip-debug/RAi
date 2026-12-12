# Native automatic engineering drawings

## Product boundary

Automatic drawing is a first-class RAi capability. The target is a revision-bound drawing generated from the native parametric model, not a detached screenshot or a mesh-only illustration:

1. Natural-language requirement and engineering constraints.
2. Native Sketch / Feature Tree authored through RAi commands.
3. OCCT recompute and B-Rep validation through the existing `cadrum` boundary.
4. Drawing intent bound to the exact `CadDocument` ID and revision.
5. Geometric analysis and exact orthographic / isometric / section / detail projections.
6. Dimension and annotation planning from persistent topology references and model measurements.
7. Sheet allocation, title block, notes, tolerances, and collision / clipping checks.
8. Human review and approval.
9. Vector and manufacturing deliverables (SVG/PDF first, DXF after the vector contract is stable).

A drawing generated from revision N is stale as soon as the model advances to revision N+1. It must be re-analysed and re-planned; dimensions must never be silently carried over as copied numbers.

## Architecture

- `src/cad`: owns native model intent, Feature Tree, topology references, and the OCCT-backed evaluator.
- `src/drawing`: owns serializable drawing intent and revision-bound plan contracts. It does not own OCCT handles and does not mutate the model.
- OCCT / `cadrum`: remains the only exact geometry authority. Projection, section curves, silhouette classification, and edge visibility must be implemented through OCCT HLR / section algorithms behind the existing kernel boundary.
- Drawing planner: consumes model revision + resolved OCCT geometry + authored drawing spec; emits a deterministic plan with stable item IDs, resolved measurements, page geometry, and explicit diagnostics.
- Renderers: consume only a validated plan. They may not invent a value, omit an item, or silently downgrade exact geometry to tessellated mesh edges.

## Draftwright reference review

The user-specified [Draftwright repository](https://github.com/sohuevip-debug/draftwright) is a reference for engineering-drawing product scope and architecture. The useful ideas are:

- Separate author intent (Spec) from derived analysis and layout plan.
- Stable IDs for views, dimensions, notes, and tables; reject ambiguous selectors.
- Keep page coordinates and measured values out of authored intent.
- Render only resolved plan items and report every dropped or unresolved item.
- Treat multi-sheet allocation as a real planning problem, with explicit sheet count, scale floors, keep-together constraints, and cross-sheet references.
- Keep CLI / service adapters thin over a shared deterministic core.

**Kernel boundary differs intentionally:** Draftwright's current ADR describes its own haecceity geometry kernel. RAi must not copy or adopt that kernel. RAi uses OCCT through cadrum for all geometry and exact projections.

**Licensing boundary:** Draftwright is AGPL-3.0. This work uses it as an architectural reference only; no Draftwright source is copied into RAi. Any future code reuse requires a separate license decision.

## Landed first slice

`src/drawing.rs` introduces:

- Versioned `DrawingSpec` bound to native document ID and revision.
- ISO / ASME standards, mm / inch units, sheet policy, rational scales, title block.
- Front / top / side / isometric, section, and detail view intents.
- Dimension intent referencing RAi persistent topology references, never storing a measured value.
- General / feature / manufacturing / inspection notes.
- Revision/model binding checks, stable-ID uniqueness, view-parent checks, section-plane checks, dimension reference-count checks, and sheet-scale checks.
- A separate `DrawingPlan` schema for resolved page coordinates and dimension values, plus a completeness gate.

This is the document/contract foundation, not a claim that automatic projection or PDF/DXF output is already implemented.

## Exact projection interchange contract (landed)

`src/drawing/projection.rs` defines the typed boundary between OCCT HLR/section
computation and RAi drawing planning:

- A right-handed orthonormal projection frame with explicit world origin, right,
  up, and view direction; orthographic point projection preserves model units.
- Exact line, circle, circular arc, ellipse, and rational/non-rational NURBS
  payloads. NURBS control points, weights, knots, multiplicities, degree, and
  parameter range are retained rather than flattened to polylines.
- Independent visibility and semantic-role classifications (visible/hidden/
  section and silhouette/sharp edge/seam/iso-line/section boundary).
- Model document ID, model revision, view ID, and geometric tolerance on every
  projection result; validation rejects stale results, invalid bases, duplicate
  curve IDs, non-finite/degenerate geometry, and malformed NURBS payloads.
- Optional source-edge lineage supports one-to-many/many-to-one HLR provenance;
  consumers must report missing lineage when traceability is a release
  requirement.

This is the consumer-side contract and validation gate. It does **not** claim
that cadrum currently produces HLR results; the OCCT HLR producer remains D1
work and must populate this contract without a mesh fallback.

## Delivery sequence

### D1 — OCCT projection adapter
Add exact HLR and section output to cadrum using OCCT algorithms; expose typed 2D curves, visible/hidden classification, source topology lineage, and deterministic view transforms. Do not use mesh triangles as engineering edges.

### D2 — Analysis and dimension resolution
Extract projected bounds, hole/cylinder evidence, planar datum evidence, and stable source references. Resolve linear, diameter, radius, angle, coordinate, and hole-callout intents against OCCT geometry. Fail closed on ambiguous topology.

### D3 — Layout and annotation planning
Implement ISO/ASME projection conventions, standard paper sizes, scale selection, title blocks, dimension spacing, text extents, leader routing, section/detail placement, multi-sheet allocation, and hard diagnostics for clipping/collisions.

### D4 — Vector renderers and validation
Render SVG/PDF from the plan; add deterministic golden tests and geometry-backed dimension tests. Add DXF only after line/arc/spline mapping and unit semantics are specified. Include drawing revision and source model fingerprint in every deliverable.

### D5 — Native UI and AI loop
Add drawing workspace commands, editable spec/plan inspection, regeneration on model revision change, AI proposal of views/dimensions/notes, and explicit user approval before release.

## Acceptance gate

A production drawing slice is complete only when a native RAi part can be recomputed by OCCT, projected with exact visible/hidden edges, dimensioned from persistent references, laid out without clipping/collision, rendered to vector output, reopened with its source revision, and audited with no silently dropped required items.


## OCCT HLR producer integration (landed)

The pinned `cadrum` dependency now exposes `Solid::hidden_line_removal`,
backed by OCCT `HLRBRep_Algo` / `HLRBRep_HLRToShape`. A single OCCT algorithm
pass produces three native edge sets: visible sharp/smooth/sewn edges, hidden sharp/smooth/
sewn/outline edges, and visible silhouettes. HLR pcurves are rebuilt into 3D
curves at the requested tolerance before returning. The Rust result retains `TopoDS_Edge` handles rather than tessellating them.
RAi's `drawing::occt::OcctHlrView` binds that computation to document ID,
model revision, view ID, projection frame, and requested tolerance.

At this stage the producer returns revision-bound native OCCT edges. The
serializable `ProjectionResult` transfer is implemented below; source-topology
lineage and semantic edge-role classification remain explicit follow-up work.
No mesh fallback is permitted.


## Exact HLR curve transfer

The RAi adapter now converts revision-bound OCCT HLR edge handles into the
serializable `ProjectionResult` contract. cadrum preserves native B-splines
and uses OCCT `GeomConvert::CurveToBSplineCurve` to represent supported
bounded analytic edge curves (including trimmed lines, circles, ellipses,
hyperbolas, parabolas, and Bezier curves) as exact rational or non-rational
B-spline bases. The conversion is restricted to OCCT-supported exact basis
conversions; unsupported curve families are rejected rather than sent through
an approximation path.

Projected control poles are transformed into the drawing frame while knots,
multiplicities, degree, rational weights, periodicity, trim interval, and edge
orientation are retained as an explicit `reversed` flag in the curve schema. HLR visibility is retained; outline edges are marked
as silhouettes. Generated HLR edges currently have no proven source-topology
lineage, so `source_edges` remains empty. Unsupported OCCT curve families
cause an explicit conversion error; they are never silently approximated.

The current adapter does not yet split the HLR visible/hidden buckets into
sharp, smooth, seam, and isoparametric semantic roles. Those remain
`unknown` until OCCT classification is wired through.


## Standard-view batch producer

`OcctHlrView::compute_standard_views` now produces front, top, right, left,
bottom, and isometric projections from one native solid and a shared model
revision/origin/tolerance. Each view runs OCCT HLR and passes through the same
exact curve serializer. This is geometry production only: automatic sheet
placement, scale selection, dimension extraction, and vector rendering remain
separate stages.


## Exact section producer

cadrum now exposes `Solid::section_by_plane`, backed by OCCT
`BRepAlgoAPI_Section`. It intersects the exact solid with an infinite plane,
returns native section edges, and verifies that each result edge has a
reconstructable 3D curve. The RAi adapter
`OcctHlrView::compute_section_view` converts those curves into
`ProjectionResult` records marked `visibility=section` and
`role=section_boundary`. Section geometry is not tessellated.

The section API validates plane inputs and tolerance, and regression coverage
includes a mid-plane cut through a cube (four exact boundary edges) plus
invalid-plane rejection. Section source-edge lineage is not yet established;
the adapter deliberately leaves `source_edges` empty.


## Native DXF output

`drawing::dxf::write_projection_dxf` writes a validated exact projection as
an ASCII DXF R2013 document. It emits native LINE, CIRCLE, ARC, ELLIPSE, and
SPLINE entities, with visible, hidden, silhouette, and section layers.
NURBS are written from their control points, weights, and expanded knot
multiplicities; they are not flattened into polylines. Invalid projection
payloads and inconsistent NURBS bases are rejected.

To make trimmed source edges exportable without losing their limits, cadrum's
OCCT curve extractor now exactly segments native B-spline bases to the edge's
parameter interval before returning poles and knots. This uses OCCT knot
insertion/segmentation, not approximation. Periodic NURBS are currently rejected by the DXF writer until a standards-safe
lossless periodic knot/control-net encoding is implemented; no silent polyline
fallback is allowed.


## Multi-sheet layout and topology-backed dimensions (landed)

The drawing planner now has a deterministic sheet-layout stage in
`src/drawing/layout.rs`. It places up to six views per sheet in a 3×2 grid,
chooses a rational scale that respects the sheet cell and minimum scale,
supports A4–A0 portrait/landscape policies, and rejects stale/missing
projections, capacity overflow, and views that cannot fit. NURBS bounds use
the conservative control-point hull; the planner does not tessellate curves.

`src/drawing/dimensions.rs` adds a topology-backed planning entry point:
`plan_projection_layout_with_cache` (or `plan_projection_layout_with_solids`).
It requires the live native document ID/revision to match the drawing, requires
the referenced feature to exist and be recomputed/not suppressed, and resolves
vertex references through RAi's unique geometric fingerprints against the
feature's current OCCT solid. Linear dimensions are measured from the exact
3D vertex coordinates; ordinate dimensions use the signed coordinate along
the selected view's horizontal axis. Values are formatted in drawing units,
and exact projected witness points are retained in the plan.

The first resolved dimension slice intentionally supports linear and ordinate
dimensions with vertex references. Radius, diameter, angle, and hole-callout
intents remain hard errors until cadrum exposes the required exact analytic
curve/surface descriptors and the planner can prove their topology. Ambiguous
or stale references never become guessed dimensions.

`write_sheet_dxf` now exports multiple exact views, native aligned DIMENSION
entities, a printable frame, a structured title block, and notes. It checks
that every authored dimension has a matching resolved plan item, checks the
dimension's view/sheet binding, and refuses to export notes that would exceed
the reserved note area. It does not silently drop a requested annotation.

This is a substantial first engineering-drawing delivery path, not yet the
production release gate. Remaining work includes analytic radius/diameter and
angle recognition, hole callouts, text/leader collision routing, ISO/ASME
dimension-style tables, PDF/SVG renderers, and UI approval/regeneration.


## SVG projection renderer (landed)

`drawing::svg::write_projection_svg` now emits a standalone SVG for a validated,
revision-bound projection. Lines, circles, circular arcs, and ellipses remain
native SVG primitives. General non-periodic NURBS are adaptively subdivided
using the caller's explicit chord-deviation target; the target and approximation
method are recorded in SVG metadata/attributes. This is a vector interchange
renderer, not an exact editable CAD curve format: SVG has no general NURBS
entity, so the DXF writer remains the lossless NURBS delivery path. Periodic
NURBS are rejected rather than silently closed or approximated. The renderer
also preserves visible/hidden/section styling, model/revision/view metadata,
and computes a padded viewBox from the projected geometry.

The current SVG slice exports one projection/view at a time. It does not yet
compose a complete multi-view sheet, render dimensions/title blocks, or emit
PDF. The NURBS subdivision uses adaptive sampled deviation checks rather than
a mathematically certified global error bound; downstream manufacturing
exchange must continue to use exact OCCT/DXF geometry.


## Complete-sheet and multi-sheet SVG delivery (landed)

`drawing::write_sheet_svg` composes a planned sheet from the native DrawingSpec,
revision-bound DrawingPlan, and exact OCCT projection results. It places every
view using the planner's rational scale and sheet center, then renders the
printable frame, view/scale labels, resolved linear/ordinate dimensions with
witness extensions and arrowheads, manufacturing/general notes, and structured
title block. All annotation coordinates are sheet-space millimeters and are
kept separate from model geometry. Stale projections, mismatched plan identity,
unresolved authored dimensions, invalid sheet placement, and unsupported
dimension kinds fail closed.

`drawing::write_drawing_svg_sheets` exports all planned sheets in sheet-number
order as one atomic result; it returns an error rather than a partial set if
any sheet fails. This closes the gap between single-view SVG and complete
multi-view drawing sheets. The existing DXF writer remains the exact NURBS
exchange route; SVG NURBS paths use the documented adaptive chord-deviation
target. PDF generation, analytic radius/diameter/angle/hole dimensions,
leader collision routing, and native UI approval/regeneration remain open.


## Drawing pre-release audit (landed)

`drawing::audit_drawing_plan` provides a renderer-independent release gate.
It checks drawing/model identity, unique sheet numbering and dimensions,
revision-bound projection coverage, printable view allocation, conservative
projected-geometry containment, view overlap, unresolved authored dimensions,
dimension witness/anchor bounds, dimension-label overlap, title-block collision,
and note-band capacity. Findings use the shared `DrawingProblem` schema so
the native UI and export commands can present consistent diagnostics.

Geometry bounds retain analytic extents where represented and use the NURBS
control-point hull as a conservative bound. Text collision uses a documented
scalar-width estimate; renderer-specific font metrics remain a follow-up.
The audit does not guess dimensions and does not weaken the OCCT-only geometry
boundary.


## Multi-page vector PDF delivery (landed)

`drawing::write_drawing_pdf` renders every planned sheet into one PDF document.
It consumes the same revision-bound `DrawingSpec`, `DrawingPlan`, and exact
OCCT-derived `ProjectionResult` records as SVG/DXF. The pre-release drawing
audit is mandatory. Output pages preserve the sheet dimensions in millimetres
through a points conversion and use native PDF path operators for lines,
circles, circular arcs, ellipses, and sampled NURBS paths. Visible, hidden, and
section curves retain distinct line styles. The exporter also emits view scale
labels, linear/coordinate dimensions, witness lines, arrowheads, notes, frame,
and structured title block.

The exporter is self-contained and adds no PDF crate dependency. Its standard
Helvetica base font currently accepts ASCII annotations only and rejects
non-ASCII text rather than silently corrupting CJK labels; embedded Unicode
font support is a known remaining production requirement. NURBS are sampled at a
tolerance-controlled density for PDF path delivery (not a certified global
Hausdorff bound); periodic NURBS are rejected. Exact analytic entities remain
native vector paths. The same resolved plan is the source for SVG and PDF;
neither renderer invents dimension values.


## Collision-aware dimension placement (landed)

The topology-backed dimension planner now evaluates a deterministic set of sheet-space
label candidates instead of assigning every annotation a fixed eight-millimetre offset.
It honors the authored automatic / outside-view / inside-view preference, keeps labels
inside printable margins, and rejects positions that collide with previously planned
dimension labels, the reserved title-block rectangle, or the note band. Candidate
search expands the leader offset and tries bounded tangent shifts before reporting
an explicit `AnnotationCollision` error. The placement pass never changes measured
values or witness points; those remain resolved from the live OCCT topology.

Text extents still use the same conservative scalar-width estimate as the audit.
Renderer-specific font metrics, leader-line crossing detection, and global
multi-view annotation optimization remain open work.


## Dimension leader collision handling

The dimension placement pass also checks leader geometry against prior annotations:
candidate leaders are rejected when they cross an existing leader, pass through an
existing label rectangle, or cross an existing dimension witness segment. Inside-view
placement now searches the inward side first while preserving shortest-offset-first
ordering; it no longer reverses the full candidate list and accidentally prefers the
largest offsets. The renderer-independent audit still checks label overlap and sheet
bounds; a future audit pass should independently verify leader crossings for plans
loaded from external serialized sources.


## Audit hardening (landed)

The release audit now rejects non-finite dimension anchor coordinates explicitly.
This matters because comparisons against NaN are false and a bounds-only check
could otherwise let a malformed annotation through. Focused regression
coverage verifies that NaN and infinity are not accepted as valid annotation
points. The planner continues to reserve the note band and title block during
candidate placement; the renderer-independent audit's independent leader and
note-band geometry checks remain follow-up work.

The audit remains intentionally conservative: it validates serialized plans
without claiming to reconstruct OCCT leader topology. Candidate leader crossing
checks run during in-process planning; externally supplied plans still need an
independent segment-level audit before they can be treated as fully release
audited.


## Analytic radius and diameter dimensions (landed)

Radius and diameter intents now resolve from one persistent OCCT face
reference. The planner uses cadrum's existing exact elementary-surface
descriptor (Face::surface) and accepts cylindrical faces only in an end-on
view aligned with the cylinder axis, plus spherical faces in any orthographic
view. It derives the witness geometry from the OCCT surface origin, axis frame,
and analytic radius; no mesh fitting, screen-space circle detection, or
copied measurement value is used. Ambiguous/stale face references and
unsupported plane, cone, and torus cases fail closed.

The resolved radius/diameter values now flow through the common sheet plan to
SVG, DXF, and PDF. DXF emits the native AcDbRadialDimension /
AcDbDiametricDimension subclasses with their radial/diametric definition
points and leader length; the diameter symbol maps to its native %%c text
control sequence. PDF's current base-font route uses the ASCII label DIA
because embedded Unicode font support is still outstanding. Radius/diameter
intent validation requires exactly one Face reference, not an edge or vertex. This does not implement torus major/minor radius selection; native Hole callouts are documented in the following section.

## Independent serialized annotation-geometry audit (landed)

The release audit in `drawing::validation::audit_drawing_plan` now reconstructs the
same three line segments consumed by the vector renderers for every planned
dimension: both witness extensions and the offset dimension line. It checks
those serialized segments against the reserved note/title-block bands, other
dimension labels, and the other dimensions' linework. This is deliberately
independent of the planner's candidate-placement checks: a deserialized or
externally authored plan cannot inherit a claim that it was collision-free
merely because the in-process planner normally avoids collisions. The audit
uses a small geometric tolerance and emits `AnnotationCollision` diagnostics;
it does not silently move authored annotations during export.

## Native Hole callout resolution (landed)

`DimensionKind::HoleCallout` now resolves only from one persistent Face
reference owned by a current, unsuppressed native `FeatureDefinition::Hole`.
The referenced OCCT face must expose an analytic cylinder, its measured
OCCT diameter must agree with the native Hole diameter parameter, and the
cylinder must be visible end-on in the selected projection. Blind depths are
reported only when their native scalar length parameter has an explicit
mm/cm/m unit; ThroughAll is labeled `THRU`, and UpToFace requires a persistent
termination-face reference. Expression-driven or unitless dimensions fail
closed rather than emitting guessed values. The resolved callout is carried
through SVG, PDF, and native DXF diametric-dimension output.

## Note/annotation collision audit hardening

The independent serialized-plan audit now checks dimension label rectangles against the actual reserved note-text rows, in addition to checking dimension leaders against the full note band. It uses the same conservative text-width estimate and baseline spacing as the vector sheet renderers. Repeated intersections from multiple segments are deduplicated into one actionable collision finding per item/message, so a single bad dimension does not flood the release report. This remains a conservative geometric audit; exact font metrics and renderer-specific text shaping are still outside the current ASCII base-font PDF implementation.

The same audit also checks each note's estimated text rectangle against the title block and previously placed note rows. This catches long notes that would otherwise run into the title block even when the note count and vertical band limits are valid. The check is conservative and uses the documented scalar-width estimate; renderer-specific font metrics still require a future font-aware layout pass.


## Angle-dimension contract hardening (superseded)

The initial authoring-boundary validation and fail-closed export protections
were intermediate safeguards. They have since been superseded by the native
angular-dimension implementation below, which resolves exact shared OCCT
vertices and exports explicit arc geometry. Unsupported edge relationships
continue to fail closed.


## Native angular dimensions (implemented)

Angle intent is resolved only from two distinct persistent OCCT Edge references
owned by current, unsuppressed feature outputs. The resolver requires exactly one
shared endpoint, reads endpoint tangents from the exact OCCT edges, projects both
rays into the selected orthographic view plane, and computes the smaller included
angle. It rejects stale/ambiguous edge fingerprints, edges without one shared
endpoint, and tangents that collapse in the view plane. No tessellated mesh,
screen-space inference, or vertex-pair distance is used.

The drawing plan carries explicit arc center, start angle, sweep, and radius in
sheet coordinates. SVG renders a vector arc with arrow markers; PDF emits a
cubic-Bezier arc and ASCII-safe degree label; DXF emits an
AcDb2LineAngularDimension with its two defining rays and arc point. The
independent serialized-plan audit validates arc finiteness, sweep, radius,
printable bounds, and approximated arc segments against note/title-block bands,
dimension labels, and other dimension linework. Legacy serialized plans without
angle geometry remain incomplete for Angle dimensions. This is native angular
dimension support for the currently supported shared-topological-vertex edge cases, not
a claim of complete ISO/ASME annotation-style coverage.


## Drawing approval and immutable release evidence (landed)

`drawing::release::DrawingReleaseLedger` binds a checked drawing package to
the exact serialized `DrawingSpec`, resolved `DrawingPlan`, audit findings,
and exported artifact bytes using SHA-256 digests. A package can enter the
checked state only when the plan is complete, model/document/revision identity
matches, the artifact is non-empty, and the supplied pre-release audit contains
no error-severity finding.

The append-only transition API enforces `Checked → Approved → Released`.
Approval must be recorded by a person distinct from the checker. Each event
commits to its sequence, action, actor, caller-supplied timestamp, evidence
digest, and previous event hash. `verify_integrity` replays the state machine
and verifies every event hash and link after deserialization.

This is tamper-evident release evidence, not a cryptographic identity system:
actor names and timestamps are caller supplied, hashes are not digital
signatures, and deletion of a trailing event cannot be detected without
comparing the ledger head against an independently retained digest. The model
revision and artifact digest make the package traceable; changing the model
requires a new checked package rather than silently mutating the released one.


### Release package re-verification

The release ledger now exposes `verify_package`, which replays the event chain
and independently re-hashes the supplied current `DrawingSpec`, `DrawingPlan`,
fresh audit findings, and exact exported artifact bytes. A package therefore
cannot be considered valid merely because its internal event hashes are
self-consistent: callers must also verify it against the actual payload before
distribution or manufacturing use.

`head_digest` exposes the current event-chain head for anchoring in an
independent access-controlled audit system. Retaining that digest outside the
drawing package is required to detect deletion of trailing events. This
mechanism remains tamper-evident rather than signer-authenticated.


## Structured GD&T intent and projection integration

`src/drawing/gdt.rs` defines serializable datum-feature and feature-control-frame intent bound to persistent OCCT Face/Edge references. `DrawingSpec::validate_for_model_with_gdt` validates these objects against declared views, model identity/revision, and drawing-wide identifier uniqueness.

The additive `gdt_layout` stage now resolves these intents only when supplied exact OCCT-projected sheet-space attachments. It plans datum symbols and segmented feature-control frames, audits their placement, and renders them through the GD&T-aware SVG export path described below. This is not yet full ISO 1101 / ASME Y14.5 conformance, and geometry-specific datum suitability still requires OCCT validation.

## GD&T projection layout and SVG export

The additive `gdt_layout` path requires one `GdtAttachment` per authored datum symbol and feature-control frame. Each attachment must carry the exact persistent topology reference, its view ID, and a sheet-space anchor supplied by the OCCT projection stage. The planner rejects missing, duplicate, extra, or mismatched attachments rather than estimating a point from a screen pick.

`PlannedGdtAnnotations` stores resolved datum-symbol centers, leader anchors, segmented feature-control-frame cells, and bounds. `audit_gdt_annotations` independently checks drawing-wide ID conflicts, view/sheet consistency, finite and internally consistent geometry, printable bounds, and collisions with allocated views, dimension labels, the title block, and other GD&T annotations. The GD&T-aware SVG exporters render the datum leader/circle and feature-control-frame compartments using characteristic glyphs.

Release creation has a GD&T-aware variant. It commits to both authored GD&T and planned placements, combines drawing and GD&T audit findings into the check-event evidence digest, and requires `verify_package_with_gdt` for re-verification. The ordinary release verification path intentionally cannot verify a ledger containing GD&T evidence.

This remains an additive SVG implementation, not a claim of complete ISO 1101 / ASME Y14.5 conformance. PDF and native DXF GD&T exporters, font/glyph conformance, and geometry-specific datum suitability checks remain separate work.


## Native PDF and DXF GD&T export

The same `PlannedGdtAnnotations` and topology evidence now feed three native vector output paths. `write_drawing_pdf_with_gdt` draws leaders, datum circles, and segmented control frames directly into each PDF page. `write_sheet_dxf_with_gdt` emits native DXF LINE, CIRCLE, and TEXT entities on the dedicated `GDT` layer; `write_drawing_dxf_sheets_with_gdt` exports every planned sheet atomically. Both exporters run the GD&T placement audit before emitting entities and preserve the existing non-GD&T export functions unchanged.

The current PDF base-font and DXF portability path uses ASCII characteristic abbreviations such as POS, PAR, PERP, FLAT, and DIA rather than claiming full symbol-font conformance. The structured GD&T intent remains authoritative and is included with the exact topology attachments and placements in the release evidence. Embedded ISO 3098/Unicode symbol fonts and final standard-specific glyph conformance remain future work.
