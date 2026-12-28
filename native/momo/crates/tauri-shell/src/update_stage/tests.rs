use super::*;
use std::cell::{Cell, RefCell};
use tempfile::{TempDir, tempdir};

const VERSION: &str = "0.18.0";
const BUSY: &str = "hdiutil: attach failed - Resource busy (exit status: 16)";
const ID: &str = "com.seuput.momo";

struct Fixture {
    home: TempDir,
    dmg: PathBuf,
    temp: PathBuf,
    own: PathBuf,
    system: Option<&'static str>,
    minimum: Option<&'static str>,
    version: Option<&'static str>,
    bundle_id: Option<&'static str>,
    own_id: Option<&'static str>,
    has_app: bool,
    failures: &'static [&'static str],
    /// How many attaches fail before one succeeds, as a runner still scanning a fresh image refuses them.
    busy: Cell<usize>,
    /// A failed attach leaves this file in the mount point.
    attach_leaves: Option<&'static str>,
    refuse_cleanup: bool,
    calls: RefCell<Vec<String>>,
}

impl Fixture {
    fn new() -> Self {
        let home = tempdir().unwrap();
        let updates = home.path().join("updates");
        fs::create_dir(&updates).unwrap();
        let dmg = updates.join("momo-0.18.0-arm64.dmg");
        fs::write(&dmg, b"test image").unwrap();
        Self {
            dmg,
            temp: home.path().join("mnt"),
            own: home.path().join("Own.app"),
            home,
            system: Some("14.0.0"),
            minimum: Some("14.0.0"),
            version: Some(VERSION),
            bundle_id: Some(ID),
            own_id: Some(ID),
            has_app: true,
            failures: &[],
            busy: Cell::new(0),
            attach_leaves: None,
            refuse_cleanup: false,
            calls: RefCell::default(),
        }
    }

    fn folder(&self) -> PathBuf {
        self.home.path().join("updates").join(VERSION)
    }

    fn sentinel(&self) -> PathBuf {
        fs::create_dir(self.folder()).unwrap();
        let file = self.folder().join("sentinel");
        fs::write(&file, "old").unwrap();
        file
    }

    fn stage(&self) -> Result<PathBuf, Failure> {
        stage_with(
            self.home.path(),
            &self.temp,
            &self.dmg,
            VERSION,
            &self.own,
            &|tool, args| self.tool(tool, args),
            &|wait| self.pause(wait),
        )
    }

    fn pause(&self, wait: Duration) {
        self.calls.borrow_mut().push(format!("pause {wait:?}"));
    }

