# Security policy

## Supported versions

Only the latest [Momo release](https://github.com/seuput-inc/momo/releases/latest) receives security fixes. Check whether the problem persists there if you can do so safely.

## Reporting a vulnerability

Use [GitHub's private vulnerability report](https://github.com/seuput-inc/momo/security/advisories/new) under **Security › Report a vulnerability**. Public issues and the in-app feedback form are for ordinary bugs.

Include the Momo version, operating system, affected integration and, if relevant, `omp --version`. Describe the expected access rules, the access someone needed to begin with, the result and the smallest steps to reproduce it. Say which computer ran the session and where you saw the problem.

Remove credentials, cookies, pairing links, private paths, network addresses and unrelated conversation content. [Diagnostic bundles](docs/troubleshooting.md#logs) can contain transcripts even after secret redaction. Review every attachment before sending it.

Momo has one maintainer. I aim to reply within a few days on a best-effort basis. I cannot promise a fix date. I will credit you in the release notes if you wish.

## Scope

Report flaws in Momo's desktop shell, core, CLI, agent integrations, remote access and updates. Examples include a permission check that can be bypassed, an unintended disclosure or a file opened outside the allowed location. Include cases where Momo grants an agent or a paired device more access than you allowed.

Bugs confined to an upstream agent belong with its maintainer. Actions within permissions you deliberately granted and attacks requiring an already compromised account or computer are outside this policy. A report about how Momo enforces those permissions is in scope.

## Trust boundaries

- **Session data.** Momo is local-first. The computer running a session holds its files and session state. Prompts, attachments and tool results can leave that computer through model providers, configured tools and connectors, or a shared session. Treat access to a host's terminal as access to that computer under the signed-in user.
- **[Mobile web](docs/mobile-web.md).** The web server listens on loopback. Tailscale Serve publishes the HTTPS address. Momo checks the secret path, host, browser origin and allowed Tailscale identity. It uses a device cookie, a device key where supported and single-use WebSocket tickets. Keep the Serve URL private. A program running as you can read local configuration.
- **[Computer sharing](docs/remote-devices.md).** The host listens on Tailscale addresses, checks the connecting identity and encrypts the connection. Momo pins device keys on first connection. Verify unexpected key changes on the host before reconnecting.
- **New devices.** Both sharing features start off. When enabled, they share the allowed users, block list and optional approval setting. The host's own Tailscale account is allowed by default. New-device approval starts off and new web devices get full access by default. Review permissions before extending access. Even **Chat and view only** allows workspace operations, including terminal commands.
- **Questions and approvals.** Momo draws chat cards using a fixed catalog of components. Answering an agent form sends data to that agent. Tool approval requests go to a separate [ApprovalCard](src/renderer/components/dialogs/prompt/ApprovalCard.tsx). The [question renderer](src/renderer/lib/a2ui/prompt-surfaces.ts) rejects those requests. A button labeled “Approve” in generated content cannot grant a tool permission. Keep secrets out of generated forms.
- **Report images.** For extensionless images on local and paired hosts, the [image reader](native/momo/crates/base/src/fs/workspace.rs) allows the session workspace or the host profile's `agent-attachments` store. Store files must sit directly under it with a 64-character lowercase hex name. The store and file must pass link checks, including Windows junctions. Momo checks [image signatures](native/momo/crates/base/src/fs/read.rs) for formats including PNG, JPEG, WebP and GIF. Extensionless SVG and HTML are refused. These checks govern image display. Treat other attachments as untrusted files.

## Signing and first launch

Download the asset for your platform from [Releases](https://github.com/seuput-inc/momo/releases). Before opening it, compare the result below with the `sha256:` digest for that exact asset and release on GitHub. Stop if they differ or if you cannot verify the source.

| Platform | Command |
|---|---|
| macOS 14 or later, Apple silicon | `shasum -a 256 ~/Downloads/momo-mac-arm64.dmg` |
| Windows x64, PowerShell | `Get-FileHash "$HOME\Downloads\momo-windows-setup.exe" -Algorithm SHA256` |

**macOS.** The app uses the project's self-signed **Momo Code Signing** certificate and has no Apple notarization. Copy Momo to Applications. Verify the installed bundle and inspect its designated requirement with

```sh
codesign --verify --deep --strict --verbose=2 /Applications/Momo.app
codesign -d -r- /Applications/Momo.app
```

The first command should succeed. The second should include `identifier "com.seuput.momo" and certificate root = H"319df67387ab4066cfe706842033db6b46bf70ac"`. This is the [pinned certificate fingerprint](scripts/mac-signing.json) checked by the [release workflow](.github/workflows/release.yml). If macOS blocks the verified app on first launch, use **System Settings › Privacy & Security › Open Anyway**.

**Windows.** The per-user installer is unsigned. SmartScreen may show **Windows protected your PC**. After verification, use **More info › Run anyway** only if available and permitted by your organization. If policy or Smart App Control blocks installation, contact your administrator. Leave system protections enabled.

**In-app updates.** The [updater](docs/updates.md) checks the release tag and asset metadata and verifies the download against the base64 SHA-512 in the release notes' `momo-update` entry. The manual SHA-256 comparison and automatic SHA-512 check both rely on the GitHub release. Momo publishes no separate detached signature for the downloads.
