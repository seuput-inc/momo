# Code signing policy

Free code signing provided by SignPath.io, certificate by SignPath Foundation.

This policy covers the Windows releases of Momo published from [`seuput-inc/momo`](https://github.com/seuput-inc/momo). Signing through [SignPath Foundation](https://signpath.org/) takes effect once the project is approved there; until then the Windows installer is unsigned (see [SECURITY.md](SECURITY.md#signing-and-first-launch)). The macOS app is signed separately with Momo's own certificate and is not covered here.

## Team roles

The roles are held by the maintainers of the [`seuput-inc`](https://github.com/seuput-inc) GitHub organization with write access to `seuput-inc/momo`:

- **Committers and reviewers:** maintainers of `seuput-inc/momo`. Only maintainers can push to the repository; outside contributions come in as pull requests and are reviewed by a maintainer before they land.
- **Approvers:** maintainers of `seuput-inc/momo` (currently [@SeuPut0705](https://github.com/SeuPut0705)). Each signing request is approved in SignPath by an approver before the signed file is released.

## Build provenance

- Every official Windows binary and installer is built by the GitHub Actions workflow [`.github/workflows/release.yml`](.github/workflows/release.yml) on a GitHub-hosted runner, from the public source of the commit being released. No release is built on a developer's machine.
- The workflow runs only from a push to `main` that changes `package.json` or from a manual dispatch by someone with write access, never from a pull request. Every action it uses is pinned to a commit SHA.
- The `win` job uploads the unsigned installer as a workflow artifact and submits that artifact to SignPath with `signpath/github-action-submit-signing-request`, so SignPath can verify which repository, workflow and commit produced it. The signed installer replaces the unsigned one before it is hashed, smoke-tested and published to the [GitHub Release](https://github.com/seuput-inc/momo/releases).

## Scope of signing

- **Signed:** the Windows NSIS installer, published as `momo-windows-setup.exe`. Its update metadata (size and SHA-512 read by the in-app updater, and `latest.yml` when the legacy feed is on) is computed from the signed file.
- **Not signed by this project:** the binaries inside the installer. Momo's own (`Momo.exe`, `momo.exe`, `momo-core.exe`, `ai-memory.exe`) are pinned by SHA-256 in their build records and checked when packaging, so they are not re-signed afterwards. Third-party components (Node.js, the Preview browser, `agent-desktop`) keep their upstream vendors' signatures and are never signed under this policy.
- Only files built from this repository's source are submitted for signing.

## Security practices

- Multi-factor authentication is required for every maintainer's GitHub account and SignPath account.
- Changes are verified by CI (`.github/workflows/ci.yml`) and the release gate (`release.yml`: types, lint, unit tests, packaging checks and a smoke test of the packaged app) before a release is published.
- The SignPath API token is stored as a GitHub Actions secret, read only by the release job's signing steps on `main`; pull requests never receive secrets.
- Vulnerabilities are reported privately as described in [SECURITY.md](SECURITY.md).

## Privacy policy

Momo collects no telemetry or analytics and has no account or server of its own. Sessions, settings, credentials and memory stay on your computer. The program connects to other systems only for what you use or set up:

- the AI providers and tools you configure (through the omp agent);
- GitHub, to check for and download Momo updates from this repository's releases;
- package registries, when you ask Momo to install or update the omp agent or its tools;
- your own devices over your Tailscale network, when you turn on remote devices or mobile web.
