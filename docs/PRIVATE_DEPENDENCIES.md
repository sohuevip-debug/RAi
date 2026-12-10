# Private Git dependency authentication

RAi reserves the GitHub Actions/repository secret name **`saicad`** for the GitHub Personal Access Token used to read private Git dependencies.

## Required token access

Create a fine-grained PAT whose resource owner is `sohuevip-debug`. Based on the current Navifuse Cargo.lock and GitHub repository visibility, grant access only to these private repositories: `sohuevip-debug/cad-IR`, `sohuevip-debug/nwdc-rs`, `sohuevip-debug/rvm-rs`, and `sohuevip-debug/vue-rs`. Grant **Contents: Read-only**. `cadrum` and `rvt-rs` are currently public and do not need private-repository access.

The account that owns the PAT must itself have access to each selected private repository.

## Repository secret

In RAi, open **Settings → Secrets and variables → Actions → New repository secret**:

- Name: `saicad`
- Secret: the PAT value

The secret value is never committed to this repository. GitHub's repository secret API is not available through the current GitHub connection, so the secret must be added by a repository administrator in GitHub settings.

## Runtime injection

Do not embed the token in Cargo.toml, Cargo.lock, .cargo/config.toml, scripts, or source code. The local helper script reads the token from the environment at runtime; it does not contain the token. Do not write it to persistent global Git configuration.

For CI, expose the repository secret only to the dependency-fetch/build step as an environment variable named `saicad`, then provide Git with an ephemeral in-process URL rewrite using Git's environment-based configuration (for example, `GIT_CONFIG_COUNT`, `GIT_CONFIG_KEY_0`, and `GIT_CONFIG_VALUE_0`). The workflow must mask the secret and must not print the resulting configuration. No workflow is included or created by this scaffold.

For local PowerShell development, set `$env:saicad` in the current terminal, then run commands through `./scripts/cargo-private.ps1 check --workspace` or `./scripts/cargo-private.ps1 build --workspace`. The helper injects an ephemeral Git URL rewrite into the Cargo process tree and restores the previous environment afterwards. Do not pass the PAT as a command-line argument or print the environment.

## Verification checklist

- [x] Enumerate Git dependencies in the current Navifuse Cargo.lock and verify repository visibility: cad-IR, nwdc-rs, rvm-rs, and vue-rs are private; cadrum and rvt-rs are public. Recheck after RAi source migration.
- [ ] Confirm the PAT has read access to each private repository.
- [x] Provide a PowerShell helper that injects `saicad` only at runtime.
- [ ] Confirm Cargo can fetch private dependencies without a token in tracked files.
- [ ] Check build logs and repository history for accidental credential disclosure.
