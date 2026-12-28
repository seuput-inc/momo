use serde::Serialize;
use std::ffi::{OsStr, OsString};
use std::fs;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::time::Duration;

mod system;
#[cfg(test)]
mod tests;

#[derive(Debug, Serialize)]
#[serde(untagged)]
pub(crate) enum StageReply {
    Staged { staged: PathBuf },
    Failed { error: Failure },
}

/// What the local build switch reads from a picked image (`app.inspectUpdateBundle`); main decides compatibility.
#[derive(Debug, Serialize)]
#[serde(untagged)]
pub(crate) enum InspectReply {
    Inspected { inspected: Inspected },
    Failed { error: Failure },
}

#[derive(Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Inspected {
    bundle_id: Option<String>,
    version: Option<String>,
    minimum_system_version: Option<String>,
    /// The CPU types the bundle's executable holds (`arm64`, `x64`, `ia32`, `arm`); empty when it is no Mach-O.
    archs: Vec<&'static str>,
}

#[derive(Debug, Serialize)]
pub(crate) struct Failure {
    message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    reason: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    errno: Option<i32>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    errors: Vec<Failure>,
}

impl Failure {
    fn new(reason: &'static str, message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            reason: Some(reason),
            errno: None,
            errors: Vec::new(),
        }
    }

    fn aggregate(message: &str, errors: Vec<Self>) -> Self {
        Self {
            message: message.into(),
            reason: None,
            errno: None,
            errors,
        }
    }
}

fn io_error(op: &str, path: &Path, error: std::io::Error) -> Failure {
    let errno = error.raw_os_error().map(|n| -n);
    Failure {
        message: if errno.is_some() {
            format!("{op} '{}'", path.display())
        } else {
            format!("{op} '{}': {error}", path.display())
        },
        errno,
        reason: None,
        errors: Vec::new(),
    }
}

/// Runs a system tool: its trimmed stdout on success, otherwise why it failed (the start of its stderr, its exit).
type Run<'a> = dyn Fn(&str, &[&OsStr]) -> Result<String, String> + 'a;
/// Waits before the next try of a failed attach (`thread::sleep`; the tests record it instead).
type Pause<'a> = dyn Fn(Duration) + 'a;
const HDIUTIL: &str = "/usr/bin/hdiutil";
/// The waits before each new `hdiutil attach` after a failed one: hdiutil now and then refuses an attach for a moment
/// (a hosted macOS runner attaching an image it had just written, run 49679378404).
const ATTACH_RETRY_PAUSES: [Duration; 3] = [
    Duration::from_secs(1),
    Duration::from_secs(2),
    Duration::from_secs(4),
];
const COMPATIBILITY: &str = include_str!("../../../../../../src/shared/app-compatibility.json");

#[derive(serde::Deserialize)]
struct Compatibility<'a> {
    #[serde(rename = "minimumMacOS")]
    minimum_macos: &'a str,
}

fn os_version(s: &str) -> Option<[u64; 3]> {
    let mut parts = [0; 3];
    for (i, part) in s.split('.').enumerate() {
        if part.is_empty()
            || (part.len() > 1 && part.starts_with('0'))
            || !part.bytes().all(|b| b.is_ascii_digit())
        {
            return None;
        }
        let n = part.parse().ok()?;
        if n > 9_007_199_254_740_991 {
            return None;
        }
        *parts.get_mut(i)? = n;
    }
    Some(parts)
}

fn plist(run: &Run<'_>, app: &Path, key: &str) -> Option<String> {
    run(
        "/usr/bin/plutil",
        &[
            "-extract".as_ref(),
            key.as_ref(),
            "raw".as_ref(),
            "-o".as_ref(),
            "-".as_ref(),
            app.join("Contents/Info.plist").as_os_str(),
        ],
    )
    .ok()
}

/// The first `.app` folder (never a link) at the image's root, as Node's sorted readdir found it.
fn find_bundle(mount: &Path, dmg: &Path) -> Result<OsString, Failure> {
    let mut bundle: Option<OsString> = None;
    let scan_error = |e| io_error("scandir", mount, e);
    for entry in fs::read_dir(mount).map_err(scan_error)? {
        let entry = entry.map_err(scan_error)?;
        let name = entry.file_name();
        // The Applications alias on a DMG is not a bundle. Match Node's sorted readdir.
        if name.as_encoded_bytes().ends_with(b".app")
            && entry.file_type().map_err(scan_error)?.is_dir()
            && bundle.as_ref().is_none_or(|old| name < *old)
        {
            bundle = Some(name);
        }
    }
    bundle.ok_or_else(|| {
        Failure::new(
            "missing",
            format!("{} contains no .app bundle", dmg.display()),
        )
    })
}

