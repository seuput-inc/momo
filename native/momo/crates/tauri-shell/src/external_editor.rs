//! `editor:open-external` (the composer's "Edit on computer"; was main's `procs.systemIpcPort.openExternalEditor` and
//! `src/main/editor.ts`): the person's `$VISUAL`/`$EDITOR` on a private draft file, its text read back when the editor
//! exits 0. The editor runs here, outside `momo-core`'s process group, so a core restart while the person edits never
//! takes the editor (or the draft) with it.
//!
//! The answer never throws: `{ok, unavailable, text, error?, code?}` as main's handler returned it. No editor anywhere
//! (`shell_core::shell_env::editor_command`: the process's variables, `notepad` on Windows, the login shell's) is
//! `unavailable` with `editor_unset`; a non-zero exit keeps the draft (`text: null`); a spawn or read failure is `ok:
//! false` with its message.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus, Stdio};

use serde_json::{Value, json};
use shell_core::shell_env;

const PREFIX: &str = "omp-editor-";
const DRAFT: &str = "draft.md";
const UNSET: &str = "Set $VISUAL or $EDITOR to use an external editor";

/// The channel's handler: `args[0].content` (empty when absent) through the person's editor.
pub(crate) fn open(args: &Value) -> Value {
    let content = args[0]["content"].as_str().unwrap_or_default();
    let Some(editor) = shell_env::editor_command() else {
        return unset();
    };
    let path = shell_env::spawn_path(&inherited_path());
    answer(round_trip(content, &std::env::temp_dir(), |file| {
        editor_command(&editor, file, &path)?.status()
    }))
}

fn unset() -> Value {
    json!({"ok": false, "unavailable": true, "text": null, "error": UNSET, "code": "editor_unset"})
}

fn answer(outcome: io::Result<Option<String>>) -> Value {
    match outcome {
        Ok(text) => json!({"ok": true, "unavailable": false, "text": text}),
        Err(error) => {
            json!({"ok": false, "unavailable": false, "text": null, "error": error.to_string()})
        }
    }
}

/// The shell's PATH with the managed tools' bin folders main appended to its own (`managedToolEnv`, setup/paths.ts):
/// what main's spawns started from before the login shell's entries were merged in.
fn inherited_path() -> String {
    let windows = cfg!(windows);
    let own = std::env::var("PATH").unwrap_or_default();
    let tools = if windows {
        std::env::var_os("LOCALAPPDATA")
            .filter(|dir| !dir.is_empty())
            .map(PathBuf::from)
            .or_else(|| std::env::home_dir().map(|home| home.join("AppData").join("Local")))
            .map(|local| local.join("momo").join("tools"))
    } else {
        crate::core_ipc::user_data().map(|dir| dir.join("tools"))
    };
    let managed = tools.map_or_else(Vec::new, |tools| managed_bin_dirs(&tools, windows));
    append_missing(&own, &managed, windows)
}

/// `setup/paths.ts` `managedBinDirs`.
fn managed_bin_dirs(tools: &Path, windows: bool) -> Vec<PathBuf> {
    if windows {
        vec![tools.join("git").join("cmd"), tools.join("agent-desktop")]
    } else {
        vec![
            tools.join("node").join("bin"),
            tools.join("gh").join("bin"),
            tools.join("agent-desktop"),
        ]
    }
}

/// `base` plus every existing folder of `dirs` it lacks (case- and trailing-separator-insensitive on Windows), as
/// `mergePathLists` adds them.
fn append_missing(base: &str, dirs: &[PathBuf], windows: bool) -> String {
    let separator = if windows { ';' } else { ':' };
    let key = |entry: &str| {
        if windows {
            entry.trim_end_matches(['\\', '/']).to_lowercase()
        } else {
            entry.to_owned()
        }
    };
    let mut entries: Vec<String> = base
        .split(separator)
        .filter(|entry| !entry.is_empty())
        .map(str::to_owned)
        .collect();
    for dir in dirs.iter().filter(|dir| dir.exists()) {
        let Some(dir) = dir.to_str() else { continue };
        if !entries.iter().any(|entry| key(entry) == key(dir)) {
            entries.push(dir.to_owned());
        }
    }
    entries.join(&separator.to_string())
}

