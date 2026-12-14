// Windows enables WS_EX_LAYERED on WS_CHILD windows (used by `windows_chrome` for the shaped
// title-bar input overlay over WebView2) only when the executable manifest declares Windows 8+
// OS compatibility. Keep tauri-build's Common-Controls v6 dependency alongside `<compatibility>`.
const WINDOWS_APP_MANIFEST: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<assembly xmlns="urn:schemas-microsoft-com:asm.v1" manifestVersion="1.0">
  <dependency>
    <dependentAssembly>
      <assemblyIdentity
        type="win32"
        name="Microsoft.Windows.Common-Controls"
        version="6.0.0.0"
        processorArchitecture="*"
        publicKeyToken="6595b64144ccf1df"
        language="*"
      />
    </dependentAssembly>
  </dependency>
  <compatibility xmlns="urn:schemas-microsoft-com:compatibility.v1">
    <application>
      <supportedOS Id="{8e0f7a12-bfb3-4fe8-b9a5-48fd50a15a9a}"/>
      <supportedOS Id="{1f676c76-80e1-4239-95bb-83d0f6d0da78}"/>
      <supportedOS Id="{4a2f28e3-53b9-4441-ba9c-d69d4a4a6e38}"/>
    </application>
  </compatibility>
</assembly>
"#;

#[path = "../core/release_link.rs"]
mod release_link;

fn main() {
    // `scripts/build-tauri.ts`'s macOS release link arguments (`releaseLinkEnv`: export `_main` alone) go to this
    // package's binaries only, `momo-shell` and the `Momo` launcher: ld64 otherwise puts every global symbol into each
    // executable's export trie, whose bytes Apple's strip keeps.
    release_link::forward();
    // Momo starts directly on Tauri 2 with no legacy Electron rollback target.
    println!("cargo:rustc-env=MOMO_LAST_ELECTRON_TAG=");
    // tauri.conf.json's `version` is the app's package.json, which tauri-build writes into the Windows version resource
    // (ProductVersion): a version bump must re-run this script.
    println!("cargo:rerun-if-changed=../../../../package.json");
    // tauri-codegen embeds Info.plist (merged with CFBundleName and the versions) as the shell's __TEXT,__info_plist.
    // The shell runs as Contents/MacOS/momo-shell, not the bundle's CFBundleExecutable, so Foundation takes the main
    // bundle's identity from that embedded copy: without its CFBundleIdentifier the identifier is nil and
    // UNUserNotificationCenter refuses every notification (0.133.0's `notification.failed`; package-mac.ts checks it).
    println!("cargo:rerun-if-changed=Info.plist");
    tauri_build::try_build(tauri_build::Attributes::new().windows_attributes(
        tauri_build::WindowsAttributes::new().app_manifest(WINDOWS_APP_MANIFEST),
    ))
    .expect("failed to run tauri-build");
}