fn same_entry(path: &Path, original: &fs::Metadata) -> bool {
    fs::symlink_metadata(path).is_ok_and(|now| {
        now.dev() == original.dev()
            && now.ino() == original.ino()
            && (original.is_dir() && now.is_dir()
                || original.is_file()
                    && now.is_file()
                    && now.len() == original.len()
                    && now.mtime() == original.mtime()
                    && now.mtime_nsec() == original.mtime_nsec())
    })
}

/// Run 52408962346 exhausted the normal pauses with this error. An exclusive lock on the
/// image reproduces it, including on Macs where hdiutil prints a translated message.
fn temporarily_unavailable(dmg: &Path, why: &str) -> bool {
    use rustix::fs::{Mode, OFlags, open};
    why.ends_with("hdiutil: attach failed - Resource temporarily unavailable (exit status: 1)")
        || open(
            dmg,
            OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC,
            Mode::empty(),
        )
        .is_ok_and(|fd| {
            matches!(
                fs::File::from(fd).try_lock_shared(),
                Err(fs::TryLockError::WouldBlock)
            )
        })
}

/// Attaches `dmg` read-only on `mount`. After `ATTACH_RETRY_PAUSES`, allow one last pause for a
/// temporary refusal. Never retry on a changed image or over what a failed try left on the mount.
/// The failure names hdiutil's reason for every try.
fn attach(dmg: &Path, mount: &Path, run: &Run<'_>, pause: &Pause<'_>) -> Result<(), Failure> {
    let image = fs::symlink_metadata(dmg).map_err(|e| io_error("lstat", dmg, e))?;
    let folder = fs::symlink_metadata(mount).map_err(|e| io_error("lstat", mount, e))?;
    let untouched = || {
        image.is_file()
            && folder.is_dir()
            && dmg
                .parent()
                .is_some_and(|p| fs::symlink_metadata(p).is_ok_and(|m| m.is_dir()))
            && same_entry(dmg, &image)
            && mount
                .parent()
                .is_some_and(|p| fs::symlink_metadata(p).is_ok_and(|m| m.dev() == folder.dev()))
            && same_entry(mount, &folder)
            && fs::read_dir(mount).is_ok_and(|mut entries| entries.next().is_none())
    };
    let mut reasons = Vec::new();
    let mut pauses = ATTACH_RETRY_PAUSES.into_iter();
    let mut last_pause = Some(Duration::from_secs(8));
    if !untouched() {
        return Err(Failure::new("mount", "Invalid disk image or mount point"));
    }
    loop {
        match run(
            HDIUTIL,
            &[
                "attach".as_ref(),
                "-nobrowse".as_ref(),
                "-readonly".as_ref(),
                "-noautoopen".as_ref(),
                "-mountpoint".as_ref(),
                mount.as_os_str(),
                dmg.as_os_str(),
            ],
        ) {
            Ok(_) => return Ok(()),
            Err(why) => reasons.push(why),
        }
        if !untouched() {
            break;
        }
        let Some(wait) = pauses.next().or_else(|| {
            last_pause
                .take()
                .filter(|_| temporarily_unavailable(dmg, reasons.last().expect("failed attach")))
        }) else {
            break;
        };
        pause(wait);
        if !untouched() {
            break;
        }
    }
    let why = match reasons.as_slice() {
        [why] => why.clone(),
        _ => reasons
            .iter()
            .enumerate()
            .map(|(i, why)| format!("try {}: {why}", i + 1))
            .collect::<Vec<_>>()
            .join("; "),
    };
    Err(Failure::new(
        "mount",
        format!("hdiutil could not attach {}: {why}", dmg.display()),
    ))
}

