# Native profile modeling vertical slice

Status: implemented in source; build/runtime verification has not been run.

## Working path

1. Open the AI建模 ribbon tab and choose 原生参数化建模.
2. Enter one 2D vertex per line in `x,y` millimetres. The order defines the loop; RAi closes the final edge back to the first vertex.
3. Choose a positive extrusion depth and create the profile solid.
4. RAi creates a native Sketch feature and an Extrude feature in its own `CadDocument`.
5. The profile evaluator validates the ordered line loop, checks finite/range-bounded coordinates, rejects zero-length edges, zero-area loops, and non-adjacent segment intersections, then builds an OCCT-backed exact solid through `Edge::polygon` + `Solid::extrude` (OCCT prism operation).
6. B-Rep validity and polygon-area × extrusion-depth volume are checked before the new document is accepted. The viewport mesh is tessellated from the exact solid.
7. Undo/redo rebuild candidate document snapshots before changing history. Save/open `.rai` and STEP export rebuild the generic profile, not a rectangle-specific proxy.

## Implemented scope

- One native Body with a Sketch → Extrude dependency chain and body tip.
- One global-XY, single-loop, straight-segment closed profile.
- Convex and concave simple polygons; either clockwise or counter-clockwise winding.
- UI coordinate editor: one `x,y` vertex per line, with extrusion depth in millimetres.
- Input checks: at least 3 vertices, at most 4096 vertices, finite coordinates bounded to ±1,000,000 mm, non-zero edges, non-zero area, closed ordered chain, and self-intersection/touching checks.
- Exact OCCT B-Rep prism generation and B-Rep validity/volume validation.
- Transactional profile create/edit (failed edits preserve the accepted document), rectangle compatibility entry, snapshot undo/redo, versioned JSON `.rai` persistence, and exact STEP export.
- Tests authored for concave polygon validation, both windings, zero-area/self-intersection rejection, exact extrusion volume, document round-trip, STEP export, and transactional rollback. Tests have not been executed.

## Deliberate limits

This is the first general straight-line contour slice, not a finished FreeCAD-equivalent Sketcher:

- One closed outer loop only. Multiple disconnected profiles and inner loops/holes are not yet supported.
- Circles, arcs, splines, tangent continuity and mixed curve wires are not yet supported by the profile evaluator.
- Sketch constraints are stored in the document model but no geometric constraint solver is connected to this contour editor yet.
- The editor currently accepts ordered coordinates rather than interactive point/line drawing, snapping, dimensional constraints, or a full sketch canvas.
- The native feature editor is still a small feature-history view, not a complete editable Feature Tree.
- Persistent topological naming, multi-body features, and AI-generated feature plans are not implemented.
- Imported cad-IR source models remain separate from the native authoring document. Creating a native solid replaces the active viewport model set; it does not mutate cad-IR source data.

No build, test, or GitHub Actions workflow was run or created.
