# Security Policy

## Supported versions

Only the latest release of Momo gets security fixes. Please update before you report.

## Reporting a vulnerability

Report privately through GitHub Security Advisories. Do not open a public issue for a vulnerability.

1. Open the repository's **Security** tab and choose **Report a vulnerability**, or go straight to <https://github.com/seuput-inc/momo/security/advisories/new>.
2. Include:
   - the Momo version, your OS, and the output of `omp --version`;
   - what an attacker can do and what they need first (local access, a paired device, network position);
   - steps to reproduce, or a proof of concept;
   - any logs or screenshots, with secrets removed.

Momo is maintained by one person. I read reports on a best-effort basis and will try to answer within a few days. I cannot promise a fix date. I will credit you in the release notes if you want.

## Scope

In scope:

- **Mobile web server.** It listens on `127.0.0.1:47831` only. Reaching it from a phone goes through `tailscale serve`, so exposure depends on your Tailscale setup. Each device pairs once with a code, and requests are checked for host, origin and device credentials.
- **Remote devices.** Pairing between two Momo installs uses a short-lived single-use code and a key exchange. Later connections are authenticated and encrypted per device.
- **Updater.** It reads GitHub releases and checks the SHA-512 of the downloaded file against the release metadata before installing.
- **App code that handles files, paths, links and untrusted model output.**

Out of scope:

- Vulnerabilities in omp itself. Report those to [can1357/oh-my-pi](https://github.com/can1357/oh-my-pi). Momo is an unofficial app and does not bundle or modify omp.
- Attacks that need an already compromised computer or account.
- Anything the agent does when you approve it or when your own omp settings allow it.

## Signing and first launch

- **macOS.** The app is signed with Momo's own self-signed certificate, `Momo Code Signing`, so its signature stays the same across releases and macOS keeps the permissions you granted. It has no Apple Developer ID and is **not notarized**, so Gatekeeper blocks a downloaded copy the first time. Allow it once in **System Settings → Privacy & Security → Open Anyway**. On macOS 15 and later, right-click → Open no longer skips this.
- **Windows.** The installer is **unsigned** (no Authenticode certificate), so Microsoft Defender SmartScreen shows **Windows protected your PC**; choose **More info → Run anyway**. Your browser may also warn that the file isn't commonly downloaded. With **Smart App Control** on, Windows blocks unsigned apps and offers no per-app exception, only turning it off for the whole system.

These warnings mean Apple and Microsoft don't know the publisher, not that they found a problem. They also mean the system can't tell you whether the file was changed, so check it yourself:

1. Download only from this repository's [Releases](https://github.com/seuput-inc/momo/releases) page.
2. Compare the file's SHA-256 with the `sha256:` digest GitHub lists next to each asset on the release page (or `gh release view <tag> -R seuput-inc/momo --json assets`):
   - macOS: `shasum -a 256 ~/Downloads/momo-mac-arm64.dmg`
   - Windows (PowerShell): `Get-FileHash $HOME\Downloads\momo-windows-setup.exe -Algorithm SHA256`
3. macOS, optionally: `codesign -d -r- /Applications/Momo.app` should end with `certificate root = H"319df67387ab4066cfe706842033db6b46bf70ac"`, the certificate pinned in [`scripts/mac-signing.json`](scripts/mac-signing.json).

Releases have no separate checksum files or detached signatures. The in-app updater checks each update against the SHA-512 in the release's metadata before installing.

On macOS, `xattr -dr com.apple.quarantine /Applications/Momo.app` removes the download flag instead, so Gatekeeper never checks that copy at all. Use it only after the hash check above and only on that path; on an unverified app it removes the one check macOS makes.
