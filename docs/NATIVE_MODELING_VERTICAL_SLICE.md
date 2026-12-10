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

- One native Body, one Sketch and one Extrude feature.
- Multiple disconnected closed wires in one sketch, with automatic endpoint-based loop assembly.
- Mixed straight-line and circular-arc loops; standalone full-circle loops.
- One outer material boundary plus multiple direct inner holes.
- Clockwise and counter-clockwise input are both accepted; output wire orientation is normalized for OCCT face construction.
- Detects open chains, zero-length edges, zero-area loops, self-intersections, sampled wire-to-wire crossings/touching, holes outside the outer boundary, and multiple disjoint outer boundaries.
- Rejects nested islands (a material island inside a hole) for now; these should become separate Bodies/solids.
- Finite coordinates/radii bounded by the current 1,000,000 mm model range; positive finite extrusion depth.
- Exact OCCT B-Rep extrusion, B-Rep validity check, analytic area/volume check, transactional edits, undo/redo, versioned JSON `.rai` persistence, STEP export.
- Tests authored for mixed arc loops, one and multiple circular holes, topology rejection, persistence and transactional behavior. Tests have not been executed.

## Topology policy and current limits

- Curve-wire assembly is based on endpoint matching with a fixed geometric tolerance. Circular arcs are evaluated exactly for area and constructed as exact OCCT arc edges.
- Wire-to-wire intersection/containment prechecks use curve sampling; OCCT B-Rep validity and volume checks remain the final acceptance gate. Tangential or near-tolerance cases may be conservatively rejected and should be covered by later kernel-level topology predicates.
- No spline/ellipse support yet.
- Multiple disjoint outer contours are rejected because the current feature returns one `Solid`; multi-body/multi-solid authoring is a later feature.
- Nested islands are rejected rather than silently converted into an incorrect single solid.
- Sketch constraints are persisted but no geometric constraint solver is connected yet.
- The editor is a typed coordinate/curve text editor, not an interactive Sketcher canvas with snapping, dimensions or tangent constraints.
- The feature panel is still a compact history view, not a complete editable Feature Tree.
- Persistent topological naming, multi-body operations, and AI-generated feature plans remain future work.
- Imported cad-IR source models remain separate from the native authoring document. Native modeling does not mutate cad-IR source data.

No build, test, or GitHub Actions workflow was run or created.