    fn tool(&self, tool: &str, args: &[&OsStr]) -> Result<String, String> {
        let args: Vec<_> = args.iter().map(|s| s.to_str().unwrap()).collect();
        let op = match (tool, args.as_slice()) {
            (
                HDIUTIL,
                [
                    "attach",
                    "-nobrowse",
                    "-readonly",
                    "-noautoopen",
                    "-mountpoint",
                    _,
                    _,
                ],
            ) => "attach",
            (HDIUTIL, ["detach", _]) => "detach",
            (HDIUTIL, ["detach", "-force", _]) => "force",
            ("/usr/bin/sw_vers", ["-productVersion"]) => "system",
            ("/usr/bin/ditto", [_, _]) => "copy",
            ("/usr/bin/codesign", ["--verify", "--deep", "--strict", _]) => "sign",
            ("/usr/bin/plutil", ["-extract", key, "raw", "-o", "-", _]) => key,
            _ => panic!("unexpected tool: {tool} {args:?}"),
        };
        self.calls.borrow_mut().push(op.to_string());
        let refused = || format!("{tool}: {op} refused (exit status: 1)");
        if op == "attach" {
            let mount = Path::new(args[5]);
            assert_eq!(mount.parent(), Some(self.temp.as_path()));
            assert_eq!(Path::new(args[6]), self.dmg);
            if let Some(name) = self.attach_leaves {
                fs::write(mount.join(name), []).unwrap();
            }
            if self.busy.get() > 0 {
                self.busy.set(self.busy.get() - 1);
                return Err(BUSY.to_string());
            }
        }
        if self.failures.contains(&op) {
            return Err(refused());
        }
        match op {
            "system" => self.system.map(str::to_string).ok_or_else(refused),
            "attach" => {
                let mount = Path::new(args[5]);
                #[cfg(unix)]
                std::os::unix::fs::symlink(self.home.path(), mount.join("Alias.app")).unwrap();
                if self.has_app {
                    let contents = mount.join("Momo.app/Contents");
                    fs::create_dir_all(&contents).unwrap();
                    fs::write(contents.join("marker"), b"new").unwrap();
                }
                Ok(String::new())
            }
            "copy" => {
                let contents = Path::new(args[1]).join("Contents");
                fs::create_dir_all(&contents).unwrap();
                fs::copy(
                    Path::new(args[0]).join("Contents/marker"),
                    contents.join("marker"),
                )
                .unwrap();
                Ok(String::new())
            }
            "detach" | "force" => {
                let mount = Path::new(args.last().unwrap());
                if self.has_app {
                    fs::remove_dir_all(mount.join("Momo.app")).unwrap();
                }
                #[cfg(unix)]
                fs::remove_file(mount.join("Alias.app")).unwrap();
                if self.refuse_cleanup {
                    fs::write(mount.join("did not disappear"), []).unwrap();
                }
                Ok(String::new())
            }
            "sign" => {
                assert_eq!(Path::new(args[3]), self.folder().join("Momo.app"));
                Ok(String::new())
            }
            "LSMinimumSystemVersion" => {
                assert!(Path::new(args[5]).starts_with(&self.temp));
                self.minimum.map(str::to_string).ok_or_else(refused)
            }
            "CFBundleIdentifier" => {
                let plist = Path::new(args[5]);
                if plist == self.own.join("Contents/Info.plist") {
                    self.own_id.map(str::to_string).ok_or_else(refused)
                } else {
                    assert_eq!(plist, self.folder().join("Momo.app/Contents/Info.plist"));
                    self.bundle_id.map(str::to_string).ok_or_else(refused)
                }
            }
            "CFBundleShortVersionString" => {
                assert_eq!(
                    Path::new(args[5]),
                    self.folder().join("Momo.app/Contents/Info.plist")
                );
                self.version.map(str::to_string).ok_or_else(refused)
            }
            _ => panic!("unexpected operation: {op}"),
        }
    }
}

#[test]
fn refuses_old_unavailable_or_invalid_host_before_touching_staging() {
    for version in [
        Some("12.7.6"),
        Some("13.6.9"),
        Some(""),
        Some("14.beta"),
        Some("14.0.0.0"),
        Some("999999999999999999999.0"),
        Some("14.00"),
        Some("9007199254740992"),
        None,
    ] {
        let mut f = Fixture::new();
        f.system = version;
        let old = f.sentinel();
        assert_eq!(f.stage().unwrap_err().reason, Some("compatibility"));
        assert_eq!(fs::read(old).unwrap(), b"old");
        assert!(!f.temp.exists());
        assert_eq!(*f.calls.borrow(), ["system"]);
    }
}

#[test]
fn checks_the_mounted_minimum_before_replacing_staging() {
    for minimum in [
        Some("15.0"),
        Some(""),
        Some("14.beta"),
        Some("14.0.0.0"),
        Some("999999999999999999999.0"),
        None,
    ] {
        let mut f = Fixture::new();
        f.minimum = minimum;
        let old = f.sentinel();
        assert_eq!(f.stage().unwrap_err().reason, Some("compatibility"));
        assert_eq!(fs::read(old).unwrap(), b"old");
        assert_eq!(
            *f.calls.borrow(),
            ["system", "attach", "LSMinimumSystemVersion", "detach"]
        );
        assert_eq!(fs::read_dir(&f.temp).unwrap().count(), 0);
    }
}

