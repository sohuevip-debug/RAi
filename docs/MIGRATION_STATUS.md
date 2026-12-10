# RAi migration status

Snapshot: first source-code import and initial desktop UI extraction.

## Imported from Navifuse

- `src/main.rs`: native application and viewport baseline.
- `cad-ir-consumer/`: the single format-neutral cad-IR consumer.
- Root Cargo manifest, build script, Rust toolchain file, and support scripts.
- Application image assets.
- Existing PolyForm Noncommercial License 1.0.0 text.

The source Navifuse repository has not been modified.

## Completed in RAi

- Renamed the Cargo package and binary from `navifuse` to `rai`.
- Rebranded the native window and application labels as RAi.
- Replaced the old seven-tab ribbon with four CAD-focused tabs: 文件、视图、导出、帮助.
- Removed the right-side properties/task panel from the main workspace. The left model tree and central 3D viewport remain.
- Added the `saicad` PAT runtime-authentication documentation and PowerShell helper.
- Did not copy any GitHub Actions workflows and did not run a build.

## Remaining extraction work

The first import deliberately preserves legacy source modules temporarily so the current source remains available while dependencies are separated. This is an intermediate migration state, not a finished RAi release.

1. Remove the coordination crate and its workspace/path dependency after all references are removed from the application.
2. Remove clash detection, review, BCF, viewpoints, TimeLiner, revision-diff, coordination grids/sets/appearance workflows, and their state/serialization code.
3. Preserve CAD-core capabilities that are not coordination workflows: model import, hierarchy, selection, visibility, viewport rendering, camera/display controls, geometry operations, project persistence, and STEP exchange.
4. Audit the left model tree and viewport layout after sidebar removal.
5. Recheck every Cargo manifest and lockfile source for private Git dependencies; current Navifuse lockfile identifies these private repositories: `cad-IR`, `nwdc-rs`, `rvm-rs`, and `vue-rs`. `cadrum` and `rvt-rs` were public at the time of the visibility check.
6. Validate `saicad` access and compile/test only after explicit authorization.

## Deliberate non-goals

- Do not modify `sohuevip-debug/cad-IR`.
- Do not create or copy GitHub Actions workflows.
- Do not place a PAT in tracked files or persistent Git configuration.
- Do not silently assume units or claim unverified OCCT B-Rep reconstruction.
