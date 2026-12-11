use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use super::error::NodeError;
use crate::server::{Fault, Reply};

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct InitialCwd {
    argv: Vec<String>,
    last_project: Option<String>,
    cwd: String,
    home: String,
}

#[derive(Serialize)]
struct Selected<'a> {
    cwd: &'a str,
    explicit: bool,
}

pub(super) fn initial_cwd(input: InitialCwd) -> Result<Reply, Fault> {
    let (cwd, explicit) = startup_cwd(
        &input.argv,
        input.last_project.as_deref(),
        &input.cwd,
        &input.home,
    );
    Reply::json(&Selected {
        cwd: &cwd,
        explicit,
    })
}

/// The folder Momo starts in (`fs.initialCwd`, main's `startupCwd`) and whether `argv` named it: the first argument that
/// is no flag and exists (any path, the root included), else the last project, else the process's own folder (a folder,
/// not the root), else the home folder. Relative paths are read against `cwd`.
pub fn startup_cwd(
    argv: &[String],
    last_project: Option<&str>,
    cwd: &str,
    home: &str,
) -> (String, bool) {
    let base = Path::new(cwd);
    // Explicit argv historically accepts any existing path, including a file or the root.
    if let Some(arg) = argv.iter().find(|arg| !arg.starts_with('-'))
        && !arg.is_empty()
        && base.join(arg).exists()
    {
        return (arg.clone(), true);
    }
    let cwd = [last_project, Some(cwd)]
        .into_iter()
        .flatten()
        .find(|&p| !p.is_empty() && p != "/" && base.join(p).is_dir())
        .unwrap_or(home);
    (cwd.to_owned(), false)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Workspace {
    home: PathBuf,
    create: bool,
}

/// The workspace of chats without a project (`paths::chats_dir`, `~/momo/chats`); made when `create`. Nothing of
/// omp's folder is made here.
pub(super) fn workspace(input: Workspace) -> Result<Reply, Fault> {
    Reply::json(&default_workspace(&input.home, input.create)?)
}

pub fn default_workspace(home: &Path, create: bool) -> Result<PathBuf, Fault> {
    let dir = crate::paths::chats_dir(home);
    if create {
        std::fs::create_dir_all(&dir).map_err(|err| {
            let error = NodeError::new(&err, "mkdir", dir.to_str());
            Fault::new(error.code, error.message)
        })?;
    }
    Ok(dir)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_chats_workspace_is_momo_s_and_never_makes_omp_s_folder() {
        let home = std::env::temp_dir().join(format!("momo-launch-ws-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(&home).unwrap();
        let look = workspace(Workspace {
            home: home.clone(),
            create: false,
        });
        assert!(look.is_ok());
        assert!(!home.join("momo").exists());
        workspace(Workspace {
            home: home.clone(),
            create: true,
        })
        .unwrap();
        assert!(home.join("momo").join("chats").is_dir());
        assert!(!home.join(".omp").exists());
        std::fs::remove_dir_all(&home).unwrap();
    }
}