/// Attaches `dmg` read-only on a fresh folder under `temp_root`, runs `body` on the mount, then detaches (forced if
/// it must) and removes the folder. A failed detach or removal is reported with `body`'s own failure.
fn with_mount<T>(
    dmg: &Path,
    temp_root: &Path,
    run: &Run<'_>,
    pause: &Pause<'_>,
    body: impl FnOnce(&Path) -> Result<T, Failure>,
) -> Result<T, Failure> {
    // TempDir's destructor recursively removes its contents. Never give it an attached volume.
    let mount = tempfile::Builder::new()
        .prefix("momo-update-")
        .tempdir_in(temp_root)
        .map_err(|e| io_error("mkdtemp", temp_root, e))?
        .keep();
    let result = match attach(dmg, &mount, run, pause) {
        Ok(()) => {
            let result = body(&mount);
            if let Err(plain) = run(HDIUTIL, &["detach".as_ref(), mount.as_os_str()])
                && let Err(forced) = run(
                    HDIUTIL,
                    &["detach".as_ref(), "-force".as_ref(), mount.as_os_str()],
                )
            {
                let errors = result
                    .err()
                    .into_iter()
                    .chain(
                        [("detach", plain), ("detach -force", forced)].map(|(verb, why)| {
                            Failure::new(
                                "mount",
                                format!("hdiutil {verb} {} failed: {why}", mount.display()),
                            )
                        }),
                    )
                    .collect();
                return Err(Failure::aggregate(
                    "Could not detach the update disk image",
                    errors,
                ));
            }
            result
        }
        Err(error) => Err(error),
    };
    if let Err(e) = fs::remove_dir(&mount) {
        let cleanup = io_error("rmdir", &mount, e);
        return Err(match result {
            Err(error) => Failure::aggregate(
                "Update staging and mount cleanup failed",
                vec![error, cleanup],
            ),
            Ok(_) => cleanup,
        });
    }
    result
}

struct Image<'a> {
    dmg: &'a Path,
    stage: PathBuf,
    version: &'a str,
    own: &'a Path,
}

impl Image<'_> {
    fn remove_stage(&self) -> Result<(), Failure> {
        crate::update_files::remove_staging_directory(
            self.stage.parent().expect("version under updates"),
            self.version,
        )
        .map_err(|e| io_error("rm", &self.stage, e))
    }

    fn copy(&self, mount: &Path, macos: [u64; 3], run: &Run<'_>) -> Result<PathBuf, Failure> {
        let name = find_bundle(mount, self.dmg)?;
        let mounted = mount.join(&name);
        let minimum = plist(run, &mounted, "LSMinimumSystemVersion");
        if minimum
            .as_deref()
            .and_then(os_version)
            .is_none_or(|v| v > macos)
        {
            return Err(Failure::new(
                "compatibility",
                "The mounted bundle requires an unsupported macOS version",
            ));
        }
        self.remove_stage()?;
        fs::create_dir(&self.stage).map_err(|e| io_error("mkdir", &self.stage, e))?;
        let staged = self.stage.join(&name);
        run("/usr/bin/ditto", &[mounted.as_os_str(), staged.as_os_str()]).map_err(|why| {
            Failure::new(
                "copy",
                format!(
                    "ditto could not copy {} out of the DMG: {why}",
                    name.to_string_lossy()
                ),
            )
        })?;
        Ok(staged)
    }

    fn verify(&self, staged: &Path, run: &Run<'_>) -> Result<(), Failure> {
        let signed = run(
            "/usr/bin/codesign",
            &[
                "--verify".as_ref(),
                "--deep".as_ref(),
                "--strict".as_ref(),
                staged.as_os_str(),
            ],
        );
        let id = plist(run, staged, "CFBundleIdentifier");
        if signed.is_ok()
            && id.as_deref().is_some_and(|s| !s.is_empty())
            && id == plist(run, self.own, "CFBundleIdentifier")
            && plist(run, staged, "CFBundleShortVersionString").as_deref() == Some(self.version)
        {
            return Ok(());
        }
        self.remove_stage()?;
        let signature = signed
            .err()
            .map(|why| format!(": codesign refused it: {why}"))
            .unwrap_or_default();
        Err(Failure::new(
            "verify",
            format!(
                "The bundle in {} is not an intact Momo {}{signature}",
                self.dmg.display(),
                self.version
            ),
        ))
    }
}

