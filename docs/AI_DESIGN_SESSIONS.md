# RAi mechanical design sessions

Status: lifecycle contracts, workbench review controls, snapshot persistence, CAD-plan binding, OCCT validation evidence, and native revision invalidation are implemented. Build/runtime verification remains pending.

## Purpose

A design session captures engineering intent independently from the CAD document. It does not own geometry and does not replace the native `CadDocument`, Feature Tree, command dispatcher, `cadrum`, or OCCT.

The session model is provider-neutral and serializable. It can later be stored as a versioned project artifact or in a local session repository without making PostgreSQL, Neo4j, FreeCAD, or a cloud service mandatory.

## Engineering requirements

`EngineeringRequirements` records:

- Purpose and operating sequence.
- Optional dimensional envelope with explicit mm/cm/m/in units.
- Interfaces and reference identifiers.
- Loads with explicit units, optional directions, and conditions.
- Motion, material, environment, standards, manufacturing, maintenance, and safety constraints.
- Acceptance criteria and unresolved questions.

Validation rejects non-finite/invalid dimensions and loads. Missing engineering facts are not silently defaulted. Unresolved questions block submission for review.

## Lifecycle

```text
Draft
  -> AwaitingReview
      -> Rejected
      -> Approved
          -> Applied
              -> Validated
              -> Stale (document revision or model hash changed)
```

- Requirement edits increment a requirements revision and clear prior review.
- Only a reviewed/approved session may be marked as applied.
- Applying binds the session to a native document ID, document revision, and caller-supplied SHA-256 of the exact serialized model snapshot.
- Validation evidence must match all three binding values. Evidence from a different model snapshot is rejected.
- Any observed document revision or model-hash change invalidates the session's validation status.
- These contracts record approval and provenance; the application layer must still invoke the existing native CAD command/transaction API to perform geometry changes.

## Validation evidence

Each evidence record stores an ID, validator, result summary, pass/fail state, document ID, document revision, model SHA-256, and optional report reference. The caller is responsible for calculating the SHA-256 from the exact model bytes; the session module does not implement cryptography or claim that a report reference was independently verified.

A future OCCT validation adapter should create evidence for B-Rep validity, solid count, volume/bounds, feature recompute status, and supported geometric acceptance checks. FEA, manufacturing release, standards certification, and safety approval must remain separate qualified workflows.

## Design lessons

`DesignLessonCandidate` requires a reusable problem, design decision, applicability, prevention action, evidence IDs, and search terms. A candidate cannot be accepted without those fields. Project-private or unsupported claims must not be promoted as reusable lessons.

The current implementation stores contracts only. It does not automatically extract lessons, upload customer data, or publish knowledge to a shared database.

## Local persistence

`DesignSessionStore` writes append-only JSON snapshots under a caller-selected application-data directory:

```text
<application-data>/design-sessions/<session-id>/00000000000000000001.json
```

The store validates session IDs against path traversal, creates each snapshot with exclusive file creation, flushes it to disk, loads the latest numbered snapshot, and lists sessions. It does not choose a global data directory or silently write into the repository; the application layer must supply the appropriate per-user/project storage root. Immutable snapshots preserve the review/evidence history rather than overwriting prior state.

## Workbench integration

The AI modeling workspace now exposes the first user-facing session lifecycle controls:

- Create a design session from the current natural-language request (the request is recorded as purpose, not falsely parsed into unverified loads/materials/dimensions).
- Submit requirements for review, approve them explicitly, or return them for revision.
- Save immutable snapshots and restore the latest saved session.
- Store data under the per-user application data root (`%APPDATA%/RAi/design-sessions` on Windows, with a home/temp fallback elsewhere).

Approval currently authorizes the engineering requirements only. It does **not** automatically authorize geometry application, and the session is not yet marked Applied by the existing AI command executor. That final link must bind the actual native document revision and a SHA-256 calculated from the exact serialized model snapshot; do not substitute a placeholder hash.

### CAD plan binding and approval gate

Parsing a supported native modeling request now creates a corresponding design session automatically. Where the parsed intent provides a known envelope (rectangular/circular extrusion, pocket variants, Boolean base, or loft sections), the session records that envelope in millimetres. The session also receives explicit geometry acceptance criteria and is snapshotted automatically.

The native Apply action is now gated on the active session being explicitly approved. A merely parsed or previewed plan cannot be committed through that action. Unsupported/selection-dependent intents do not receive fabricated envelope dimensions.

The final applied-state binding remains intentionally incomplete: the application must still expose a stable native document identity and hash the exact serialized model snapshot before calling mark_applied. Until that exists, RAi does not manufacture a placeholder SHA-256 or claim that validation evidence is attached.

### Native OCCT validation evidence

The AI apply path now binds the approved session to the exact native CadDocument snapshot after command-plan commit. RAi serializes the validated CadDocument using its canonical versioned JSON representation and calculates SHA-256 over those exact bytes. It then recomputes every Body through the existing OCCT-backed evaluator and checks: one resulting solid per document Body, valid B-Rep, finite positive volume, and finite non-degenerate bounds on all three axes. Passing evidence records the document ID, revision, and snapshot SHA-256 and advances the design session to Validated. A failure leaves the geometry applied but explicitly reports that validation is incomplete; it does not claim success. This validates geometric integrity and basic bounds/volume sanity, not engineering strength, fatigue, manufacturing suitability, or standards compliance.

Review submissions, approvals, and rejections are now persisted immediately as append-only snapshots. The workbench also observes the tracked native document revision; when it changes after application/validation, the session is marked Stale and a new snapshot is saved. This revision check is intentionally lightweight and relies on the native document's revision counter being advanced for every committed model edit.
