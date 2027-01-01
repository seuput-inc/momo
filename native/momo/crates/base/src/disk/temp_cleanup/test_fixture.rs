//! Interrupted native tests. A fixture's name only selects the producer
//! whose complete output must be proved before any file can be retired.

use super::{Candidate, Origin, Scan, attach, entry, plan, skipped, worker};
use std::{
    fs::{self, File, Metadata},
    io::Read,
    os::{
        fd::{AsRawFd, RawFd},
        unix::fs::MetadataExt,
    },
    path::{Path, PathBuf},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

pub(super) const INVALID: &str = "unproven_fixture";

pub(super) struct Fixture {
    pub(super) root: Part,
    pid: u32,
    profile: PathBuf,
}

#[derive(Clone, Copy)]
pub(super) enum Part {
    Device(attach::Part),
    Tools,
    Prefs,
    Backup,
    Kinds(&'static [u8]),
    Record(&'static [u8]),
}

// The former tools harness issued an AtomicU32 suffix starting at zero.
// The other two used the PID alone. All three now use worker's TempDir suffix.
fn parse(name: &str) -> Result<Option<(Part, u32)>, &'static str> {
    let (part, owner) = if let Some(owner) = name.strip_prefix("momo-tools-ext-") {
        (Part::Tools, owner)
    } else if let Some(tail) = name.strip_prefix("momo-kinds-") {
        let (kind, owner) = tail.split_once('-').ok_or(INVALID)?;
        let expected: &[u8] = match kind {
            "kept" => br#"{"chat":["old","new"]}"#,
            "slow" => br#"{"chat":["first","second"]}"#,
            "damaged" => br#"{"chat":"a"}"#,
            _ => return Err(INVALID),
        };
        (Part::Kinds(expected), owner)
    } else if let Some(tail) = name.strip_prefix("attach-device-") {
        let (mode, owner) = tail.split_once('-').ok_or(INVALID)?;
        (
            Part::Device(attach::Part::root(mode).ok_or(INVALID)?),
            owner,
        )
    } else {
        return Ok(None);
    };
    let pid = worker::owner(Path::new(owner)).or_else(|| {
        if matches!(part, Part::Tools) {
            let (id, counter) = owner.split_once('-')?;
            if counter.parse::<u32>().ok()?.to_string() != counter {
                return None;
            }
            worker::pid(id)
        } else {
            worker::pid(owner)
        }
    });
    Ok(Some((part, pid.ok_or(INVALID)?)))
}

pub(super) fn private(parent: &File) -> Result<(), &'static str> {
    let meta = parent.metadata().map_err(|_| "unreadable")?;
    if meta.uid() != crate::sys::own_uid() || meta.mode() & 0o022 != 0 {
        return Err("untrusted_temp_root");
    }
    Ok(())
}

pub(super) fn discover(profile: &Path, temp: &Path, cutoff: SystemTime, scan: &mut Scan) {
    let Ok(parent) = entry::directory(temp) else {
        return skipped(&mut scan.summary, "test-fixture", temp, "unreadable");
    };
    if let Err(reason) = private(&parent) {
        return skipped(&mut scan.summary, "test-fixture", temp, reason);
    }
    let Some(names) = plan::children(&parent) else {
        return skipped(&mut scan.summary, "test-fixture", temp, "unreadable");
    };
    for name in names {
        let Some(text) = name.to_str() else { continue };
        let (root, pid) = match parse(text) {
            Ok(None) => continue,
            Err(reason) => {
                scan.summary.keep(reason);
                continue;
            }
            Ok(Some(candidate)) => candidate,
        };
        let fixture = Fixture {
            root,
            pid,
            profile: profile.to_owned(),
        };
        let path = temp.join(name);
        scan.add(
            "test-fixture",
            &path,
            fixture.abandoned(&path).and_then(|()| {
                Candidate::discover(&parent, &path, cutoff, Origin::Fixture(fixture))
            }),
        );
    }
}

impl Fixture {
    pub(super) fn abandoned(&self, path: &Path) -> Result<(), &'static str> {
        if fs::canonicalize(&self.profile).is_ok_and(|p| !crate::paths::holds(path, &p)) {
            if crate::sys::alive(self.pid) || !matches!(crate::sys::group_empty(self.pid), Ok(true))
            {
                return Err("fixture_active");
            }
            Ok(())
        } else {
            Err("profile")
        }
    }
}

impl Part {
    pub(super) fn children(self) -> usize {
        match self {
            Self::Kinds(_) => 1,
            _ => 2,
        }
    }