#[test]
fn returns_only_the_verified_app_after_detaching() {
    for failures in [&[][..], &["detach"][..]] {
        let mut f = Fixture::new();
        f.system = Some("14");
        f.minimum = Some("14.0");
        f.failures = failures;
        let old = f.sentinel();
        let staged = f.stage().unwrap();
        assert!(!old.exists());
        assert_eq!(staged, f.folder().join("Momo.app"));
        assert_eq!(fs::read(staged.join("Contents/marker")).unwrap(), b"new");
        assert_eq!(fs::read_dir(f.folder()).unwrap().count(), 1);
        assert_eq!(fs::read_dir(&f.temp).unwrap().count(), 0);
        let mut expected = vec![
            "system",
            "attach",
            "LSMinimumSystemVersion",
            "copy",
            "detach",
        ];
        if !failures.is_empty() {
            expected.push("force");
        }
        expected.extend([
            "sign",
            "CFBundleIdentifier",
            "CFBundleIdentifier",
            "CFBundleShortVersionString",
        ]);
        assert_eq!(*f.calls.borrow(), expected);
    }
}

#[test]
fn rejects_wrong_identity_version_signature_or_unreadable_plist_and_removes_the_copy() {
    for case in ["id", "own", "version", "missing", "sign"] {
        let mut f = Fixture::new();
        match case {
            "id" => f.bundle_id = Some("com.example.other"),
            "own" => f.own_id = None,
            "version" => f.version = Some("0.18.00"),
            "missing" => f.bundle_id = None,
            "sign" => f.failures = &["sign"],
            _ => unreachable!(),
        }
        assert_eq!(f.stage().unwrap_err().reason, Some("verify"));
        assert!(!f.folder().exists());
        assert_eq!(fs::read_dir(&f.temp).unwrap().count(), 0);
    }
}

#[test]
fn reports_mount_missing_and_copy_refusals_and_cleans_the_mountpoint() {
    for reason in ["mount", "missing", "copy"] {
        let mut f = Fixture::new();
        match reason {
            "mount" => f.failures = &["attach"],
            "missing" => f.has_app = false,
            _ => f.failures = &["copy"],
        }
        assert_eq!(f.stage().unwrap_err().reason, Some(reason));
        assert_eq!(fs::read_dir(&f.temp).unwrap().count(), 0);
        assert_eq!(
            f.calls.borrow().iter().any(|v| v == "detach"),
            reason != "mount"
        );
        assert_eq!(
            f.calls.borrow().iter().any(|v| v == "copy"),
            reason == "copy"
        );
    }
}

#[test]
fn retries_a_refused_attach_after_short_pauses_and_then_stages_the_same_way() {
    for busy in [1, 3] {
        let f = Fixture::new();
        f.busy.set(busy);
        let staged = f.stage().unwrap();
        assert_eq!(staged, f.folder().join("Momo.app"));
        assert_eq!(fs::read(staged.join("Contents/marker")).unwrap(), b"new");
        assert_eq!(fs::read_dir(&f.temp).unwrap().count(), 0);
        let retries = [
            "attach", "pause 1s", "attach", "pause 2s", "attach", "pause 4s",
        ];
        let mut expected = vec!["system"];
        expected.extend(&retries[..busy * 2]);
        expected.extend([
            "attach",
            "LSMinimumSystemVersion",
            "copy",
            "detach",
            "sign",
            "CFBundleIdentifier",
            "CFBundleIdentifier",
            "CFBundleShortVersionString",
        ]);
        assert_eq!(*f.calls.borrow(), expected);
    }
}

