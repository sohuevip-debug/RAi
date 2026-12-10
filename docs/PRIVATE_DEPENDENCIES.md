# Private Git dependency authentication

RAi reserves the GitHub Actions/repository secret name **`saicad`** for the GitHub Personal Access Token used to read private Git dependencies.

## Required token access

Create a fine-grained PAT whose resource owner is the owner of the private repositories. Grant repository access only to the private dependencies RAi actually consumes (currently expected to include `sohuevip-debug/cadrum` and `sohuevip-debug/cad-IR`; the final dependency inventory must be verified during the source migration). Grant **Contents: Read-only**.

The account that owns the PAT must itself have access to each selected private repository.

## Repository secret

In RAi, open **Settings → Secrets and variables → Actions → New repository secret**:

- Name: `saicad`
- Secret: the PAT value

The secret value is never committed to this repository. GitHub's repository secret API is not available through the current GitHub connection, so the secret must be added by a repository administrator in GitHub settings.

## Runtime injection

Do not embed the token in Cargo.toml, Cargo.lock, .cargo/config.toml, scripts, or source code. Do not write it to persistent global Git configuration.

For CI, expose the repository secret only to the dependency-fetch/build step as an environment variable named `saicad`, then provide Git with an ephemeral in-process URL rewrite using Git's environment-based configuration (for example, `GIT_CONFIG_COUNT`, `GIT_CONFIG_KEY_0`, and `GIT_CONFIG_VALUE_0`). The workflow must mask the secret and must not print the resulting configuration. No workflow is included or created by this scaffold.

For local development, use Git Credential Manager with an account that has read access to the private repositories. Avoid placing PATs in command-line arguments or persistent Git configuration.

## Verification checklist

- [ ] Enumerate every private Git dependency in all Cargo manifests and lockfile sources.
- [ ] Confirm the PAT has read access to each private repository.
- [ ] Inject `saicad` only at runtime.
- [ ] Confirm Cargo can fetch private dependencies without a token in tracked files.
- [ ] Check build logs and repository history for accidental credential disclosure.