/// The editor on `file`. POSIX: the command split on spaces (as main split it), the draft its last argument. Windows:
/// `cmd /c` expands the quoted `MOMO_EDITOR_DRAFT` once, so the generated filename is never part of the configured
/// command.
fn editor_command(editor: &str, file: &Path, path: &str) -> io::Result<Command> {
    #[cfg(windows)]
    let mut command = {
        use std::os::windows::process::CommandExt;
        let file = file.to_string_lossy();
        if file.contains(['"', '\r', '\n']) {
            return Err(io::Error::other("Invalid Windows editor draft path"));
        }
        let shell = std::env::var_os("ComSpec")
            .filter(|shell| !shell.is_empty())
            .unwrap_or_else(|| "cmd.exe".into());
        let mut command = Command::new(shell);
        command
            .raw_arg(format!(
                "/d /v:off /s /c \"{editor} \"%MOMO_EDITOR_DRAFT%\"\""
            ))
            .env("MOMO_EDITOR_DRAFT", &*file)
            // CREATE_NO_WINDOW: no console flashes up behind a GUI editor.
            .creation_flags(0x0800_0000);
        command
    };
    #[cfg(not(windows))]
    let mut command = {
        let mut words = editor.split(' ');
        let mut command = Command::new(words.next().unwrap_or_default());
        command.args(words).arg(file);
        command
    };
    command
        .env("PATH", path)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    Ok(command)
}

/// `content` in a fresh private draft under `temp`, `edit` run on it, and the text read back when it exits 0 (one
/// trailing newline dropped, as the editors add it). The draft and its folder are removed whatever happens; anything
/// else the editor left there (a backup) stays.
fn round_trip(
    content: &str,
    temp: &Path,
    edit: impl FnOnce(&Path) -> io::Result<ExitStatus>,
) -> io::Result<Option<String>> {
    let draft = Draft::create(temp, content.as_bytes())?;
    if !edit(&draft.file)?.success() {
        return Ok(None);
    }
    let mut bytes = Vec::new();
    regular_file(&draft.file)?.read_to_end(&mut bytes)?;
    if bytes.last() == Some(&b'\n') {
        bytes.pop();
    }
    Ok(Some(String::from_utf8_lossy(&bytes).into_owned()))
}

/// `<temp>/omp-editor-XXXXXX/draft.md`: the folder only the person can enter (0700), the file only they can read (0600).
struct Draft {
    dir: PathBuf,
    file: PathBuf,
}

impl Draft {
    fn create(temp: &Path, bytes: &[u8]) -> io::Result<Self> {
        let dir = private_dir(temp)?;
        let draft = Self {
            file: dir.join(DRAFT),
            dir,
        };
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        options.open(&draft.file)?.write_all(bytes)?;
        Ok(draft)
    }
}

impl Drop for Draft {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.file);
        let _ = fs::remove_dir(&self.dir);
    }
}

fn private_dir(temp: &Path) -> io::Result<PathBuf> {
    const ALPHABET: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789";
    for _ in 0..16 {
        let mut random = [0u8; 6];
        getrandom::fill(&mut random).map_err(io::Error::other)?;
        let suffix: String = random
            .iter()
            .map(|byte| char::from(ALPHABET[usize::from(*byte) % ALPHABET.len()]))
            .collect();
        let dir = temp.join(format!("{PREFIX}{suffix}"));
        let mut builder = fs::DirBuilder::new();
        #[cfg(unix)]
        std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
        match builder.create(&dir) {
            Ok(()) => return Ok(dir),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error),
        }
    }
    Err(io::Error::other("No free external-editor draft folder"))
}