#[test]
fn temporary_unavailability_after_four_tries_allows_only_one_more_read_only_attach() {
    const UNAVAILABLE: &str =
        "hdiutil: attach failed - Resource temporarily unavailable (exit status: 1)";
    for busy in [4, 5] {
        let f = Fixture::new();
        f.busy.set(busy);
        let old = f.sentinel();
        let reply = stage_with(
            f.home.path(),
            &f.temp,
            &f.dmg,
            VERSION,
            &f.own,
            &|tool, args| {
                f.tool(tool, args).map_err(|why| {
                    assert_eq!(why, BUSY);
                    UNAVAILABLE.to_owned()
                })
            },
            &|wait| f.pause(wait),
        );
        assert_eq!(
            &f.calls.borrow()[..10],
            [
                "system", "attach", "pause 1s", "attach", "pause 2s", "attach", "pause 4s",
                "attach", "pause 8s", "attach"
            ]
        );
        if busy == 4 {
            assert_eq!(reply.unwrap(), f.folder().join("Momo.app"));
            assert_eq!(
                f.calls.borrow().last().unwrap(),
                "CFBundleShortVersionString"
            );
        } else {
            let error = reply.unwrap_err();
            assert_eq!(error.reason, Some("mount"));
            assert!(error.message.ends_with(&format!("try 5: {UNAVAILABLE}")));
            assert_eq!(f.calls.borrow().len(), 10);
            assert_eq!(fs::read(old).unwrap(), b"old");
        }
        assert_eq!(fs::read_dir(&f.temp).unwrap().count(), 0);
    }
}

#[test]
fn detects_an_exclusive_image_lock_even_if_hdiutil_localizes_the_error() {
    let f = Fixture::new();
    let image = fs::File::open(&f.dmg).unwrap();
    image.lock().unwrap();
    assert!(temporarily_unavailable(&f.dmg, "localized"));
    drop(image);
    assert!(!temporarily_unavailable(&f.dmg, "localized"));
}

#[test]
fn never_retries_if_the_image_or_mount_changes_during_a_pause() {
    for change in ["mount", "image", "link"] {
        let f = Fixture::new();
        let mount = tempdir().unwrap();
        let attempts = Cell::new(0);
        let error = attach(
            &f.dmg,
            mount.path(),
            &|_, _| {
                attempts.set(attempts.get() + 1);
                Err(BUSY.to_owned())
            },
            &|_| {
                let saved = f.home.path().join("old.dmg");
                if change == "mount" {
                    fs::write(mount.path().join("occupied"), []).unwrap();
                } else {
                    fs::rename(&f.dmg, &saved).unwrap();
                    if change == "link" {
                        std::os::unix::fs::symlink(saved, &f.dmg).unwrap();
                    } else {
                        fs::copy(saved, &f.dmg).unwrap();
                    }
                }
            },
        )
        .unwrap_err();
        assert_eq!(error.reason, Some("mount"));
        assert_eq!(attempts.get(), 1);
    }
}

#[test]
fn an_attach_refused_on_every_try_names_each_reason_and_touches_nothing() {
    let f = Fixture::new();
    f.busy.set(usize::MAX);
    let old = f.sentinel();
    let error = f.stage().unwrap_err();
    assert_eq!(error.reason, Some("mount"));
    assert_eq!(
        error.message,
        format!(
            "hdiutil could not attach {}: try 1: {BUSY}; try 2: {BUSY}; try 3: {BUSY}; try 4: {BUSY}",
            f.dmg.display()
        )
    );
    assert_eq!(
        *f.calls.borrow(),
        [
            "system", "attach", "pause 1s", "attach", "pause 2s", "attach", "pause 4s", "attach"
        ]
    );
    assert_eq!(fs::read(old).unwrap(), b"old");
    assert_eq!(fs::read_dir(&f.temp).unwrap().count(), 0);
}

