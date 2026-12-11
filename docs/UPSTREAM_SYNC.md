# Upstream synchronization

This note records selective base-platform updates synchronized from Navifuse into RAi.
RAi remains an independent AI-CAD application; this is not a wholesale Navifuse merge.

## Upstream snapshot

- Navifuse `main`: `fdfc59092d436e999b736d1cefe2460c46698281`
- RAi `main` before this sync: `b48374d9a38b57ad1e7a2c6496e76828dda3df2a`
- cad-IR: `374593f28048b3c97f153dfb4f6e4903dfaacc8a`

## Ported

- Release the previous import's retained IR document and exact OCCT solids before a new load, while leaving display meshes visible during parsing.
- Recover the load state if a loader has produced no message for 180 seconds, so a wedged parser does not permanently block subsequent opens.
- Defer interchange mesh-to-vertex conversion and process it under a per-frame budget (256 models / 1,000,000 triangles), preserving dirty work for subsequent frames.
- Apply Navifuse's warning-clean loop correction: remove the unused `index` from the consumed-model iteration after vertex conversion became deferred.
- Advance the cad-IR pin to include the verified VUE millimetre declaration and NWD/NWC foot declaration. This allows unit-calibrated operations to use the adapter's declared physical units.

## Already present in RAi; no duplicate port

- RVM black-material viewport lift.
- Parametric RVM records with a display-tessellation partner are excluded from duplicate viewport materialization while exact geometry remains retained.

## Intentionally excluded

- Navifuse coordination/clash ribbon and other coordination UI.
- Navifuse's complete application entry point and platform-specific UI.
- Format-specific changes already owned by cad-IR or RAi's single `cad-ir-consumer` boundary unless independently required by RAi.
- No build, test, or workflow was run as part of this synchronization.
