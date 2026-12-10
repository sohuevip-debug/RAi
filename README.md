# RAi — Navifuse AI Assistant

RAi is the foundation for an AI-assisted CAD platform, derived from the core desktop CAD capabilities of Navifuse.

## Project direction

RAi is intended to retain the engineering-model workspace and core CAD capabilities while removing Navifuse coordination/review workflows and the right-side task/properties sidebar.

Planned foundation:
- Native desktop CAD workspace and 3D viewport
- Model import, hierarchy/tree, visibility and selection
- Geometry display and OCCT-backed operations through `cadrum`
- Format-neutral model ingestion through the independent `cad-IR` project and one RAi-side `cad-ir-consumer`
- Future AI assistant and natural-language CAD workflows as separate RAi-side modules

## Explicit boundaries

- Coordination functionality is out of scope for RAi.
- The right-side Navifuse task sidebar is out of scope; the primary workspace will be redesigned around the viewport and model tree.
- `cad-IR` remains an independent repository. AI behavior and OCCT/frontend integration do not belong in cad-IR.
- No automatic build workflow is created by this project scaffold. Builds will only be added or run when explicitly requested.

## Dependency authentication

Private Git dependencies use the GitHub Actions/repository secret named `saicad`. The secret value must be a GitHub Personal Access Token with read access to each private dependency repository. Never put the token in source files, Cargo manifests, Cargo.lock, or committed Git configuration.

See [Private dependency authentication](docs/PRIVATE_DEPENDENCIES.md).

## License

The initial codebase is derived from Navifuse, which is distributed under the PolyForm Noncommercial License 1.0.0. This scaffold does not grant additional commercial rights. Review [LICENSE](https://github.com/sohuevip-debug/Navifuse/blob/main/LICENSE) and all third-party licenses before using or redistributing derived code.