    pub(super) fn child(self, name: &str, directory: bool) -> Option<Self> {
        match (self, name, directory) {
            (Self::Device(part), _, _) => part.child(name, directory).map(Self::Device),
            (Self::Tools, "prefs.json", false) => Some(Self::Prefs),
            (Self::Tools, "prefs.json.bak", false) => Some(Self::Backup),
            (Self::Kinds(expected), "session-kinds.json", false) => Some(Self::Record(expected)),
            _ => None,
        }
    }

    fn check(
        self,
        mut file: &File,
        meta: &Metadata,
        cutoff: SystemTime,
    ) -> Result<(), &'static str> {
        match self {
            Self::Device(part) => return part.check(file, meta, cutoff),
            Self::Tools | Self::Kinds(_) => return Ok(()),
            _ => {}
        }
        let mut data = [0; 67];
        let bytes = data
            .get_mut(..usize::try_from(meta.len()).map_err(|_| INVALID)?)
            .ok_or(INVALID)?;
        file.read_exact(bytes).map_err(|_| "unreadable")?;
        let valid = match self {
            Self::Prefs => bytes == b"{\n\t\"proxyUrl\": \"http://127.0.0.1:9\"\n}",
            Self::Backup => synthetic_backup(bytes, cutoff).is_some(),
            Self::Record(expected) => bytes == expected,
            _ => unreachable!(),
        };
        valid.then_some(()).ok_or(INVALID)
    }
}

