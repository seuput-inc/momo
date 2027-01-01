//! Check the installed tree before layout can mistake a missing preload for a checkout.
use base64::{Engine, engine::general_purpose::STANDARD};
use serde_json::{Value, json};
use sha2::{Digest, Sha512};
use shell_core::startup;
use std::{
    fs::{self, File},
    io::{self, Read},
    path::Path,
};

pub(super) fn layout(dir: &Path, env: startup::LayoutEnv) -> Result<startup::Layout, String> {
    for name in [
        "resources/app/out/preload/tauri.js",
        "resources/app/out/renderer/index.html",
        "resources/momo-bin/momo-core.exe",
        "resources/momo-bin/momo.exe",
    ] {
        File::open(dir.join(name))
            .and_then(|mut f| f.read_exact(&mut [0]))
            .map_err(|e| format!("{name}: {e}"))?;
    }
    startup::layout(dir, &dir.join("resources"), env, |p| p.is_file())
}

const PROOF: &str = "update-repair.json";

pub(super) fn remember(profile: &Path, current: &str, installer: &Value) -> io::Result<()> {
    let proof = json!({"from":current,"to":installer["version"],"sha512":installer["sha512"]});
    crate::profile_file::replace(profile, PROOF, &serde_json::to_vec(&proof)?)
}

fn plain(path: &Path, directory: bool) -> io::Result<()> {
    let meta = fs::symlink_metadata(path)?;
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
        if meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return Err(io::Error::other("linked recovery path"));
        }
    }
    if (directory && !meta.is_dir()) || (!directory && !meta.is_file()) {
        return Err(io::Error::other("unexpected recovery path type"));
    }
    Ok(())
}

fn repair(
    profile: &Path,
    current: &str,
    setup: &Path,
    launch: impl FnOnce(&Path) -> io::Result<u32>,
) -> io::Result<u32> {
    let proof = profile.join(PROOF);
    plain(&proof, false)?;
    let record: Value = serde_json::from_reader(File::open(&proof)?)?;
    let target = record["to"]
        .as_str()
        .ok_or_else(|| io::Error::other("missing repair version"))?;
    if current == "0.0.0" || (record["from"] != current && target != current) {
        return Err(io::Error::other("unrelated repair version"));
    }
    let failed = profile.join("update-start-failed.json");
    if failed.try_exists()? {
        let failure: Value = serde_json::from_reader(File::open(failed)?)?;
        if failure["version"] == target {
            return Err(io::Error::other("version previously failed"));
        }
    }
    let pending = setup
        .parent()
        .ok_or_else(|| io::Error::other("missing pending directory"))?;
    plain(
        pending
            .parent()
            .ok_or_else(|| io::Error::other("missing cache"))?,
        true,
    )?;
    plain(pending, true)?;
    plain(setup, false)?;
    let marker = setup.with_added_extension("version");
    plain(&marker, false)?;
    if fs::read_to_string(marker)? != target {
        return Err(io::Error::other("setup version changed"));
    }
    let mut options = File::options();
    options.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_SHARE_READ;
        options.share_mode(FILE_SHARE_READ);
    }
    let mut file = options.open(setup)?;
    let mut hash = Sha512::new();
    let mut buffer = vec![0; 1 << 20];
    loop {
        let n = file.read(&mut buffer)?;
        if n == 0 {
            break;
        }
        hash.update(&buffer[..n]);
    }
    if record["sha512"] != STANDARD.encode(hash.finalize()) {
        return Err(io::Error::other("setup SHA-512 mismatch"));
    }
    // Consume before spawning. Even a failed setup that restarts this same broken
    // installation cannot recursively start another setup.
    fs::remove_file(proof)?;
    launch(setup)
}

