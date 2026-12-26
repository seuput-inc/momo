//! Generated media must have a fresh destination in the caller's working folder.
//! Check before submitting a request, then again after the provider has answered.
use super::tools::resolve_confined_path;
use std::{
    fs,
    io::{self, ErrorKind},
    path::{Path, PathBuf},
};

const INSIDE: &str = "Choose an output path inside this working folder.";
const NEW: &str = "Choose a new output path. This file already exists.";

pub(super) struct Output {
    root: PathBuf,
    pub path: Option<PathBuf>,
}

impl Output {
    pub fn prepare(cwd: &Path, name: Option<&str>) -> Result<Self, String> {
        let root = fs::canonicalize(cwd).map_err(|_| INSIDE)?;
        if !root.is_dir() {
            return Err(INSIDE.into());
        }
        let path = name
            .map(|name| resolve_confined_path(&root, Path::new(name), false))
            .transpose()
            .map_err(|_| INSIDE)?;
        if let Some(path) = &path {
            if !matches!(path.symlink_metadata(), Err(e) if e.kind() == ErrorKind::NotFound) {
                return Err(NEW.into());
            }
            // A missing tail can conceal a dangling symlink or a non-directory.
            for parent in path.ancestors().skip(1) {
                match parent.symlink_metadata() {
                    Err(e) if e.kind() == ErrorKind::NotFound => continue,
                    Ok(meta) if meta.is_dir() => break,
                    _ => return Err(INSIDE.into()),
                }
            }
        }
        Ok(Self { root, path })
    }

    pub fn save(
        self,
        kind: &str,
        extension: &str,
        write: impl FnOnce(&mut fs::File) -> io::Result<()>,
    ) -> Result<(PathBuf, u64), String> {
        let error =
            || format!("Could not save the {kind}. Check the folder and choose a new file name.");
        let parent = self
            .path
            .as_deref()
            .and_then(Path::parent)
            .unwrap_or(&self.root);
        let verify = || {
            resolve_confined_path(&self.root, parent, false)
                .ok()
                .filter(|resolved| resolved == parent)
                .ok_or(INSIDE)
        };
        verify()?;
        fs::create_dir_all(parent).map_err(|_| error())?;
        verify()?;
        let mut temp = tempfile::Builder::new()
            .prefix(&format!("{kind}-"))
            .suffix(&format!(".{extension}"))
            .tempfile_in(parent)
            .map_err(|_| error())?;
        write(temp.as_file_mut()).map_err(|_| error())?;
        let size = temp.as_file().metadata().map_err(|_| error())?.len();
        verify()?;
        let path = if let Some(path) = self.path {
            temp.persist_noclobber(&path).map_err(|_| error())?;
            path
        } else {
            temp.keep().map_err(|_| error())?.1
        };
        Ok((path, size))
    }
}
