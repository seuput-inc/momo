# First-launch warnings measured on v0.1.1

**Archived evidence from 30 November 2026.** The hashes, file sizes, tool output and support-page excerpts below
describe that release only. Never use these hashes to check a newer download. See [Security](../SECURITY.md)
and [Troubleshooting](troubleshooting.md) for installation guidance.

**Source review for v0.18.30.** The [release workflow](../.github/workflows/release.yml) still publishes the
Mac disk image and Windows installer under the same names. The [Mac signing configuration](../scripts/mac-signing.json)
retains the certificate fingerprint recorded below. The [Windows package](../electron-builder.win.yml) uses
NSIS and specifies an unsigned build. The [feed parser](../native/momo/crates/core/src/update_feed/metadata.rs)
reads the release metadata and the [downloader](../native/momo/crates/core/src/update_feed/net.rs) checks SHA-512.
No first-launch test was repeated for this source review.

The maintainer gathered the following evidence on a MacBook without launching the downloaded app and then removed
the temporary files.

## Machine

```
$ sw_vers
ProductName:    macOS
ProductVersion: 27.2.1
BuildVersion:   26B131
```

## Release assets

```
$ gh api repos/seuput-inc/momo/releases/tags/v0.1.1 -q '.assets[] | [.name,.size,.digest] | @tsv'
momo-mac-arm64.dmg      423873277  sha256:7f725b4e573742574b677162d74a39776ecbbd5db2788e5ddd3d1445000c94f8
momo-windows-setup.exe  301452460  sha256:2fe55448f7456da4f72cb8e775bf8444568c8f0a6c58ea8250d0e53b84275244

$ shasum -a 256 momo-mac-arm64.dmg momo-windows-setup.exe      # after gh release download
7f725b4e573742574b677162d74a39776ecbbd5db2788e5ddd3d1445000c94f8  momo-mac-arm64.dmg
2fe55448f7456da4f72cb8e775bf8444568c8f0a6c58ea8250d0e53b84275244  momo-windows-setup.exe

$ openssl dgst -sha512 -binary <file> | base64
momo-mac-arm64.dmg      osdpVm8oNcS4UTZ9ANBknQpt9AaH+jCHVpSprYZS6eYvSP0GPyRsJjeZ/oHMFBwA0J3+PEBH/cg8iK9CGq3TBA==
momo-windows-setup.exe  NwfYrPc1bmkO9jascHLWu7ZR/catbzDzOsa7LIBmU/603VH00/cgnkcgMUdTMwtFTisYyAR7Vhu+dQDhbn1ePw==
```

What a release provides for integrity: GitHub's SHA-256 `digest` per asset (shown on the Releases page and in the API), and the
`<!-- momo-update {...} -->` block in the release body with each file's size and base64 SHA-512 (what the in-app updater checks).
Both matched the downloaded files. There are no separate checksum files, no detached signatures and no updater signing key.

## macOS: Gatekeeper verdict with a browser-style quarantine

```
$ xattr -w com.apple.quarantine "0083;<hex time>;Safari;<uuid>" momo-mac-arm64.dmg
$ spctl --assess --type open --context context:primary-signature -vv momo-mac-arm64.dmg
momo-mac-arm64.dmg: rejected
source=no usable signature                                  # the DMG itself is unsigned

$ hdiutil attach -readonly -nobrowse -noautoopen -mountpoint <tmp>/mnt momo-mac-arm64.dmg
$ ditto <tmp>/mnt/Momo.app <tmp>/app/Momo.app && xattr -w com.apple.quarantine "<same value>" <tmp>/app/Momo.app
$ spctl --assess --type execute -vv <tmp>/app/Momo.app
<tmp>/app/Momo.app: rejected
origin=Momo Code Signing                                    # exit 3

$ codesign -dv --verbose=4 <tmp>/app/Momo.app
Identifier=com.seuput.momo
Format=app bundle with Mach-O thin (arm64)
CodeDirectory v=20500 size=1488 flags=0x10000(runtime) hashes=36+7 location=embedded
Authority=Momo Code Signing
Signed Time=Nov 30, 2026 at 11:44:08 AM
TeamIdentifier=not set
Runtime Version=26.5.0

$ codesign --verify --deep --strict -vv <tmp>/app/Momo.app
valid on disk / satisfies its Designated Requirement        # exit 0

$ codesign -d -r- <tmp>/app/Momo.app
designated => identifier "com.seuput.momo" and certificate root = H"319df67387ab4066cfe706842033db6b46bf70ac"
                                                            # = certificateSha1 in scripts/mac-signing.json

$ syspolicy_check distribution <tmp>/app/Momo.app
Notary Ticket Missing — Severity: Fatal — A Notarization ticket is not stapled to this application.
```

