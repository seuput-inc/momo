//! Project membership comes from the live sidebar and the same stock rows used by
//! session search. One pool read then checks the whole project, including pending turns.

use super::{Handled, IpcContext};
use crate::routines::sidebar_projects;
use crate::server::Fault;
use crate::sessions::ipc::{SessionFolder, session_folders};
use serde_json::Value;
use std::collections::BTreeMap;

pub(super) fn command(ctx: IpcContext, args: Vec<Value>) -> Handled {
    crate::profiles::ipc::ipc_profiles_command(ctx, args, guard, sidebar_projects::profiles_changed)
}

async fn guard(ctx: IpcContext, path: String) -> Result<Vec<String>, Fault> {
    let owners = sidebar_projects::worktrees().await?;
    let (sessions, worktrees) = membership(&path, owners, session_folders(ctx).await?);
    if crate::pool::project_sessions_busy(sessions).await? {
        return Err(Fault::new(
            "profile_project_busy",
            "A session in this project is working: wait for it or stop it first",
        )
        .marked());
    }
    Ok(worktrees)
}

fn membership(
    project: &str,
    owners: BTreeMap<String, String>,
    folders: Vec<SessionFolder>,
) -> (Vec<String>, Vec<String>) {
    let root = session_key(project, cfg!(windows));
    let separator = if root.contains('\\') { '\\' } else { '/' };
    let mut prefix = root.clone();
    if !prefix.ends_with(separator) {
        prefix.push(separator);
    }
    let mut matched = std::collections::HashMap::new();
    let mut sessions = vec![];
    for SessionFolder { cwd, session_path } in folders {
        if cwd.is_empty() {
            continue;
        }
        let belongs = *matched.entry(cwd).or_insert_with_key(|cwd| {
            if owners.get(cwd).is_some_and(|owner| owner == project) {
                return true;
            }
            let key = session_key(cwd, cfg!(windows));
            key == root || key.starts_with(&prefix)
        });
        if belongs {
            sessions.push(session_path);
        }
    }
    let worktrees = owners
        .into_iter()
        .filter_map(|(cwd, owner)| (owner == project).then_some(cwd))
        .collect();
    (sessions, worktrees)
}

/// The renderer uses normalizeSessionPathKey in shared/session-path-match.ts.
/// In particular, resolving `..` here could cross a symlink, and collapsing a
/// POSIX double slash would merge a different share into the project.
fn session_key(input: &str, windows: bool) -> String {
    let drive = |s: &str| matches!(s.as_bytes(), [letter, b':', b'\\' | b'/', ..] if letter.is_ascii_alphabetic());
    if let Some((scheme, _)) = input.split_once("://")
        && scheme.starts_with(|c: char| c.is_ascii_alphabetic())
        && scheme
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "+.-".contains(c))
    {
        return input.to_owned();
    }
    let converted;
    let path = if windows && input.starts_with("//") && !input.starts_with("///") {
        converted = input.replace('/', "\\");
        converted.as_str()
    } else {
        input
    };
    let unc;
    let path = if path
        .get(..8)
        .is_some_and(|s| s.eq_ignore_ascii_case("\\\\?\\unc\\"))
    {
        unc = format!("\\\\{}", &path[8..]);
        unc.as_str()
    } else {
        path.strip_prefix("\\\\?\\")
            .filter(|rest| drive(rest))
            .unwrap_or(path)
    };
    if path.starts_with("\\\\") || drive(path) {
        let raw = path.replace('/', "\\").to_lowercase();
        let (prefix, rest) = if raw.starts_with("\\\\") {
            let mut parts = raw.split('\\').filter(|p| !p.is_empty());
            let (Some(host), Some(share)) = (parts.next(), parts.next()) else {
                return raw;
            };
            (format!("\\\\{host}\\{share}"), parts.collect::<Vec<_>>())
        } else {
            (raw[..2].to_owned(), raw[2..].split('\\').collect())
        };
        let tail: Vec<_> = rest
            .into_iter()
            .filter(|p| !p.is_empty() && *p != ".")
            .collect();
        return format!("{prefix}\\{}", tail.join("\\"));
    }
    if !path.starts_with('/') {
        return path.to_owned();
    }
    let slash = if path.starts_with("//") && !path.starts_with("///") {
        "//"
    } else {
        "/"
    };
    let mut parts: Vec<_> = path
        .split('/')
        .filter(|p| !p.is_empty() && *p != ".")
        .collect();
    if slash == "/"
        && matches!(parts.as_slice(), ["private", "var" | "tmp" | "etc", ..])
        && !parts.contains(&"..")
    {
        parts.remove(0);
    }
    format!("{slash}{}", parts.join("/"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn transfer_checks_the_project_its_descendants_and_its_own_worktrees_only() {
        let rows = [
            ("/tmp/app", "first"),
            ("/tmp/app", "second"),
            ("/private/tmp/app/src", "child"),
            ("/tmp/app2", "sibling"),
            ("/checkout", "linked"),
            ("/other", "other"),
        ]
        .map(|(cwd, path)| SessionFolder {
            cwd: cwd.into(),
            session_path: path.into(),
        });
        let owners = BTreeMap::from([
            ("/checkout".into(), "/private/tmp/app".into()),
            ("/other".into(), "/tmp/app2".into()),
        ]);
        let (paths, worktrees) = membership("/private/tmp/app", owners, rows.into());
        assert_eq!(paths, ["first", "second", "child", "linked"]);
        assert_eq!(worktrees, ["/checkout"]);
    }

    #[test]
    fn lexical_session_keys_keep_the_page_aliases_and_parent_segments() {
        for (path, windows, key) in [
            (r"C:/", false, "c:\\"),
            (r"\\?\C:\A\.\B", false, r"c:\a\b"),
            (r"\\?\UNC\Share\Repo\B", false, r"\\share\repo\b"),
            ("//Share/Repo/B", true, r"\\share\repo\b"),
            ("//Share/Repo/B", false, "//Share/Repo/B"),
            ("///private/var//x/.", false, "/var/x"),
            ("/private/tmp/a/../b", false, "/private/tmp/a/../b"),
            ("wsl://host//path", true, "wsl://host//path"),
        ] {
            assert_eq!(session_key(path, windows), key);
        }
        let drive = SessionFolder {
            cwd: "C:/A".into(),
            session_path: "drive".into(),
        };
        assert_eq!(membership("C:/", BTreeMap::new(), vec![drive]).0, ["drive"]);
    }
}
