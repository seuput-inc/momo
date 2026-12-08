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
    let base = Path::new(&input.cwd);
    // Explicit argv historically accepts any existing path, including a file or the root.
    if let Some(arg) = input.argv.iter().find(|arg| !arg.starts_with('-'))
        && !arg.is_empty()
        && base.join(arg).exists()
    {
        return Reply::json(&Selected {
            cwd: arg,
            explicit: true,
        });
    }
    let cwd = [input.last_project.as_deref(), Some(input.cwd.as_str())]
        .into_iter()
        .flatten()
        .find(|&p| !p.is_empty() && p != "/" && base.join(p).is_dir())
        .unwrap_or(&input.home);
    Reply::json(&Selected {
        cwd,
        explicit: false,
    })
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
    let dir = crate::paths::chats_dir(&input.home);
    if input.create {
        std::fs::create_dir_all(&dir).map_err(|err| {
            let error = NodeError::new(&err, "mkdir", dir.to_str());
            Fault::new(error.code, error.message)
        })?;
    }
    Reply::json(&dir)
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