#[test]
fn never_retries_an_attach_over_a_mount_point_a_failed_try_changed() {
    let mut f = Fixture::new();
    f.failures = &["attach"];
    f.attach_leaves = Some("left by hdiutil");
    let error = f.stage().unwrap_err();
    assert_eq!(*f.calls.borrow(), ["system", "attach"]);
    assert_eq!(error.message, "Update staging and mount cleanup failed");
    assert_eq!(error.errors[0].reason, Some("mount"));
    assert_eq!(
        error.errors[0].message,
        format!(
            "hdiutil could not attach {}: {HDIUTIL}: attach refused (exit status: 1)",
            f.dmg.display()
        )
    );
    assert!(error.errors[1].message.contains("rmdir"));
}

#[test]
fn copy_and_signature_refusals_carry_the_tools_reason() {
    let mut f = Fixture::new();
    f.failures = &["copy"];
    let error = f.stage().unwrap_err();
    assert_eq!(error.reason, Some("copy"));
    assert!(
        error
            .message
            .ends_with("out of the DMG: /usr/bin/ditto: copy refused (exit status: 1)"),
        "{}",
        error.message
    );
    let mut f = Fixture::new();
    f.failures = &["sign"];
    let error = f.stage().unwrap_err();
    assert_eq!(error.reason, Some("verify"));
    assert!(
        error
            .message
            .ends_with(": codesign refused it: /usr/bin/codesign: sign refused (exit status: 1)"),
        "{}",
        error.message
    );
}

#[test]
fn failed_detaches_leave_the_mounted_image_intact_and_follow_any_copy_error() {
    for minimum in ["15", "14"] {
        let mut f = Fixture::new();
        f.minimum = Some(minimum);
        f.failures = &["detach", "force"];
        let err = f.stage().unwrap_err();
        let mut reasons = vec![Some("mount"), Some("mount")];
        if minimum == "15" {
            reasons.insert(0, Some("compatibility"));
        }
        assert_eq!(err.message, "Could not detach the update disk image");
        assert_eq!(
            err.errors.iter().map(|e| e.reason).collect::<Vec<_>>(),
            reasons
        );
        assert!(err.errors.last().unwrap().message.contains("detach -force"));
        // Each refusal carries what hdiutil said.
        for (failure, op) in err.errors.iter().rev().zip(["force", "detach"]) {
            assert!(
                failure
                    .message
                    .ends_with(&format!("failed: {HDIUTIL}: {op} refused (exit status: 1)")),
                "{}",
                failure.message
            );
        }
        let mount = fs::read_dir(&f.temp)
            .unwrap()
            .next()
            .unwrap()
            .unwrap()
            .path();
        assert_eq!(
            fs::read(mount.join("Momo.app/Contents/marker")).unwrap(),
            b"new"
        );
        assert!(!f.calls.borrow().iter().any(|v| v == "sign"));
    }
}

#[test]
fn rmdir_failure_preserves_the_original_failure_or_stands_alone() {
    for minimum in ["15", "14"] {
        let mut f = Fixture::new();
        f.minimum = Some(minimum);
        f.refuse_cleanup = true;
        let error = f.stage().unwrap_err();
        assert_eq!(error.reason, None);
        if minimum == "15" {
            assert_eq!(error.message, "Update staging and mount cleanup failed");
            assert_eq!(error.errors.len(), 2);
            assert_eq!(error.errors[0].reason, Some("compatibility"));
            assert!(error.errors[1].message.contains("rmdir"));
        } else {
            assert!(error.message.contains("rmdir"));
        }
        assert!(!f.calls.borrow().iter().any(|v| v == "sign"));
    }
}

