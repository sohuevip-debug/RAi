# Native modeling vertical slice

Status: implemented in source; build/runtime verification has not been run.

## Working path

The first native authoring path is wired into the RAi desktop workspace:

1. Open the AI建模 ribbon tab and choose 矩形拉伸.
2. Define width, height, and depth in millimetres.
3. Create the native model. RAi creates a Sketch feature and an Extrude feature in a native CadDocument.
4. The native modeling session validates the document graph and profile, creates an OCCT-backed cadrum::Solid, checks the resulting exact-solid volume, tessellates it for the existing viewport, and displays the result.
5. Edit dimensions and submit again. The sketch/feature parameters are updated transactionally and the exact solid is rebuilt.
6. Undo/redo restore prior native document snapshots and rebuild the exact solid.
7. Save .rai serializes the versioned native feature document. Open .rai validates the schema/feature graph, recovers the sketch dimensions and extrusion depth, then rebuilds the exact solid rather than relying on a saved viewport mesh. Export STEP writes the rebuilt OCCT B-Rep through cadrum's STEP writer.

## Implemented scope

- One native Body.
- One global-XY, axis-aligned, four-line rectangular profile.
- One one-directional extrusion depth parameter.
- Explicit millimetre dimensions and finite/positive/range checks.
- Sketch → Extrude dependency graph and body tip.
- Transactional parameter edits: invalid input does not replace the last accepted document.
- OCCT-backed exact B-Rep creation through `Edge::polygon` + `Solid::extrude` / `BRepPrimAPI_MakePrism`, followed by `BRepCheck_Analyzer` validity and exact-volume validation.
- Viewport tessellation generated from the exact solid; display mesh is not the modeling source of truth.
- Transactional snapshot undo/redo: candidate snapshots are recomputed before history stacks or the active document are changed.
- Versioned JSON .rai persistence and native exact-B-Rep STEP export.
- Unit tests authored for exact B-Rep validity/topology/volume, parameter edit/rebuild, failed-edit rollback, JSON round-trip, undo/redo, and failed history-rebuild rollback. They have not been executed.

## Deliberate limits

This is a narrow first vertical slice, not a claim that the general sketcher is finished:

- The supported profile is a centred, axis-aligned rectangle on global XY only.
- The kernel adapter currently constructs the equivalent exact rectangular prism using the existing OCCT-backed Solid::cube API. It does not yet call a general arbitrary-profile BRepPrimAPI_MakePrism path.
- General closed-wire face construction, arbitrary polygon/circle extrusion, sketch constraint solving, persistent topology naming, multi-body features, and the full native Feature Tree editor are not yet implemented.
- Imported cad-IR source models remain a separate domain. Creating a native model currently replaces the active viewport model set; it does not mutate cad-IR source data.
- AI planning remains separate and does not issue modeling commands yet.

No build, test, or GitHub Actions workflow was run or created.


The STEP export regression test checks the Part 21 header; it is authored but has not been run.