fn stage_with(
    user_data: &Path,
    temp_root: &Path,
    dmg: &Path,
    version: &str,
    own: &Path,
    run: &Run<'_>,
    pause: &Pause<'_>,
) -> Result<PathBuf, Failure> {
    let system = run("/usr/bin/sw_vers", &["-productVersion".as_ref()])
        .ok()
        .as_deref()
        .and_then(os_version);
    let floor = serde_json::from_str::<Compatibility<'_>>(COMPATIBILITY)
        .ok()
        .and_then(|c| os_version(c.minimum_macos));
    let macos = system
        .filter(|s| floor.is_some_and(|v| *s >= v))
        .ok_or_else(|| {
            Failure::new(
                "compatibility",
                "The running macOS version is unsupported or unavailable",
            )
        })?;

    let updates = user_data.join("updates");
    let stage = updates.join(version);
    // Feed versions start with a digit. Do not let a request name swap.log, the image, or any ancestor.
    if !version.as_bytes().first().is_some_and(u8::is_ascii_digit)
        || !version
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'+' | b'-'))
        || !user_data.is_absolute()
        || !temp_root.is_absolute()
        || !own.is_absolute()
        || dmg.parent() != Some(updates.as_path())
        || dmg.extension() != Some("dmg".as_ref())
        || dmg.file_name().is_some_and(|name| {
            name.as_encoded_bytes()
                .eq_ignore_ascii_case(version.as_bytes())
        })
        || temp_root.starts_with(&updates)
        || own.starts_with(&stage)
        || !fs::symlink_metadata(&updates).is_ok_and(|m| m.is_dir())
        || !fs::symlink_metadata(dmg).is_ok_and(|m| m.is_file())
    {
        return Err(Failure::new("mount", "Invalid update staging path"));
    }
    let image = Image {
        dmg,
        stage,
        version,
        own,
    };
    fs::create_dir_all(temp_root).map_err(|e| io_error("mkdir", temp_root, e))?;
    let updates = fs::canonicalize(&updates).map_err(|e| io_error("realpath", &updates, e))?;
    let temp = fs::canonicalize(temp_root).map_err(|e| io_error("realpath", temp_root, e))?;
    if temp.starts_with(&updates)
        || fs::canonicalize(own).is_ok_and(|p| p.starts_with(updates.join(version)))
    {
        return Err(Failure::new("mount", "Invalid update staging path"));
    }
    let staged = with_mount(dmg, temp_root, run, pause, |mount| {
        image.copy(mount, macos, run)
    })?;
    image.verify(&staged, run)?;
    Ok(staged)
}

/// Mach-O CPU types (`<mach/machine.h>`) by the names main compares with `process.arch`.
fn cpu_name(cpu: u32) -> Option<&'static str> {
    match cpu {
        0x0100_000c => Some("arm64"),
        0x0100_0007 => Some("x64"),
        7 => Some("ia32"),
        12 => Some("arm"),
        _ => None,
    }
}

/// The CPU types of a Mach-O executable from its first bytes: a thin 32/64-bit image (little-endian on every Apple
/// CPU) or a universal one (`FAT_MAGIC`/`FAT_MAGIC_64`, big-endian). Anything else, or a header cut short, holds none.
pub(crate) fn macho_archs(head: &[u8]) -> Vec<&'static str> {
    let word = |at: usize, big: bool| -> Option<u32> {
        let bytes: [u8; 4] = head.get(at..at + 4)?.try_into().ok()?;
        Some(if big {
            u32::from_be_bytes(bytes)
        } else {
            u32::from_le_bytes(bytes)
        })
    };
    let mut archs = Vec::new();
    match word(0, true) {
        Some(0xcafe_babe | 0xcafe_babf) => {
            let entry = if word(0, true) == Some(0xcafe_babf) {
                32
            } else {
                20
            };
            let count = word(4, true).unwrap_or(0) as usize;
            // A universal header names a handful of slices; more is a Java class file or damage.
            if count == 0 || count > 16 {
                return archs;
            }
            for index in 0..count {
                let Some(cpu) = word(8 + index * entry, true) else {
                    return Vec::new();
                };
                if let Some(name) = cpu_name(cpu).filter(|name| !archs.contains(name)) {
                    archs.push(name);
                }
            }
        }
        _ => {
            if matches!(word(0, false), Some(0xfeed_facf | 0xfeed_face))
                && let Some(name) = word(4, false).and_then(cpu_name)
            {
                archs.push(name);
            }
        }
    }
    archs
}

