# AI command plans

## Scope

RAi exposes a deterministic, allow-listed native command sequence through `cad::command`. The command payload contains only typed modeling intent; OCCT handles, closures, viewport indices, and arbitrary generated code are excluded.

## Currently supported command variants

- `CreateRectangularExtrusion`: create a native rectangular Sketch → Extrude body.
- `CreateRevolve`: create a native Revolve body from a supplied sketch and explicit axis/angle.
- `CreatePocket`: cut a supplied sketch into the supported base extrusion.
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

- The local prompt grammar supports a rectangular base with one positioned circular blind Pocket as a two-command dependency plan (centered at the origin by default), as well as standalone rectangular extrusion and selection-aware Fillet/Chamfer commands.
- The prompt planner supports one positioned circular blind Pocket, or a numbered non-overlapping multi-hole plan using `孔1X` / `孔1Y` / `孔1半径` / `孔1深度`, followed by `孔2...` and so on (up to 16). Multi-hole coordinates are required, units may be explicit per field or inherited from `单位=...`, circles must remain inside the base and must not overlap. The native session appends each Pocket to the preceding Pocket in a serial feature chain. Threaded holes, countersinks, and overlapping profiles are not inferred.
- Fillet/Chamfer remain standalone operations on the currently active native B-Rep and require explicit persistent edge references captured from the viewport.
- There is no connected LLM provider, remote execution, or autonomous apply.
- A topology-dependent command requires explicit persistent edge references captured from the viewport selection. The planner filters for Edge references and never guesses from transient indices.
- Multi-step batch application is failure-atomic, while undo remains per native feature operation rather than one grouped undo record.
- Parser tests cover mixed and global unit conversion, positive and negative Pocket center coordinates, numbered multi-hole command plans, overlap and numbering rejection, base-boundary rejection, invalid Pocket dimensions, the two-command extrusion→Pocket plan, and selection-aware Fillet/Chamfer. The Pocket test also authors an isolated two-step B-Rep preview assertion. No build or test has been run for this milestone.
