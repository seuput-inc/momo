//! The folders one call names, read on the device of the session that made it. A path is only a
//! request: the session's own working folder is what authorizes it, and Selection then opens every
//! component below that folder without following a link.
use super::{Excluded, Packed, Problem, Refusal, Selection, files::Dir};
use std::{
    collections::HashSet,
    path::{Component, Path, PathBuf},
};

/// Packed folders with what stays on this device: the names left out and why.
pub struct Folders {
    pub packed: Packed,
    /// The top level names in the payload, in the order of the call.
    pub names: Vec<String>,
    pub excluded: Vec<Excluded>,
}

/// Why nothing was packed. Only `error` may leave this device.
#[derive(Debug, PartialEq, Eq)]
pub struct Unsent {
    pub error: Refusal,
    pub problems: Vec<Problem>,
    pub excluded: Vec<Excluded>,
}

impl From<Refusal> for Unsent {
    fn from(error: Refusal) -> Self {
        Self {
            error,
            problems: vec![],
            excluded: vec![],
        }
    }
}

fn plain(path: &Path) -> Option<Vec<&str>> {
    let mut parts = Vec::new();
    for part in path.components() {
        match part {
            Component::CurDir => {}
            Component::Normal(name) => parts.push(name.to_str()?),
            _ => return None,
        }
    }
    Some(parts)
}

/// `requested` as the folder it is read under and its `/`-separated name there. The working folder
/// itself is named from its parent, which nothing else is read from.
fn locate(cwd: &Path, requested: &str) -> Result<(PathBuf, String), Refusal> {
    if !cwd.is_absolute() || requested.trim().is_empty() {
        return Err(Refusal::AccessDenied);
    }
    let real = cwd.canonicalize()?;
    let path = Path::new(requested);
    let below = if path.is_absolute() {
        path.strip_prefix(cwd)
            .or_else(|_| path.strip_prefix(&real))
            .map_err(|_| Refusal::AccessDenied)?
    } else {
        path
    };
    let parts = plain(below).ok_or(Refusal::AccessDenied)?;
    if parts.is_empty() {
        let name = real
            .file_name()
            .and_then(|name| name.to_str())
            .ok_or(Refusal::UnsafePath)?
            .to_owned();
        let parent = real.parent().ok_or(Refusal::UnsafePath)?.to_owned();
        return Ok((parent, name));
    }
    Ok((real, parts.join("/")))
}

fn open(cwd: &Path, requested: &str) -> Result<(PathBuf, String), Refusal> {
    let (root, source) = locate(cwd, requested)?;
    let (parent, name) = Dir::open(&root)?.parent(&source)?;
    if !parent.child(name)?.metadata()?.is_dir() {
        return Err(Refusal::UnsafePath);
    }
    Ok((root, source))
}

/// The absolute path of a folder a session may hand over on its own device. Nothing is copied.
pub async fn is_folder(cwd: PathBuf, requested: String) -> Result<PathBuf, Refusal> {
    super::blocking(move || {
        let (root, source) = open(&cwd, &requested)?;
        Ok(source.split('/').fold(root, |path, part| path.join(part)))
    })
    .await
}

impl Folders {
    /// An agent's own call. Secrets are left out: nothing here can approve them.
    pub async fn pack(cwd: PathBuf, paths: Vec<String>) -> Result<Self, Unsent> {
        let (root, sources) = super::blocking(move || {
            let mut root = None;
            let mut sources = Vec::<String>::new();
            for path in &paths {
                let (at, source) = open(&cwd, path)?;
                if root.get_or_insert_with(|| at.clone()) != &at {
                    // The working folder and a folder inside it: the first already holds the second.
                    return Err(Refusal::NameCollision);
                }
                if !sources.contains(&source) {
                    sources.push(source);
                }
            }
            Ok((root.ok_or(Refusal::InvalidManifest)?, sources))
        })
        .await?;
        let names = sources
            .iter()
            .map(|source| source.rsplit('/').next().unwrap_or(source).to_owned())
            .collect();
        // The transfer gets its id from what was packed (`transfer_id`), once that is known.
        let selection = Selection::scan(
            root,
            sources,
            HashSet::new(),
            "unassigned".into(),
            "unassigned".into(),
        )
        .await?;
        if let Some(first) = selection.problems().first() {
            return Err(Unsent {
                error: first.reason.clone(),
                problems: selection.into_problems(),
                excluded: vec![],
            });
        }
        match selection.pack_listed().await {
            (Ok(packed), excluded) => Ok(Self {
                packed,
                names,
                excluded,
            }),
            (Err(error), excluded) => Err(Unsent {
                error,
                problems: vec![],
                excluded,
            }),
        }
    }
}
