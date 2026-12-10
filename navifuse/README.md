# Navifuse Windows release output

This directory is the destination used by the manual Windows release workflow.

A successful manual workflow run produces:

- `navifuse.exe` — optimized Windows x64 desktop application
- `BUILD_INFO.txt` — source commit, workflow run, target, and build timestamp

The workflow publishes these files as the `Navifuse-Windows-x86_64` GitHub Actions artifact. It does not commit generated binaries back into `main`.

No executable is checked into this directory. Download a build artifact from a successful manually dispatched workflow run.
