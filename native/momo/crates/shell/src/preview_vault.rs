//! Host-only Preview records. No account metadata, index or plaintext key on disk.
//! Each save creates a new opaque reference. The caller serializes mutations with use.
//! The shell cannot link the agent runtime, so share its authenticated file format
//! and private, atomic create-only publisher directly (including its regression tests).
#[path = "../../agent/src/accounts/secrets/codec.rs"]
mod codec;
#[path = "preview_id.rs"]
mod preview_id;

use preview_id::valid_id;

use sha2::{Digest, Sha256};
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

type Result<T> = std::result::Result<T, &'static str>;
type Key = [u8; codec::KEY_LEN];
const UNAVAILABLE: &str = "Preview credential unavailable";
const LIMIT: u64 = 1024 * 1024;

fn linked(meta: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
        meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
    }
    #[cfg(not(windows))]
    meta.file_type().is_symlink()
}

fn directory(root: &Path, create: bool) -> Result<PathBuf> {
    let parent = root.symlink_metadata().map_err(|_| UNAVAILABLE)?;
    if !parent.is_dir() || linked(&parent) {
        return Err(UNAVAILABLE);
    }
    let dir = root.join(".preview-vault");
    if create {
        let builder = &mut fs::DirBuilder::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            builder.mode(0o700);
        }
        if let Err(error) = builder.create(&dir)
            && error.kind() != ErrorKind::AlreadyExists
        {
            return Err(UNAVAILABLE);
        }
    }
    match dir.symlink_metadata() {
        Ok(m) if m.is_dir() && !linked(&m) => Ok(dir),
        Err(e) if !create && e.kind() == ErrorKind::NotFound => Ok(dir),
        _ => Err(UNAVAILABLE),
    }
}

fn check_file(path: &Path) -> Result<bool> {
    match path.symlink_metadata() {
        Ok(m) if m.is_file() && !linked(&m) && m.len() <= LIMIT => Ok(true),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(false),
        _ => Err(UNAVAILABLE),
    }
}

fn random<const N: usize>() -> Result<[u8; N]> {
    let mut bytes = [0; N];
    getrandom::fill(&mut bytes).map_err(|_| UNAVAILABLE)?;
    Ok(bytes)
}

fn publish(path: &Path, bytes: &[u8]) -> Result<()> {
    let random = u128::from_le_bytes(random()?);
    let temp = path.with_extension(format!("{random:032x}.tmp"));
    codec::publish_new(path, &temp, bytes).map_err(|_| UNAVAILABLE)
}

fn profile(dir: &Path) -> Result<[u8; 32]> {
    let path = dir.canonicalize().map_err(|_| UNAVAILABLE)?;
    Ok(Sha256::digest(path.as_os_str().as_encoded_bytes()).into())
}

#[cfg(target_os = "macos")]
fn key(_: &Path, profile: &[u8; 32], create: bool) -> Result<Key> {
    use base64::Engine;
    let account = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(profile);
    crate::sys_mac::keychain::preview_key(&account, create).ok_or(UNAVAILABLE)
}

#[cfg(windows)]
fn key(dir: &Path, _: &[u8; 32], create: bool) -> Result<Key> {
    let path = dir.join("master.key");
    if !check_file(&path)? {
        if !create {
            return Err(UNAVAILABLE);
        }
        let raw: Key = random()?;
        let wrapped = crate::sys::dpapi_protect(&raw).map_err(|_| UNAVAILABLE)?;
        publish(&path, &wrapped)?;
    }
    let wrapped = fs::read(path).map_err(|_| UNAVAILABLE)?;
    crate::sys::dpapi_unprotect(&wrapped)
        .map_err(|_| UNAVAILABLE)?
        .try_into()
        .map_err(|_| UNAVAILABLE)
}

#[cfg(not(any(target_os = "macos", windows)))]
fn key(_: &Path, _: &[u8; 32], _: bool) -> Result<Key> {
    Err(UNAVAILABLE)
}

struct Record {
    path: PathBuf,
    binding: Vec<u8>,
    key: Key,
}

impl Record {
    fn at(
        root: &Path,
        id: &str,
        create: bool,
        load: fn(&Path, &[u8; 32], bool) -> Result<Key>,
    ) -> Result<Self> {
        if !valid_id(id) {
            return Err(UNAVAILABLE);
        }
        let dir = directory(root, create)?;
        let path = dir.join(format!("{id}.enc"));
        if check_file(&path)? == create {
            return Err(UNAVAILABLE);
        }
        let profile = profile(&dir)?;
        let binding = [b"preview-v1".as_slice(), &profile, id.as_bytes()].concat();
        Ok(Self {
            path,
            binding,
            key: load(&dir, &profile, create)?,
        })
    }

    fn save(self, record: &str) -> Result<()> {
        let nonce = random()?;
        let blob = codec::seal(&self.key, &nonce, &self.binding, record)?;
        if blob.len() as u64 > LIMIT {
            return Err(UNAVAILABLE);
        }
        publish(&self.path, &blob)
    }

    fn read(self) -> Result<String> {
        let blob = fs::read(self.path).map_err(|_| UNAVAILABLE)?;
        codec::open(&self.key, &self.binding, &blob).map_err(|_| UNAVAILABLE)
    }
}