// agent/src/prefs/mod.rs writes a compact backup with one variable field.
// Keep any alternate serialization, extra field, or invalid/fresh timestamp.
fn synthetic_backup(bytes: &[u8], cutoff: SystemTime) -> Option<()> {
    let stamp = bytes
        .strip_prefix(br#"{"savedAt":"#)?
        .strip_suffix(br#","store":{"proxyUrl":"http://127.0.0.1:9"}}"#)?;
    if stamp.len() != 13 || stamp[0] == b'0' || !stamp.iter().all(u8::is_ascii_digit) {
        return None;
    }
    let at = std::str::from_utf8(stamp).ok()?.parse().ok()?;
    (UNIX_EPOCH.checked_add(Duration::from_millis(at))? <= cutoff).then_some(())
}

// Hold every descriptor and lock through unlink. Even if a late edit
// restores the original mtime, it still changes ctime.
#[derive(Default)]
pub(super) struct Evidence(Vec<(File, i64, i64)>);

impl Evidence {
    pub(super) fn check(
        &mut self,
        part: Part,
        file: &File,
        meta: &Metadata,
        cutoff: SystemTime,
        exempt: &mut Vec<RawFd>,
    ) -> Result<(), &'static str> {
        let mode = meta.mode() & 0o7777;
        let valid = match part {
            Part::Tools | Part::Kinds(_) | Part::Device(attach::Part::Root(_)) => {
                matches!(mode, 0o755 | 0o700)
            }
            Part::Device(attach::Part::Store(_)) => mode == 0o700,
            Part::Record(_) => matches!(mode, 0o644 | 0o600) && meta.nlink() == 1,
            _ => mode == 0o600 && meta.nlink() == 1,
        };
        if !valid || meta.uid() != crate::sys::own_uid() {
            return Err(INVALID);
        }
        let changed = Duration::new(
            meta.ctime().try_into().map_err(|_| INVALID)?,
            meta.ctime_nsec().try_into().map_err(|_| INVALID)?,
        );
        if UNIX_EPOCH
            .checked_add(changed)
            .is_none_or(|time| time > cutoff)
            || meta.created().map_err(|_| "unreadable")? > cutoff
            || meta.modified().map_err(|_| "unreadable")? > cutoff
        {
            return Err("recent");
        }
        let held = file.try_clone().map_err(|_| "unreadable")?;
        if meta.is_file() {
            held.try_lock().map_err(|_| "fixture_busy")?;
        }
        exempt.push(held.as_raw_fd());
        self.0.push((held, meta.ctime(), meta.ctime_nsec()));
        part.check(file, meta, cutoff)
    }

    pub(super) fn unchanged(&self) -> bool {
        self.0.iter().all(|(file, sec, nanos)| {
            file.metadata()
                .is_ok_and(|m| m.ctime() == *sec && m.ctime_nsec() == *nanos)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::super::{
        private_temp, scan, scan_in,
        tests::{exited_owner, hold_fixture_reader, isolated_fixture_test, test_digest},
    };
    use std::{
        fs::{self, File},
        os::unix::{
            fs::{PermissionsExt, symlink},
            process::CommandExt,
        },
        path::{Path, PathBuf},
        process::{Command, Stdio},
        time::{Duration, SystemTime},
    };

    // Literal final files from core/src/tools/ext/tests.rs and
    // agentctl/src/sessions/kinds.rs. Never open a real profile here.
    const KEPT: &str = r#"{"chat":["old","new"]}"#;
    const DAMAGED: &str = r#"{"chat":"a"}"#;
    const SLOW: &str = r#"{"chat":["first","second"]}"#;
    const NONCE: &str = "a9ZW5NPjv1LEP5mXf42Q";

    fn write(path: &Path, text: &str, mode: u32) {
        fs::write(path, text).unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
    }

    fn fixture(temp: &Path, name: &str, mode: u32) -> PathBuf {
        let path = temp.join(name);
        fs::create_dir(&path).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(mode)).unwrap();
        path
    }

    fn tools(root: &Path) {
        let prefs = "{\n\t\"proxyUrl\": \"http://127.0.0.1:9\"\n}";
        let backup = format!(
            r#"{{"savedAt":{},"store":{{"proxyUrl":"http://127.0.0.1:9"}}}}"#,
            crate::clock::wall_ms()
        );
        assert_eq!((prefs.len(), backup.len()), (37, 67));
        write(&root.join("prefs.json"), prefs, 0o600);
        write(&root.join("prefs.json.bak"), &backup, 0o600);
    }

    #[test]
    fn only_completed_old_test_records_expire_with_either_producer_name() {
        // A sibling's fork can inherit the inspection descriptors. Only our own
        // descriptors are exempt when checking for readers of each record.
        isolated_fixture_test(check_completed_records);
    }

    fn check_completed_records() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path();
        let pid = exited_owner();
        for (nonce, mode) in [("", 0o755), (NONCE, 0o700)] {
            let suffix = if nonce.is_empty() { "0" } else { nonce };
            tools(&fixture(
                path,
                &format!("momo-tools-ext-{pid}-{suffix}"),
                mode,
            ));
            let suffix = if nonce.is_empty() {
                String::new()
            } else {
                format!("-{nonce}")
            };
            for (kind, text) in [("kept", KEPT), ("damaged", DAMAGED), ("slow", SLOW)] {
                let folder = fixture(path, &format!("momo-kinds-{kind}-{pid}{suffix}"), mode);
                write(&folder.join("session-kinds.json"), text, 0o644);
            }
        }
        let now = SystemTime::now();
        let later = now + Duration::from_secs(7_210);
        assert!(scan(path, path, now + Duration::from_secs(7_190), true).is_empty());
        assert!(
            scan_in(path, path, later, true, |_| Ok(()), private_temp)
                .0
                .is_empty()
        );
        assert_eq!(scan(path, path, later, false).len(), 8);
        let candidates = scan(path, path, later, true);
        assert_eq!(candidates.len(), 8);
        for candidate in candidates {
            assert!(candidate.held_by(&[candidate.path().display().to_string()]));
            let report = candidate.retire_report(&|| true, test_digest);
            assert_eq!(report.count, 1, "{report:?}");
            assert_eq!(report.failed, 0, "{report:?}");
        }
        assert_eq!(fs::read_dir(path).unwrap().count(), 0);
    }

    fn keep_all(temp: &Path) {
        let later = SystemTime::now() + Duration::from_secs(7_210);
        for candidate in scan(temp, temp, later, false) {
            assert!(!candidate.retire());
        }
    }

    #[test]
    fn a_similar_setting_an_incomplete_backup_or_extra_content_keeps_both_files() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path();
        let root = fixture(
            path,
            &format!("momo-tools-ext-{}-17", exited_owner()),
            0o755,
        );
        tools(&root);
        let prefs = root.join("prefs.json");
        let backup = root.join("prefs.json.bak");
        for file in [&prefs, &backup] {
            let original = fs::read_to_string(file).unwrap();
            for changed in [
                original.replace(":9", ":8"),
                original.replace("proxyUrl", "settings"),
            ] {
                assert_ne!(changed, original);
                fs::write(file, changed).unwrap();
                keep_all(path);
                assert!(prefs.exists() && backup.exists());
            }
            fs::write(file, original).unwrap();
        }
        for saved_at in ["9999999999999", "0000000000000", "1234.56789012"] {
            let text =
                format!(r#"{{"savedAt":{saved_at},"store":{{"proxyUrl":"http://127.0.0.1:9"}}}}"#);
            fs::write(&backup, text).unwrap();
            keep_all(path);
        }
        fs::remove_file(&backup).unwrap();
        keep_all(path);
        assert!(prefs.exists());
        tools(&root);
        fs::set_permissions(&prefs, fs::Permissions::from_mode(0o644)).unwrap();
        keep_all(path);
        fs::set_permissions(&prefs, fs::Permissions::from_mode(0o600)).unwrap();
        fs::create_dir(root.join(".git")).unwrap();
        keep_all(path);
        assert!(prefs.exists() && backup.exists());
    }

    #[test]
    fn mismatched_chat_records_profiles_and_unissued_names_stay() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path();
        let pid = exited_owner();
        for (suffix, text) in [
            (format!("kept-{pid}"), SLOW),
            (format!("slow-{pid}"), KEPT),
            (format!("damaged-{pid}"), r#"{"chat":"b"}"#),
            (format!("kept-{pid}-{NONCE}"), r#"{"chat":["old"]}"#),
            (
                format!("slow-{pid}-{NONCE}"),
                r#"{"chat":["first","real"]}"#,
            ),
            (format!("damaged-{pid}-2"), DAMAGED),
            (format!("unknown-{pid}"), KEPT),
            (format!("kept-0{pid}"), KEPT),
            (format!("slow-{pid}-{NONCE}-more"), SLOW),
            (format!("kept-{}", std::process::id()), KEPT),
        ] {
            let dir = fixture(path, &format!("momo-kinds-{suffix}"), 0o700);
            write(&dir.join("session-kinds.json"), text, 0o600);
        }
        for suffix in [
            pid.to_string(),
            format!("{pid}-00"),
            format!("{pid}-4294967296"),
            format!("{pid}-{}", "_".repeat(20)),
            format!("{}-0", std::process::id()),
        ] {
            tools(&fixture(path, &format!("momo-tools-ext-{suffix}"), 0o755));
        }
        keep_all(path);
        assert_eq!(fs::read_dir(path).unwrap().count(), 15);
    }

    #[test]
    fn a_profile_open_file_lock_link_or_late_edit_keeps_the_fixture() {
        isolated_fixture_test(check_profile_fixture);
    }

    fn check_profile_fixture() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path();
        let name = format!("momo-kinds-kept-{}", exited_owner());
        let root = fixture(path, &name, 0o755);
        let file = root.join("session-kinds.json");
        write(&file, KEPT, 0o644);
        let now = SystemTime::now() + Duration::from_secs(7_210);
        assert!(scan(&root, path, now, true).is_empty());
        let outside = path.join("other");
        fs::hard_link(&file, &outside).unwrap();
        keep_all(path);
        fs::remove_file(&file).unwrap();
        symlink(&outside, &file).unwrap();
        keep_all(path);
        fs::remove_file(&file).unwrap();
        fs::rename(&outside, &file).unwrap();
        let busy = tempfile::tempdir().unwrap();
        let record = fixture(busy.path(), &name, 0o755).join("session-kinds.json");
        write(&record, KEPT, 0o644);
        let _reader = hold_fixture_reader(busy.path(), &record, now);

        let cutoff = file.metadata().unwrap().modified().unwrap();
        File::open(&file).unwrap().set_modified(now).unwrap();
        keep_all(path);
        File::open(&file).unwrap().set_modified(cutoff).unwrap();
        let candidate = || scan(path, path, now, true).pop().unwrap();
        assert_eq!(candidate().retire_report(&|| false, test_digest).count, 0);
        let report = candidate().retire_report(
            &|| {
                fs::write(&file, KEPT.replace("old", "now")).unwrap();
                File::open(&file).unwrap().set_modified(cutoff).unwrap();
                true
            },
            test_digest,
        );
        assert_eq!(report.kept.get("changed"), Some(&1), "{report:?}");
        assert_eq!(report.count, 0);
        assert_eq!(
            fs::read_to_string(&file).unwrap(),
            KEPT.replace("old", "now")
        );
    }

    #[test]
    fn a_child_left_in_the_producer_group_holds_its_test_directory() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path();
        let cat = |group| {
            Command::new("/bin/cat")
                .current_dir(path)
                .process_group(group)
                .stdin(Stdio::piped())
                .spawn()
                .unwrap()
        };
        let mut owner = cat(0);
        let pid = owner.id();
        let mut child = cat(pid.try_into().unwrap());
        assert!(owner.wait().unwrap().success());
        let root = fixture(path, &format!("momo-kinds-slow-{pid}"), 0o755);
        write(&root.join("session-kinds.json"), SLOW, 0o644);
        let later = SystemTime::now() + Duration::from_secs(7_210);
        let busy = scan(path, path, later, true);
        assert!(child.wait().unwrap().success());
        assert!(busy.is_empty());
        assert_eq!(scan(path, path, later, true).len(), 1);
    }
}
