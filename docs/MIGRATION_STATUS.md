# RAi migration status

Snapshot: Navifuse core CAD application imported; coordination extraction completed at source/workspace level. No build has been run, as requested.

## Imported and retained

- Native Rust desktop application and egui/wgpu viewport.
- Single `cad-ir-consumer` workspace crate.
- OCCT integration through `cadrum`.
- Model hierarchy/tree, visibility, selection, face/edge picking, camera controls, display modes, viewport grid, STEP import/export, and project persistence.
- Help/about assets and the original PolyForm Noncommercial License 1.0.0.

## Coordination removal completed

- Removed the right-side properties/task panel.
- Replaced coordination/review ribbon tabs with 文件、视图、导出、帮助.
- Removed clash detection, clash matrices/markers, BCF, Navisworks clash XML, viewpoints, TimeLiner, revision-diff workflows, coordination grids/sets, appearance-profiler rules, and advanced coordination measurement workflows from `src/main.rs`.
- Removed coordination state fields, initializers, persistence fields, helper methods, viewport overlays, and click handling.
- Removed the `coordination` workspace member and dependency from the root `Cargo.toml`.
- Deleted the entire `coordination/` directory from RAi.
- Left no `coordination` crate or folder in the current RAi tree.

## Architecture boundaries

- `cad-IR` remains independent and unchanged.
- RAi owns one format-neutral consumer and OCCT/frontend integration.
- AI functionality will be added as RAi-side modules.
- STEP remains on the standalone OCCT path.
- Private Git dependencies use the GitHub secret name `saicad`; token material is injected at runtime only.
- No GitHub Actions workflows were created or copied.
- No build or test command was run.

## Remaining work (not part of this cleanup pass)

1. Review the model tree/viewport proportions and refine AI CAD workspace layout.
2. Implement AI assistant capabilities as separate RAi modules after product requirements are defined.
3. Add build/test validation only when explicitly requested.
4. Confirm the `saicad` repository secret has been added by an administrator before private dependency fetches in CI.