#[test]
fn refuses_paths_outside_updates_and_reserved_names_without_mounting() {
    let f = Fixture::new();
    let keep = f.sentinel();
    for (version, dmg) in [
        ("../0.18.0", &f.dmg),
        ("swap.log", &f.dmg),
        (".", &f.dmg),
        (VERSION, &keep),
    ] {
        let result = stage_with(
            f.home.path(),
            &f.temp,
            dmg,
            version,
            &f.own,
            &|tool, args| f.tool(tool, args),
            &|wait| f.pause(wait),
        );
        assert_eq!(result.unwrap_err().reason, Some("mount"));
    }
    let nested = f.folder().join("mount-here");
    let result = stage_with(
        f.home.path(),
        &nested,
        &f.dmg,
        VERSION,
        &f.own,
        &|tool, args| f.tool(tool, args),
        &|wait| f.pause(wait),
    );
    assert_eq!(result.unwrap_err().reason, Some("mount"));
    assert!(!nested.exists());
    assert_eq!(fs::read(keep).unwrap(), b"old");
    assert!(!f.temp.exists());
}

#[cfg(unix)]
#[test]
fn never_follows_staging_or_image_symlinks_outside_the_profile() {
    use std::os::unix::fs::symlink;
    let f = Fixture::new();
    let elsewhere = tempdir().unwrap();
    let keep = elsewhere.path().join("keep");
    fs::write(&keep, "old").unwrap();
    symlink(elsewhere.path(), f.folder()).unwrap();
    f.stage().unwrap();
    assert_eq!(fs::read(&keep).unwrap(), b"old");
    fs::remove_file(&f.dmg).unwrap();
    symlink(&keep, &f.dmg).unwrap();
    assert_eq!(f.stage().unwrap_err().reason, Some("mount"));
    fs::remove_dir_all(f.home.path().join("updates")).unwrap();
    symlink(elsewhere.path(), f.home.path().join("updates")).unwrap();
    fs::write(elsewhere.path().join(f.dmg.file_name().unwrap()), "image").unwrap();
    assert_eq!(f.stage().unwrap_err().reason, Some("mount"));
    assert_eq!(fs::read(keep).unwrap(), b"old");
}

// Run 50395377122 exhausted all four attach attempts while these tests shared a Mac.
// Keep each real image's create, attach and detach together.
#[cfg(target_os = "macos")]
fn lock_hdiutil() -> std::sync::MutexGuard<'static, ()> {
    static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    LOCK.lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

#[cfg(target_os = "macos")]
#[test]
fn stages_a_real_signed_bundle_from_a_read_only_dmg() {
    use std::process::Command;
    let dir = tempdir().unwrap();
    let source = dir.path().join("image");
    let app = source.join("Momo.app");
    let contents = app.join("Contents");
    fs::create_dir_all(contents.join("MacOS")).unwrap();
    fs::copy("/bin/echo", contents.join("MacOS/fixture")).unwrap();
    fs::write(
        contents.join("Info.plist"),
        format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0"><dict>
<key>CFBundleIdentifier</key><string>{ID}</string>
<key>CFBundleShortVersionString</key><string>{VERSION}</string>
<key>CFBundleVersion</key><string>1</string>
<key>CFBundleExecutable</key><string>fixture</string>
<key>CFBundleName</key><string>Momo</string>
<key>CFBundlePackageType</key><string>APPL</string>
<key>LSMinimumSystemVersion</key><string>14.0.0</string>
</dict></plist>"#
        ),
    )
    .unwrap();
    let sign = Command::new("/usr/bin/codesign")
        .args(["--force", "--sign", "-", "--timestamp=none"])
        .arg(&app)
        .output()
        .unwrap();
    assert!(
        sign.status.success(),
        "{}",
        String::from_utf8_lossy(&sign.stderr)
    );
    std::os::unix::fs::symlink("/Applications", source.join("Applications")).unwrap();
    let updates = dir.path().join("updates");
    fs::create_dir(&updates).unwrap();
    let dmg = updates.join("momo-0.18.0-arm64.dmg");
    let _guard = lock_hdiutil();
    let create = Command::new(HDIUTIL)
        .args(["create", "-format", "UDZO", "-srcfolder"])
        .arg(source)
        .arg(&dmg)
        .output()
        .unwrap();
    assert!(
        create.status.success(),
        "{}",
        String::from_utf8_lossy(&create.stderr)
    );
    // A failed detach must not put a live volume below any test TempDir destructor.
    let mount_root = tempdir().unwrap().keep();
    let reply = stage(dir.path(), &mount_root, &dmg, VERSION, &app);
    assert!(
        matches!(&reply, StageReply::Staged { staged } if staged == &updates.join(VERSION).join("Momo.app")),
        "{reply:?}"
    );
    fs::remove_dir(mount_root).unwrap();
    assert_eq!(
        fs::read(
            updates
                .join(VERSION)
                .join("Momo.app/Contents/MacOS/fixture")
        )
        .unwrap(),
        fs::read(contents.join("MacOS/fixture")).unwrap()
    );
}