/// A path inside the mounted bundle that must be what it says, never a link out of the image.
fn real(path: &Path, dir: bool) -> Result<(), Failure> {
    match fs::symlink_metadata(path) {
        Ok(meta) if (dir && meta.is_dir()) || (!dir && meta.is_file()) => Ok(()),
        _ => Err(Failure::new(
            "malformed",
            format!(
                "{} is missing or not a plain {}",
                path.display(),
                if dir { "folder" } else { "file" }
            ),
        )),
    }
}

fn read_bundle(mount: &Path, dmg: &Path, run: &Run<'_>) -> Result<Inspected, Failure> {
    use std::io::Read;
    let bundle = mount.join(find_bundle(mount, dmg)?);
    let contents = bundle.join("Contents");
    real(&contents, true)?;
    real(&contents.join("MacOS"), true)?;
    real(&contents.join("Info.plist"), false)?;
    let executable = plist(run, &bundle, "CFBundleExecutable")
        .filter(|name| !name.is_empty() && name != "." && name != ".." && !name.contains('/'))
        .ok_or_else(|| Failure::new("malformed", "The bundle names no executable"))?;
    let binary = contents.join("MacOS").join(&executable);
    real(&binary, false)?;
    let mut head = Vec::with_capacity(4096);
    fs::File::open(&binary)
        .and_then(|file| file.take(4096).read_to_end(&mut head))
        .map_err(|e| io_error("read", &binary, e))?;
    Ok(Inspected {
        bundle_id: plist(run, &bundle, "CFBundleIdentifier"),
        version: plist(run, &bundle, "CFBundleShortVersionString"),
        minimum_system_version: plist(run, &bundle, "LSMinimumSystemVersion"),
        archs: macho_archs(&head),
    })
}

/// Reads a picked local build's identity, version, macOS minimum and CPU types from its image, which main first
/// copied into `<userData>/updates` (so the bytes cannot change between this look and the staging). Nothing is staged.
fn inspect_with(
    user_data: &Path,
    temp_root: &Path,
    dmg: &Path,
    run: &Run<'_>,
    pause: &Pause<'_>,
) -> Result<Inspected, Failure> {
    let updates = user_data.join("updates");
    if !user_data.is_absolute()
        || !temp_root.is_absolute()
        || dmg.parent() != Some(updates.as_path())
        || dmg.extension() != Some("dmg".as_ref())
        || temp_root.starts_with(&updates)
        || !fs::symlink_metadata(&updates).is_ok_and(|m| m.is_dir())
        || !fs::symlink_metadata(dmg).is_ok_and(|m| m.is_file())
    {
        return Err(Failure::new("mount", "Invalid local build image path"));
    }
    fs::create_dir_all(temp_root).map_err(|e| io_error("mkdir", temp_root, e))?;
    let updates = fs::canonicalize(&updates).map_err(|e| io_error("realpath", &updates, e))?;
    let temp = fs::canonicalize(temp_root).map_err(|e| io_error("realpath", temp_root, e))?;
    if temp.starts_with(&updates) {
        return Err(Failure::new("mount", "Invalid local build image path"));
    }
    with_mount(dmg, temp_root, run, pause, |mount| {
        read_bundle(mount, dmg, run)
    })
}

pub(crate) fn inspect(user_data: &Path, temp_root: &Path, dmg: &Path) -> InspectReply {
    match inspect_with(user_data, temp_root, dmg, &system::run, &std::thread::sleep) {
        Ok(inspected) => InspectReply::Inspected { inspected },
        Err(error) => InspectReply::Failed { error },
    }
}

pub(crate) fn stage(
    user_data: &Path,
    temp_root: &Path,
    dmg: &Path,
    version: &str,
    own_bundle: &Path,
) -> StageReply {
    match stage_with(
        user_data,
        temp_root,
        dmg,
        version,
        own_bundle,
        &system::run,
        &std::thread::sleep,
    ) {
        Ok(staged) => StageReply::Staged { staged },
        Err(error) => StageReply::Failed { error },
    }
}
