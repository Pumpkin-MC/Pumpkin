# Saved World Linux releases (0019)

The independent workflow builds Linux x86_64 and aarch64 on Debian 12, tests the
storage/host/SDK and starts the actual server with the WASM probe twice (denied,
then explicitly allowed). The smoke test uses an empty disposable world. It does
not replace the manual saved-chunk NBT and legacy-plugin tests on a real world.

## First run

1. Push this workflow to `feature/saved-world-api`. The push runs tests and
   builds only; it cannot publish or change the remote branch.
2. In Actions > Saved World Linux releases > Run workflow, select
   `feature/saved-world-api`, leave `sync_upstream` off, and enable `publish`
   only after reviewing the initial build and smoke-test results.
3. The release includes the two binaries and `checksums.sha256` with an
   immutable `saved-world-<full commit SHA>` tag, marked latest. Test it in AMP
   staging before making it the production source.

## Automatic upstream maintenance

The scheduled workflow must exist on the repository default branch. For this
fork, set `feature/saved-world-api` as the default branch in GitHub Settings.
The schedule merges the official upstream **nightly tag**, not arbitrary master
commits, into a local candidate. A merge conflict or test failure stops the
pipeline before changing the maintained branch or latest release.

By default, scheduled runs test only. After the staged AMP test succeeds, set
Actions repository variable `PUMPKIN_AUTO_PUBLISH` to `true` to allow scheduled
promotion. Delete or change it to `false` to disable automatic publication.
Manual publication is still possible via the workflow's `publish` input.
No PAT or third-party signing secret is required. Existing published release
assets are not overwritten. The branch is never force-pushed.

AMP will use `/releases/latest/download/pumpkin-X64-Linux` or
`/releases/latest/download/pumpkin-ARM64-Linux` from this repository. Do not
point production at these URLs until a successful initial release and staging
validation. Pin an immutable release tag to roll back. Automatic release
promotion does not itself update any running AMP instance.

This pipeline deliberately disables release LTO and limits Cargo to two jobs
for runner memory. Compare server performance with upstream before production.
The Debian 12 container targets GLIBC 2.36 compatibility, not older systems.
