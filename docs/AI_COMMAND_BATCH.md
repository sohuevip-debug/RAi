# AI command plans

## Scope

RAi exposes a deterministic, allow-listed native command sequence through `cad::command`. The command payload contains only typed modeling intent; OCCT handles, closures, viewport indices, and arbitrary generated code are excluded.

## Currently supported command variants

- `CreateRectangularExtrusion`: create a native rectangular Sketch → Extrude body.
- `CreateRevolve`: create a native Revolve body from a supplied sketch and explicit axis/angle.
- `CreatePocket`: cut a supplied sketch into the current Extrude/Pocket solid; repeated commands form a serial Pocket feature chain, each with its own Sketch.
- `CreateFillet` / `CreateChamfer`: append modifiers using persistent `TopologyReference` values.

The native modeling session remains the authority for operation-specific validation and geometry construction. Pocket and Revolve retain their current kernel/modeling limitations. Fillet and Chamfer references must be captured from the intended source feature and must resolve uniquely; transient explorer indices are not accepted by the plan payload.

## Preview and apply contract

1. Construct a non-empty ordered `CadPlan`.
2. Call `preview` against the current native session.
3. Each step executes against a private session clone and reports its resulting revision, B-Rep volume, and bounds.
4. Any failed command aborts the preview without mutating the active session.
5. After user review, call `apply_preview` with the same plan and preview.
6. Apply rejects a changed source revision or a different command list.
7. Apply replays the full sequence on a clone. The active session is replaced only after all commands return valid solids.
8. Successful operations retain normal per-feature undo entries. Failed apply leaves the original document and undo/redo history unchanged.

## Current limitations

- The local prompt grammar supports rectangular extrusion, circular blind Pockets, numbered multi-hole plans, linear/circular hole patterns (2–16 holes), rectangular blind Pockets, exact rounded-slot blind Pockets, and stepped counterbores, plus standalone selection-aware Fillet/Chamfer commands.
- The prompt planner supports one positioned circular blind Pocket, numbered holes (`孔1X` / `孔1Y` / `孔1半径` / `孔1深度`, followed by `孔2...`), linear patterns (`线性孔阵列 数量=4 间距=20mm 方向=X 起点X=-30mm 起点Y=0mm 孔半径=4mm 孔深=12mm`), and full-circle patterns (`圆周孔阵列 数量=6 分布半径=35mm 起始角=30deg 孔半径=4mm 孔深=10mm`), plus rounded slots (`长圆孔长度=40mm 长圆孔宽度=10mm 槽深=12mm 槽中心X=5mm 槽中心Y=0mm 槽方向角=30deg`). A slot is one closed profile made from two lines and two exact semicircular arcs; total length includes both end caps. Pattern commands expand deterministically into 2–16 independent circular sketches and serial Pocket features; they are not yet a single editable native Pattern feature. Pattern centers default to the origin when omitted. All generated circles must remain inside the base and must not overlap; length units may be explicit per field or inherited from `单位=...`, while the circular pattern start angle requires `deg`, `度`, or `°`. The native session appends each Pocket to the preceding Pocket in a serial feature chain, rejects branches and insertion after Fillet/Chamfer, supports failure-atomic Pocket batches, and edits any Pocket by stable feature ID while recomputing downstream features transactionally. The feature tree can load a Pocket or its owned Sketch into the editor. Threaded holes, conical countersinks, and overlapping profiles are not inferred. Rectangular Pockets use one four-line closed sketch with optional rotation. Counterbores are represented as a deep pilot Pocket followed by a wider shallow Pocket, creating a real flat shoulder; both cuts share one center and the pilot depth must exceed the counterbore depth. Slot angle defaults to 0° when omitted and otherwise requires an explicit degree unit.
- Fillet/Chamfer remain standalone operations on the currently active native B-Rep and require explicit persistent edge references captured from the viewport.
- There is no connected LLM provider, remote execution, or autonomous apply.
- A topology-dependent command requires explicit persistent edge references captured from the viewport selection. The planner filters for Edge references and never guesses from transient indices.
- Multi-step batch application is failure-atomic, while undo remains per native feature operation rather than one grouped undo record.
- Tests are authored for mixed/global units, positioned and numbered Pocket plans, native linear-pattern planning/evaluation/save-load/edit/undo-redo/deletion, native circular-pattern planning/evaluation/save-load/edit/undo-redo/deletion, rounded-slot profile construction and preview, invalid counts, overlap and boundary rejection, native serial Pocket history, failure-atomic batches, branching rejection, selected downstream Pocket editing, and isolated multi-step B-Rep previews. No build or test has been run for this milestone.


## Native linear Pocket Pattern

The native CAD document supports `LinearPocketPattern` as one persisted feature node. It stores one seed sketch, depth, instance count (2–128), millimetre spacing, and a normalized XY direction. The evaluator translates the seed sketch for each instance and applies the cuts in order to the OCCT B-Rep. The feature participates in dependency/recompute, document serialization, undo/redo, and terminal deletion. The AI linear-hole command emits this native feature directly. `linear_pocket_pattern_parameters` reads its stored values and `edit_linear_pocket_pattern` updates the seed sketch and shared parameters transactionally, recomputing downstream features or rolling back if they fail. Circular patterns now also compile to a native `CircularPocketPattern` feature with one seed sketch, count, center and depth; instances are regenerated at equal angular intervals. The feature tree displays parameters, but a dedicated ribbon editor is not yet connected.


## Native circular Pocket Pattern

`CircularPocketPattern` is a single persisted feature node with one seed sketch, depth, count (2–128), and XY center. The evaluator rotates the seed geometry about that center at equal angular increments and applies the cuts to the OCCT B-Rep. The feature participates in the dependency graph, save/load, feature-tree inspection, transactional parameter editing, undo/redo, and terminal deletion. The AI circular-hole command compiles to this native feature. Linear and circular pattern nodes can be chained in either order on the same Body. Both pattern types currently support one Body and the Global XY plane; multi-body and non-XY patterning are not included.