#[test]
fn reads_thin_and_universal_mach_o_cpu_types() {
    let thin = |magic: u32, cpu: u32| {
        let mut head = magic.to_le_bytes().to_vec();
        head.extend(cpu.to_le_bytes());
        head
    };
    assert_eq!(macho_archs(&thin(0xfeed_facf, 0x0100_000c)), ["arm64"]);
    assert_eq!(macho_archs(&thin(0xfeed_facf, 0x0100_0007)), ["x64"]);
    assert_eq!(macho_archs(&thin(0xfeed_face, 7)), ["ia32"]);
    let fat = |magic: u32, entry: usize, cpus: &[u32]| {
        let mut head = magic.to_be_bytes().to_vec();
        head.extend(u32::try_from(cpus.len()).unwrap().to_be_bytes());
        for cpu in cpus {
            let mut slice = vec![0u8; entry];
            slice[..4].copy_from_slice(&cpu.to_be_bytes());
            head.extend(slice);
        }
        head
    };
    assert_eq!(
        macho_archs(&fat(0xcafe_babe, 20, &[0x0100_0007, 0x0100_000c])),
        ["x64", "arm64"]
    );
    assert_eq!(
        macho_archs(&fat(0xcafe_babf, 32, &[0x0100_000c, 0x0100_000c])),
        ["arm64"]
    );
    // Cut short, not Mach-O, unknown CPUs, or a Java class file's version where the slice count would be.
    let mut short = fat(0xcafe_babe, 20, &[0x0100_000c, 0x0100_0007]);
    short.truncate(30);
    assert!(macho_archs(&short).is_empty());
    assert!(macho_archs(b"MZ\x90\x00").is_empty());
    assert!(macho_archs(&thin(0xfeed_facf, 0x0100_0012)).is_empty());
    assert!(macho_archs(&[0xca, 0xfe, 0xba, 0xbe, 0, 0, 0, 0x34]).is_empty());
    assert!(macho_archs(&[]).is_empty());
}

#[test]
fn inspect_refuses_images_outside_updates_or_behind_links_without_mounting() {
    let f = Fixture::new();
    let never =
        |tool: &str, _: &[&OsStr]| -> Result<String, String> { panic!("{tool} must not run") };
    let still = |wait: Duration| panic!("nothing to wait {wait:?} for");
    let outside = f.home.path().join("momo-local.dmg");
    fs::write(&outside, "image").unwrap();
    let not_image = f.home.path().join("updates").join("momo-local.exe");
    fs::write(&not_image, "image").unwrap();
    for dmg in [
        &outside,
        &not_image,
        &f.home.path().join("updates/missing.dmg"),
    ] {
        let error = inspect_with(f.home.path(), &f.temp, dmg, &never, &still).unwrap_err();
        assert_eq!(error.reason, Some("mount"), "{dmg:?}");
    }
    let nested = f.home.path().join("updates").join("mnt");
    let error = inspect_with(f.home.path(), &nested, &f.dmg, &never, &still).unwrap_err();
    assert_eq!(error.reason, Some("mount"));
    #[cfg(unix)]
    {
        let link = f.home.path().join("updates").join("momo-0.0.0-local.dmg");
        std::os::unix::fs::symlink(&outside, &link).unwrap();
        let error = inspect_with(f.home.path(), &f.temp, &link, &never, &still).unwrap_err();
        assert_eq!(error.reason, Some("mount"));
    }
    assert!(!f.temp.exists());
}

