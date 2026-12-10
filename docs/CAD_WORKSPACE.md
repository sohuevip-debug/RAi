# RAi CAD workspace

## Layout

- **Top ribbon**: 文件、视图、导出、AI建模、帮助. Keep commands grouped by CAD task; do not reintroduce coordination/review commands.
- **Left dock**: model hierarchy and selection properties share one resizable panel. The tree has its own bounded scroll region; the properties area has a separate scroll region.
- **Center**: the CAD viewport remains the primary work surface.
- **Bottom**: status and optional runtime log. The status bar must not claim millimeters unless the loaded document provides a known unit.

## Model tree responsibilities

The imported model tree represents source hierarchy and placed instances. It owns search, visibility, selection, and fit-to-selection. It is not a parametric feature tree. The future native Feature Tree belongs to the RAi parametric document and must remain a separate domain with stable feature IDs, dependencies, parameters, and recompute state.

See [ARCHITECTURE.md](ARCHITECTURE.md) for the full document model and system boundaries.

## Property inspector responsibilities

The inspector is read-only in this pass and groups information by provenance:

1. Identity: display name and source hierarchy path.
2. Source: source format and source unit declaration from cad-IR when available.
3. Instance and definition attributes: values attached to the selected source node or occurrence.
4. Geometry attributes: values attached to the referenced IR geometry.
5. Geometric metrics: topology representation, volume, surface area, bounds, and center.
6. Topology selection: selected face/edge details, only when the current selection can be resolved unambiguously.

Do not merge instance, shared-definition, and geometry properties into one flat dictionary. Preserve the origin of every value. Do not infer missing metadata, and do not silently convert unknown units to mm. Mesh-backed models must not be labeled B-Rep; exact solids may be labeled OCCT B-Rep.

## Not included

- Coordination, clash review, BCF, TimeLiner, viewpoints, and revision comparison.
- A parametric feature editor or direct property editing. Those require a separate feature/document model and undo semantics.
- AI-generated changes applied without a preview and explicit user confirmation.

## Current implementation notes

The selected-model inspector is now visible below the tree in the left dock. The tree and property inspector scroll independently. The AI ribbon entry opens a planning preview and clearly states that no generation provider is connected.
