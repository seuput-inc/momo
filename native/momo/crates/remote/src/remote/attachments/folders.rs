//! The folders and large files one call names, read on the device of the session that made it. A path is only a
//! request: the session's own working folder is what authorizes it, and Selection then opens every
//! component below that folder without following a link.
use super::{
    Excluded, Omissions, Packed, Problem, Refusal, Selection,
    files::{Dir, stamp},
};
use std::{
    collections::HashSet,
    path::{Component, Path, PathBuf},
};

/// Packed folders with what stays on this device: the names left out and why.
pub struct Folders {
    pub packed: Packed,
    /// The top level names in the payload, in the order of the call. A path the call named that was
    /// itself left out is not among them, so never pair these with the call's paths by position.
    pub names: Vec<String>,
    /// Those of `names` that are one file each.
    pub files: Vec<String>,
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

struct Opened {
    root: PathBuf,
    source: String,
    file: bool,
}

impl Opened {
    fn path(self) -> PathBuf {
        self.source
            .split('/')
            .fold(self.root, |path, part| path.join(part))
    }
}

fn open(cwd: &Path, requested: &str) -> Result<Opened, Refusal> {
    let (root, source) = locate(cwd, requested)?;
    let (parent, name) = Dir::open(&root)?.parent(&source)?;
    let file = !stamp(&parent.child(name)?)?.directory;
    Ok(Opened { root, source, file })
}

/// The absolute path of a folder a session may hand over on its own device. Nothing is copied.
pub async fn is_folder(cwd: PathBuf, requested: String) -> Result<PathBuf, Refusal> {
    super::blocking(move || match open(&cwd, &requested)? {
        Opened { file: true, .. } => Err(Refusal::UnsafePath),
        folder => Ok(folder.path()),
    })
    .await
}

/// The same for a folder or a single file, and whether it is a file.
pub async fn sendable(cwd: PathBuf, requested: String) -> Result<(PathBuf, bool), Refusal> {
    super::blocking(move || {
        let found = open(&cwd, &requested)?;
        let file = found.file;
        Ok((found.path(), file))
    })
    .await
}

/// Whether `path`, as an earlier message named it, is still a folder (or with `file`, a single file)
/// that lies there itself. No part of it is followed through a link.
pub async fn in_place(path: PathBuf, file: bool) -> bool {
    super::blocking(move || {
        let parent = Dir::open(path.parent().ok_or(Refusal::UnsafePath)?)?;
        let name = path.file_name().and_then(|name| name.to_str());
        let found = parent.child(name.ok_or(Refusal::UnsafePath)?)?;
        Ok(stamp(&found)?.directory != file)
    })
    .await
    .unwrap_or(false)
}

/// The last part of a `/`-separated source: its name in the payload.
fn base(source: &str) -> String {
    source.rsplit('/').next().unwrap_or(source).to_owned()
}

impl Folders {
    /// An agent's own call. Secrets are left out: nothing here can approve them.
    pub async fn pack(cwd: PathBuf, paths: Vec<String>) -> Result<Self, Unsent> {
        let (root, sources, mut files) = super::blocking(move || {
            let mut root = None;
            let mut sources = Vec::<String>::new();
            let mut files = Vec::new();
            for path in &paths {
                let Opened {
                    root: at,
                    source,
                    file,
                } = open(&cwd, path)?;
                if root.get_or_insert_with(|| at.clone()) != &at {
                    // The working folder and a folder inside it: the first already holds the second.
                    return Err(Refusal::NameCollision);
                }
                if !sources.contains(&source) {
                    if file {
                        files.push(base(&source));
                    }
                    sources.push(source);
                }
            }
            Ok((root.ok_or(Refusal::InvalidManifest)?, sources, files))
        })
        .await?;
        let asked = sources.clone();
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
        // A named root can itself be left out. Only what arrives has a name in the payload.
        let left: HashSet<&str> = selection
            .excluded()
            .iter()
            .map(|item| item.source.as_str())
            .collect();
        let names: Vec<String> = asked
            .iter()
            .filter(|source| !left.contains(source.as_str()))
            .map(|source| base(source))
            .collect();
        files.retain(|name| names.contains(name));
        if names.is_empty() {
            let mut omitted = Omissions::default();
            let excluded = selection.into_excluded();
            for item in &excluded {
                omitted.count(item.reason);
            }
            return Err(Unsent {
                error: Refusal::NothingToSend { omitted },
                problems: vec![],
                excluded,
            });
        }
        match selection.pack_listed().await {
            (Ok(packed), excluded) => Ok(Self {
                packed,
                names,
                files,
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