/// A real read-only image holding `Momo.app` whose executable is `/bin/echo` (or a link to it with `link`).
#[cfg(target_os = "macos")]
fn real_local_image(dir: &Path, link: bool) -> PathBuf {
    use std::process::Command;
    let source = dir.join("image");
    let contents = source.join("Momo.app/Contents");
    fs::create_dir_all(contents.join("MacOS")).unwrap();
    if link {
        std::os::unix::fs::symlink("/bin/echo", contents.join("MacOS/fixture")).unwrap();
    } else {
        fs::copy("/bin/echo", contents.join("MacOS/fixture")).unwrap();
    }
    fs::write(
        contents.join("Info.plist"),
        format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0"><dict>
<key>CFBundleIdentifier</key><string>{ID}</string>
<key>CFBundleShortVersionString</key><string>0.3.0</string>
<key>CFBundleExecutable</key><string>fixture</string>
<key>CFBundlePackageType</key><string>APPL</string>
<key>LSMinimumSystemVersion</key><string>14.0.0</string>
</dict></plist>"#
        ),
    )
    .unwrap();
    std::os::unix::fs::symlink("/Applications", source.join("Applications")).unwrap();
    let updates = dir.join("updates");
    fs::create_dir_all(&updates).unwrap();
    let dmg = updates.join("momo-0.0.0-local.dmg");
    let create = Command::new(HDIUTIL)
        .args(["create", "-format", "UDZO", "-srcfolder"])
        .arg(&source)
        .arg(&dmg)
        .output()
        .unwrap();
    assert!(
        create.status.success(),
        "{}",
        String::from_utf8_lossy(&create.stderr)
    );
    dmg
}

#[cfg(target_os = "macos")]
#[test]
fn inspects_a_real_local_build_image_and_leaves_nothing_mounted_or_staged() {
    let dir = tempdir().unwrap();
    let _guard = lock_hdiutil();
    let dmg = real_local_image(dir.path(), false);
    let mount_root = tempdir().unwrap().keep();
    let reply = inspect(dir.path(), &mount_root, &dmg);
    let InspectReply::Inspected { inspected } = reply else {
        panic!("{reply:?}");
    };
    assert_eq!(inspected.bundle_id.as_deref(), Some(ID));
    assert_eq!(inspected.version.as_deref(), Some("0.3.0"));
    assert_eq!(inspected.minimum_system_version.as_deref(), Some("14.0.0"));
    // /bin/echo is universal: Intel and Apple silicon.
    assert!(inspected.archs.contains(&"arm64"), "{:?}", inspected.archs);
    assert!(inspected.archs.contains(&"x64"), "{:?}", inspected.archs);
    assert_eq!(fs::read_dir(&mount_root).unwrap().count(), 0);
    fs::remove_dir(mount_root).unwrap();
    let left: Vec<_> = fs::read_dir(dir.path().join("updates"))
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .collect();
    assert_eq!(left, ["momo-0.0.0-local.dmg"]);
}

#[cfg(target_os = "macos")]
#[test]
fn refuses_a_local_build_whose_executable_is_a_link() {
    let dir = tempdir().unwrap();
    let _guard = lock_hdiutil();
    let dmg = real_local_image(dir.path(), true);
    let mount_root = tempdir().unwrap().keep();
    let reply = inspect(dir.path(), &mount_root, &dmg);
    assert!(
        matches!(&reply, InspectReply::Failed { error } if error.reason == Some("malformed")),
        "{reply:?}"
    );
    assert_eq!(fs::read_dir(&mount_root).unwrap().count(), 0);
    fs::remove_dir(mount_root).unwrap();
}