#[cfg(windows)]
pub(super) fn failed(dir: &Path, profile: &Path, reason: &str, supervised: bool) {
    use crate::{
        labels::{self, Lang},
        log, update_setup,
    };
    use shell_core::{
        dialog_spec::{DialogCancel, MessageBoxSpec},
        sys,
    };
    let version = crate::ipc_router::app_version(&dir.join("resources/app/package.json"));
    log::log(
        "update.startFailed",
        json!({"version":version,"reason":reason,"supervised":supervised}),
    );
    // NSIS is waiting for the first page. Exit immediately so that it can
    // put its backup back, without a second installer or a modal blocking it.
    if supervised {
        return;
    }
    let attempt = update_setup::cached_setup()
        .ok_or_else(|| io::Error::other("no local app data"))
        .and_then(|setup| {
            repair(profile, &version, &setup, |file| {
                update_setup::start(file, &["--updated", "/S", "--force-run"])
            })
        });
    let lang = if sys::system::user_locale_name().starts_with("ko") {
        Lang::Ko
    } else {
        Lang::En
    };
    let key = match attempt {
        Ok(pid) => {
            log::log("update.repairStarted", json!({"pid":pid}));
            "updates.repairing"
        }
        Err(error) => {
            log::log(
                "update.repairUnavailable",
                json!({"reason":error.to_string()}),
            );
            "updates.reinstall"
        }
    };
    let spec = MessageBoxSpec::from_json(&json!({
        "type":"warning","message":labels::text(lang,"updates.startFailed"),
        "detail":format!("{reason}\n\n{}",labels::text(lang,key))
    }));
    let cancel = std::sync::Arc::new(DialogCancel::default());
    if key == "updates.repairing" {
        // Let NSIS acquire the directory even on an unattended machine.
        let timer = cancel.clone();
        if std::thread::Builder::new()
            .spawn(move || {
                std::thread::sleep(std::time::Duration::from_secs(8));
                timer.cancel();
            })
            .is_err()
        {
            return;
        }
    }
    if let Err(error) = sys::dialogs::message_box(0, &spec, &cancel) {
        log::log("update.noticeFailed", json!({"reason":error}));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn broken_install_names_the_unreadable_resource_even_with_a_checkout_override() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path();
        let files = [
            "Momo.exe",
            "resources/momo-bin/momo-core.exe",
            "resources/momo-bin/momo.exe",
            "resources/app/out/renderer/index.html",
            "resources/app/out/preload/tauri.js",
        ];
        for name in files {
            let file = dir.join(name);
            fs::create_dir_all(file.parent().unwrap()).unwrap();
            fs::write(file, "ok").unwrap();
        }
        let inspect = || {
            layout(
                dir,
                startup::LayoutEnv {
                    app_dir: Some(dir.join("checkout")),
                    ..Default::default()
                },
            )
        };
        assert!(inspect().unwrap().packaged);
        for name in files[1..].iter().rev() {
            let file = dir.join(name);
            fs::remove_file(&file).unwrap();
            assert!(inspect().unwrap_err().contains(name));
            fs::write(&file, "").unwrap();
            assert!(inspect().unwrap_err().contains(name));
            fs::write(file, "ok").unwrap();
        }
    }

    #[test]
    fn verified_installer_gets_one_attempt_even_if_it_fails() {
        let temp = tempfile::tempdir().unwrap();
        let profile = temp.path();
        let setup = profile.join("momo-updater/pending/momo-windows-setup.exe");
        fs::create_dir_all(setup.parent().unwrap()).unwrap();
        let proof =
            json!({"version":"2.0.0","sha512":STANDARD.encode(Sha512::digest(b"verified"))});
        let prefs = profile.join("prefs.json");
        fs::write(&prefs, "untouched").unwrap();
        let run = |version| repair(profile, version, &setup, |_| panic!("unexpected installer"));
        fs::write(&setup, "verified").unwrap();
        let marker = setup.with_added_extension("version");
        fs::write(&marker, "2.0.0").unwrap();
        assert!(run("2.0.0").is_err());
        remember(profile, "1.0.0", &proof).unwrap();
        assert!(run("3.0.0").is_err());
        fs::write(&marker, "1.0.0").unwrap();
        assert!(run("1.0.0").is_err());
        fs::write(&marker, "2.0.0").unwrap();
        fs::write(&setup, "changed").unwrap();
        assert!(run("1.0.0").unwrap_err().to_string().contains("SHA-512"));
        fs::write(&setup, "verified").unwrap();
        let held = profile.join("update-start-failed.json");
        fs::write(&held, r#"{"version":"2.0.0"}"#).unwrap();
        assert!(run("1.0.0").is_err());
        fs::remove_file(held).unwrap();
        let result = repair(profile, "2.0.0", &setup, |path| {
            assert_eq!(path, setup);
            #[cfg(windows)]
            assert!(File::options().write(true).open(path).is_err());
            Err(io::Error::other("launch refused"))
        });
        assert_eq!(result.unwrap_err().to_string(), "launch refused");
        assert!(run("2.0.0").is_err());
        remember(profile, "1.0.0", &proof).unwrap();
        assert_eq!(repair(profile, "1.0.0", &setup, |_| Ok(42)).unwrap(), 42);
        assert!(run("2.0.0").is_err());
        assert_eq!(fs::read_to_string(prefs).unwrap(), "untouched");
    }
}