pub fn put(root: &Path, id: &str, record: &str) -> Result<()> {
    Record::at(root, id, true, key)?.save(record)
}

pub fn get(root: &Path, id: &str) -> Result<String> {
    Record::at(root, id, false, key)?.read()
}

pub fn remove(root: &Path, id: &str) -> Result<()> {
    if !valid_id(id) {
        return Err(UNAVAILABLE);
    }
    let path = directory(root, false)?.join(format!("{id}.enc"));
    if check_file(&path)? {
        fs::remove_file(path).map_err(|_| UNAVAILABLE)?;
    }
    Ok(())
}

pub fn ids(root: &Path) -> Result<Vec<String>> {
    let entries = match fs::read_dir(directory(root, false)?) {
        Ok(entries) => entries,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(vec![]),
        Err(_) => return Err(UNAVAILABLE),
    };
    let mut ids = vec![];
    for entry in entries {
        let path = entry.map_err(|_| UNAVAILABLE)?.path();
        if let Some(id) = path
            .file_name()
            .and_then(|name| name.to_str())
            .and_then(|s| s.strip_suffix(".enc"))
            .filter(|s| valid_id(s))
            && check_file(&path)?
        {
            ids.push(id.to_owned());
        }
    }
    ids.sort_unstable();
    Ok(ids)
}

#[cfg(test)]
mod tests {
    use super::*;

    const ID: &str = "1234567890abcdef1234567890abcdef";
    const OTHER: &str = "1234567890abcdef1234567890abcdee";
    const SECRET: &str = "synthetic-only-테스트";

    fn synthetic(_: &Path, _: &[u8; 32], _: bool) -> Result<Key> {
        Ok([4; codec::KEY_LEN])
    }

    struct Scratch(PathBuf);

    impl Scratch {
        fn new() -> Self {
            let parent = std::env::var_os("MOMO_SCRATCH_DIR")
                .map(PathBuf::from)
                .unwrap_or_else(std::env::temp_dir);
            let name = u128::from_le_bytes(random().unwrap());
            let dir = parent.join(format!("preview-test-{name:032x}"));
            fs::create_dir(&dir).unwrap();
            Self(dir)
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn encrypted_records_are_immutable_bound_to_their_location_and_revocable() {
        let root = Scratch::new();
        let root = &root.0;
        assert!(ids(root).unwrap().is_empty());
        Record::at(root, ID, true, synthetic)
            .unwrap()
            .save(SECRET)
            .unwrap();
        let load = |root: &Path, id: &str| Record::at(root, id, false, synthetic)?.read();
        assert!(load(root, ID).is_ok_and(|v| v == SECRET));
        assert_eq!(ids(root).unwrap(), vec![ID]);
        let dir = directory(root, false).unwrap();
        let path = dir.join(format!("{ID}.enc"));
        let blob = fs::read(&path).unwrap();
        assert!(!blob.windows(SECRET.len()).any(|w| w == SECRET.as_bytes()));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(dir.metadata().unwrap().permissions().mode() & 0o077, 0);
            assert_eq!(path.metadata().unwrap().permissions().mode() & 0o077, 0);
        }
        assert!(Record::at(root, ID, true, synthetic).is_err());
        assert!(publish(&path, b"collision").is_err());
        assert!(load(root, ID).is_ok_and(|v| v == SECRET));
        let other = Scratch::new();
        let other_dir = directory(&other.0, true).unwrap();
        fs::copy(&path, other_dir.join(format!("{ID}.enc"))).unwrap();
        assert!(load(&other.0, ID).is_err());
        fs::copy(&path, dir.join(format!("{OTHER}.enc"))).unwrap();
        assert!(load(root, OTHER).is_err());
        remove(root, OTHER).unwrap();
        fs::write(&path, &blob[..blob.len() - 1]).unwrap();
        assert!(load(root, ID).is_err());
        remove(root, ID).unwrap();
        assert!(ids(root).unwrap().is_empty());
        assert!(load(root, ID).is_err());
        remove(root, ID).unwrap();
    }

    #[test]
    fn invalid_paths_do_not_reach_the_keystore() {
        let root = Scratch::new();
        let never =
            |_: &Path, _: &[u8; 32], _: bool| -> Result<Key> { panic!("keystore accessed") };
        for bad in ["", "../account", ".", "master.key", &ID.to_uppercase()] {
            assert!(Record::at(&root.0, bad, true, never).is_err());
            assert!(remove(&root.0, bad).is_err());
        }
        let err = Record::at(&root.0, ID, true, |_, _, _| Err(UNAVAILABLE));
        assert!(err.is_err());
        assert!(ids(&root.0).unwrap().is_empty());
        #[cfg(unix)]
        {
            use std::os::unix::fs::symlink;
            let dir = directory(&root.0, true).unwrap();
            let file = dir.join(format!("{ID}.enc"));
            symlink(root.0.join("missing"), &file).unwrap();
            assert!(Record::at(&root.0, ID, true, never).is_err());
            assert!(Record::at(&root.0, ID, false, never).is_err());
            assert!(remove(&root.0, ID).is_err());
            let other = Scratch::new();
            symlink(&dir, directory(&other.0, false).unwrap()).unwrap();
            assert!(Record::at(&other.0, ID, true, never).is_err());
            assert!(ids(&other.0).is_err());
        }
    }
}
