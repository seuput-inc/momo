//! Directory checks shared by the desktop's worktrees and the CLI's build and check paths.
//! Never create a drive root or a missing macOS mount point while preparing output.
use std::{fs, io, path::Path};

#[cfg(target_os = "macos")]
pub(crate) fn mounted(path: &Path) -> io::Result<()> {
    use std::os::unix::fs::MetadataExt;
    let mut components = path.components();
    if components.next() != Some(std::path::Component::RootDir) {
        return Ok(());
    }
    let Some(volumes) = components.next().filter(|c| {
        c.as_os_str()
            .eq_ignore_ascii_case(std::ffi::OsStr::new("Volumes"))
    }) else {
        return Ok(());
    };
    let base = Path::new("/").join(volumes);
    let Some(std::path::Component::Normal(name)) = components.next() else {
        return Err(io::Error::other("Expected a mounted volume below /Volumes"));
    };
    let mount = base.join(name);
    let device = fs::metadata(base)?.dev();
    if !fs::symlink_metadata(&mount).is_ok_and(|m| m.is_dir() && m.dev() != device) {
        return Err(io::Error::other(format!(
            "Volume unavailable or not mounted at {}",
            mount.display()
        )));
    }
    Ok(())
}

// Check both Windows separators in the raw spelling, even on verbatim
// paths where Path::components only splits on backslashes.
fn has_dot_component(text: &str, main_separator: char) -> bool {
    text.split(['/', main_separator])
        .any(|part| matches!(part, "." | ".."))
}

/// Check the entire spelling before a caller reads or creates children. Missing leaves are allowed.
pub fn validate_directory(path: &Path) -> io::Result<()> {
    if !path.is_absolute()
        || path.parent().is_none()
        || path
            .to_str()
            .is_none_or(|text| has_dot_component(text, std::path::MAIN_SEPARATOR))
    {
        return Err(io::Error::other(format!(
            "Expected an absolute directory without . or ..: {}",
            path.display()
        )));
    }
    #[cfg(target_os = "macos")]
    mounted(path)?;
    for part in path.ancestors().collect::<Vec<_>>().into_iter().rev() {
        match fs::symlink_metadata(part) {
            Ok(meta) if meta.is_dir() && crate::store::plain(&meta) => {}
            // System aliases used by macOS temp paths, including Cargo test fixtures.
            #[cfg(target_os = "macos")]
            Ok(_)
                if matches!(part.to_str(), Some("/tmp" | "/var"))
                    && fs::read_link(part)?
                        == Path::new("private").join(part.file_name().unwrap()) => {}
            Ok(_) => {
                return Err(io::Error::other(format!(
                    "Expected a directory without links at {}",
                    part.display()
                )));
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound && part.parent().is_some() => break,
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

/// Make only missing children. Recursive mkdir could recreate a mount that vanished after validation.
pub fn ensure_directory(path: &Path) -> io::Result<()> {
    validate_directory(path)?;
    let mut missing = Vec::new();
    for part in path.ancestors() {
        if part.try_exists()? {
            break;
        }
        missing.push(part);
    }
    for part in missing.into_iter().rev() {
        validate_directory(part)?;
        if let Err(e) = fs::create_dir(part)
            && e.kind() != io::ErrorKind::AlreadyExists
        {
            return Err(e);
        }
    }
    validate_directory(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_dot_components_are_rejected_before_normalization() {
        for path in [
            r"C:\checks\runs\..\escaped",
            r"C:/checks/runs/../escaped",
            r"\\?\C:\checks\runs\..\escaped",
            r"\\?\C:\checks\runs/../escaped",
            r"\\?\C:\checks\runs/..\escaped",
            r"\\?\UNC\server\share\checks\../escaped",
            r"\\?\C:\checks/./runs",
            r"\\?\C:\checks\..",
        ] {
            assert!(has_dot_component(path, '\\'), "{path}");
        }
        assert!(!has_dot_component(r"\\?\C:\.cache\checks..old", '\\'));
        assert!(!has_dot_component(r"/tmp/checks\..\name", '/'));
    }
}