Conclusion: the signature is intact and matches the pinned certificate, but Gatekeeper rejects the app because the
certificate is self-signed (no Team ID) and nothing is notarized. A downloaded copy is blocked on first launch.

## macOS guidance consulted in November 2026

- Apple Developer News, "Updates to runtime protection in macOS Sequoia" (2024-08-06), <https://developer.apple.com/news/?id=saqachfa>:
  "In macOS Sequoia, users will no longer be able to Control-click to override Gatekeeper when opening software that isn't
  signed correctly or notarized. They'll need to visit System Settings > Privacy & Security to review security information
  for software before allowing it to run."
- Mac User Guide, <https://support.apple.com/guide/mac-help/mh40616/mac>: Apple menu > System Settings > Privacy & Security >
  Security > "Open Anyway", then the login password. "This button is available for about an hour after you try to open the app."
  Korean, <https://support.apple.com/ko-kr/guide/mac-help/mh40616/mac>: 시스템 설정 > 개인정보 보호 및 보안 > 보안 > '그래도 열기',
  "앱을 열려고 했을 때부터 약 1시간 동안 이 버튼을 사용할 수 있습니다."
- "Safely open apps on your Mac", <https://support.apple.com/en-us/102445> (ko: <https://support.apple.com/ko-kr/102445>):
  after "Open Anyway" the warning reappears and you click "Open" (ko: '열기').
- Neither Apple page mentions Control-click/right-click any more. Right-click > Open still worked on macOS 14; Momo
  supports macOS 14+, so the docs give the Privacy & Security path, which works on every supported version.

For the separate rollback flow in v0.18.30, the [native launcher](../native/momo/crates/shell/src/launcher_main.rs)
checks a downloaded archive before staging the app and clearing quarantine. That code path does not establish
the first-launch behavior of a browser download.

## Windows: the installer is unsigned

A temporary Python script read the PE Certificate Table at data directory index 4.

```
machine=0x014c optional_magic=0x10b NumberOfRvaAndSizes=16
DataDirectory[4] (Certificate Table): offset=0x0 size=0
UNSIGNED (no Authenticode signature)
```

Nothing was run on the Windows desktop.

## Windows guidance consulted in November 2026

- Microsoft Defender SmartScreen overview, <https://learn.microsoft.com/en-us/windows/security/operating-system-security/virus-and-threat-protection/microsoft-defender-smartscreen/>:
  "If there's no reputation, the item is marked as a higher risk and presents a warning to the user."
  Available settings: "By default, Microsoft Defender SmartScreen allows users to bypass warnings ... run an unsafe file, even after being warned."
- Smart App Control FAQ, <https://support.microsoft.com/en-us/windows/what-is-smart-app-control-285ea03d-fa88-4d56-882e-6698afdb7003>
  (ko: 스마트 앱 컨트롤): an unsigned app is untrusted, and "There is currently no way to bypass Smart App Control protection
  for individual apps." (ko: "현재 개별 앱에 대한 스마트 앱 컨트롤 보호를 우회할 수 있는 방법은 없습니다.")
- SmartScreen in Microsoft Edge, <https://support.microsoft.com/en-us/topic/what-is-smartscreen-and-how-can-it-help-protect-me-1c9a874a-6826-be5e-45b1-67fa445a74c8>:
  "SmartScreen also checks your downloaded files against a list of well-known and popular downloads ... and warns you if your
  download is not on this list."

Not confirmed from an official Microsoft page: the exact dialog strings "Windows protected your PC" → "More info" → "Run anyway"
(Korean "Windows의 PC 보호" → "추가 정보" → "실행") and Edge's "isn't commonly downloaded" → "Keep" prompt. They appear only in
Microsoft Q&A answers and third-party guides; the docs use them as the long-standing UI wording.