/// The draft as a regular file, never through a link the editor (or anyone) put in its place.
fn regular_file(path: &Path) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::custom_flags(
        &mut options,
        libc::O_NOFOLLOW | libc::O_NONBLOCK,
    );
    #[cfg(windows)]
    std::os::windows::fs::OpenOptionsExt::custom_flags(&mut options, 0x0020_0000); // FILE_FLAG_OPEN_REPARSE_POINT
    let file = options.open(path)?;
    let meta = file.metadata()?;
    #[cfg(windows)]
    let reparse = std::os::windows::fs::MetadataExt::file_attributes(&meta) & 0x400 != 0;
    #[cfg(not(windows))]
    let reparse = meta.is_symlink();
    if !meta.is_file() || reparse {
        return Err(io::Error::other("Unknown external-editor draft"));
    }
    Ok(file)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("momo-editor-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[cfg(unix)]
    fn exit(code: i32) -> ExitStatus {
        std::os::unix::process::ExitStatusExt::from_raw(code << 8)
    }
    #[cfg(windows)]
    fn exit(code: u32) -> ExitStatus {
        std::os::windows::process::ExitStatusExt::from_raw(code)
    }

    fn leftovers(dir: &Path) -> usize {
        fs::read_dir(dir).unwrap().count()
    }

    #[test]
    fn exit_zero_reads_the_edit_back_and_removes_the_draft() {
        let dir = temp("edit");
        let edited = round_trip("before\n", &dir, |file| {
            assert_eq!(fs::read_to_string(file).unwrap(), "before\n");
            assert!(file.ends_with(DRAFT));
            let folder = file.parent().unwrap();
            assert!(
                folder
                    .file_name()
                    .unwrap()
                    .to_str()
                    .unwrap()
                    .starts_with(PREFIX)
            );
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                assert_eq!(
                    fs::metadata(folder).unwrap().permissions().mode() & 0o777,
                    0o700
                );
                assert_eq!(
                    fs::metadata(file).unwrap().permissions().mode() & 0o777,
                    0o600
                );
            }
            fs::write(file, "\u{feff}after\n\n").unwrap();
            Ok(exit(0))
        });
        // One trailing newline goes; a BOM stays as main's `ignoreBOM` decoder kept it.
        assert_eq!(edited.unwrap().as_deref(), Some("\u{feff}after\n"));
        assert_eq!(leftovers(&dir), 0);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn non_zero_exit_keeps_the_draft_and_failures_answer_without_throwing() {
        let dir = temp("cancel");
        assert_eq!(round_trip("x", &dir, |_| Ok(exit(1))).unwrap(), None);
        let failed = round_trip("x", &dir, |_| Err(io::Error::other("spawn nope ENOENT")));
        assert_eq!(
            answer(failed),
            json!({"ok": false, "unavailable": false, "text": null, "error": "spawn nope ENOENT"})
        );
        assert_eq!(
            answer(Ok(None)),
            json!({"ok": true, "unavailable": false, "text": null})
        );
        assert_eq!(
            unset(),
            json!({"ok": false, "unavailable": true, "text": null, "error": UNSET, "code": "editor_unset"})
        );
        // Invalid UTF-8 decodes with replacement characters, as main's TextDecoder did.
        let lossy = round_trip("", &dir, |file| {
            fs::write(file, b"a\xffb").unwrap();
            Ok(exit(0))
        });
        assert_eq!(lossy.unwrap().as_deref(), Some("a\u{fffd}b"));
        assert_eq!(leftovers(&dir), 0);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn a_link_in_the_drafts_place_is_refused() {
        let dir = temp("link");
        let outside = dir.join("secret");
        fs::write(&outside, "secret").unwrap();
        let read = round_trip("x", &dir, |file| {
            fs::remove_file(file).unwrap();
            std::os::unix::fs::symlink(&outside, file).unwrap();
            Ok(exit(0))
        });
        assert!(read.is_err());
        // The link went with the draft; the file it pointed at stays.
        assert_eq!(leftovers(&dir), 1);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn the_editor_runs_with_its_words_and_the_merged_path() {
        use std::os::unix::fs::PermissionsExt;
        let dir = temp("spawn");
        let editor = dir.join("editor");
        // Appends its first word and PATH to the draft: the configured words come before the draft.
        fs::write(
            &editor,
            "#!/bin/sh\nprintf '%s|%s' \"$1\" \"$PATH\" >> \"$2\"\n",
        )
        .unwrap();
        fs::set_permissions(&editor, fs::Permissions::from_mode(0o755)).unwrap();
        let drafts = dir.join("drafts");
        fs::create_dir(&drafts).unwrap();
        let command = format!("{} -w", editor.display());
        let edited = round_trip("hi:", &drafts, |file| {
            editor_command(&command, file, "/x:/usr/bin:/bin")?.status()
        });
        assert_eq!(edited.unwrap().as_deref(), Some("hi:-w|/x:/usr/bin:/bin"));
        let missing = round_trip("", &drafts, |file| {
            editor_command("/nonexistent/editor", file, "")?.status()
        });
        assert_eq!(missing.unwrap_err().kind(), io::ErrorKind::NotFound);
        assert_eq!(leftovers(&drafts), 0);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn managed_tools_follow_the_inherited_path_once() {
        let tools = temp("tools");
        let windows = cfg!(windows);
        let dirs = managed_bin_dirs(&tools, windows);
        fs::create_dir_all(&dirs[0]).unwrap();
        let separator = if windows { ";" } else { ":" };
        let first = dirs[0].to_str().unwrap();
        // Only existing folders, appended after the inherited entries, never twice.
        assert_eq!(
            append_missing(&format!("/a{separator}{separator}/b"), &dirs, windows),
            format!("/a{separator}/b{separator}{first}")
        );
        assert_eq!(append_missing(first, &dirs, windows), first);
        fs::remove_dir_all(&tools).unwrap();
    }
}
