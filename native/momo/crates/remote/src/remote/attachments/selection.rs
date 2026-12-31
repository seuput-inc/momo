use super::{
    Entry, MAX_ENTRIES, Omissions, Refusal, Totals,
    archive::{self, Packed},
    files::{Dir, Stamp, stamp},
    owner,
};
use crate::ipc::Caller;
use crate::remotebytes::artifact::relative_parts;
use std::{
    collections::{HashMap, HashSet},
    fs::File,
    path::PathBuf,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Skip {
    Secret,
    Regenerable,
    Link,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Excluded {
    /// Local workspace-relative name. Never serialize this list to the peer.
    pub source: String,
    pub reason: Skip,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Problem {
    pub source: String,
    pub reason: Refusal,
}

/// A native, single-use snapshot. The UI keeps this object on the host and
/// returns its transfer id and the exact list it showed. No wire approval.
pub struct Selection {
    id: String,
    destination: String,
    root: PathBuf,
    files: Vec<Source>,
    omitted: Vec<Excluded>,
    problems: Vec<Problem>,
}

struct Source {
    source: String,
    path_start: usize,
    before: Stamp,
    secret: bool,
}

impl Source {
    fn path(&self) -> &str {
        &self.source[self.path_start..]
    }
}

pub(super) const PATH_BUDGET: usize = 64 * 1024 * 1024;

fn charge_path(budget: &mut usize, source: &str) -> Result<(), Refusal> {
    *budget = budget
        .checked_sub(source.len() + 128)
        .ok_or(Refusal::InvalidManifest)?;
    Ok(())
}

pub(super) fn portable(path: &str) -> Result<String, Refusal> {
    let parts = relative_parts(path).ok_or(Refusal::UnsafePath)?;
    if path.len() > u16::MAX as usize - "payload//".len() || crate::utf16_len(path) >= 32767 {
        return Err(Refusal::UnsupportedName);
    }
    for part in parts {
        let stem = part
            .split('.')
            .next()
            .unwrap_or_default()
            .trim_end_matches(' ')
            .to_ascii_uppercase();
        let device = matches!(
            &*stem,
            "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$" | "CLOCK$"
        ) || stem
            .strip_prefix("COM")
            .or_else(|| stem.strip_prefix("LPT"))
            .is_some_and(|n| n.chars().count() == 1 && "0123456789¹²³".contains(n));
        if device
            || part.ends_with([' ', '.'])
            || part.contains(['<', '>', '"', '|', '?', '*'])
            || crate::utf16_len(part) > 255
        {
            return Err(Refusal::UnsupportedName);
        }
    }
    Ok(momo_base::paths::nfc(
        &momo_base::paths::nfc(path).to_uppercase(),
    ))
}

/// Whether an attachment path (forward slashes) may contain secrets.
pub fn sensitive(path: &str, directory: bool) -> bool {
    let mut parts = path.rsplit('/');
    let name = parts.next().unwrap_or_default().to_lowercase();
    let private_folder = |name: &str| {
        matches!(
            name,
            ".git"
                | ".ssh"
                | ".env"
                | ".gnupg"
                | ".aws"
                | ".azure"
                | ".kube"
                | ".docker"
                | ".config"
        )
    };
    if private_folder(&name) || parts.any(|part| private_folder(&part.to_lowercase())) {
        return true;
    }
    if directory {
        return false;
    }
    let design_tokens = matches!(
        name.rsplit_once('.'),
        Some((
            "tokens" | "token",
            "css" | "scss" | "sass" | "less" | "ts" | "tsx" | "js" | "jsx" | "mjs" | "cjs"
        ))
    );
    matches!(
        name.as_str(),
        ".netrc"
            | "_netrc"
            | ".npmrc"
            | ".pypirc"
            | ".yarnrc"
            | ".yarnrc.yml"
            | ".gitconfig"
            | ".git-credentials"
            | ".envrc"
            | "authorized_keys"
            | "known_hosts"
            | "kubeconfig"
            | "auth.json"
            | "google-services.json"
            | "googleservice-info.plist"
            | "keychain"
            | "wallet.dat"
            | "shadow"
            | "passwd"
            | ".htpasswd"
    ) || [
        "credential",
        "secret",
        "password",
        "privatekey",
        "private_key",
        "private-key",
        "apikey",
        "api_key",
        "api-key",
        "service-account",
        "service_account",
        "serviceaccount",
        "access_token",
        "refresh_token",
        "access-token",
        "refresh-token",
    ]
    .iter()
    .any(|s| name.contains(s))
        || [
            ".env",
            "id_rsa",
            "id_dsa",
            "id_ecdsa",
            "id_ed25519",
            "id_ed448",
            "oauth",
        ]
        .iter()
        .any(|p| name.starts_with(p))
        || (name.starts_with("token") && !design_tokens)
        || name.split('.').any(|ext| {
            matches!(
                ext,
                "env"
                    | "key"
                    | "pem"
                    | "der"
                    | "crt"
                    | "cer"
                    | "csr"
                    | "p12"
                    | "pfx"
                    | "p7b"
                    | "p7c"
                    | "p8"
                    | "ppk"
                    | "jks"
                    | "keystore"
                    | "keychain"
                    | "kdbx"
                    | "gpg"
                    | "asc"
                    | "ovpn"
                    | "mobileprovision"
            )
        })
}

impl Totals {
    pub fn with_folder(self, next: Self) -> Self {
        Self {
            entries: self.entries.saturating_add(next.entries),
            bytes: self.bytes.saturating_add(next.bytes),
        }
    }
}

impl Selection {
    /// Roots and opt-ins are relative to a workspace already authorized by
    /// the native caller. Only the selected basenames enter the payload.
    pub async fn scan(
        root: PathBuf,
        roots: Vec<String>,
        include_dirs: HashSet<String>,
        id: String,
        destination: String,
    ) -> Result<Self, Refusal> {
        if !super::super::handoff::valid_id(&id) || destination.is_empty() {
            return Err(Refusal::InvalidManifest);
        }
        super::blocking(move || {
            let mut plan = Self {
                id,
                destination,
                root,
                files: vec![],
                omitted: vec![],
                problems: vec![],
            };
            let mut pending = Vec::new();
            let mut budget = PATH_BUDGET;
            // Each payload path is a suffix of its workspace-relative source.
            // Descendants inherit the same UTF-8 byte boundary.
            for source in roots {
                let start = source.rfind('/').map_or(0, |i| i + 1);
                charge_path(&mut budget, &source)?;
                pending.push((source, start));
            }
            let mut seen = HashMap::<String, usize>::new();
            let mut collisions = HashSet::new();
            while let Some((source, path_start)) = pending.pop() {
                let key = match portable(&source[path_start..]) {
                    Ok(k) if portable(&source).is_ok() => k,
                    _ => {
                        plan.problems.push(Problem {
                            source,
                            reason: Refusal::UnsupportedName,
                        });
                        continue;
                    }
                };
                let opened = (|| {
                    let (parent, name) = Dir::open(&plan.root)?.parent(&source)?;
                    let file = parent.source_child(name)?;
                    let before = stamp(&file)?;
                    Ok((parent, name, file, before))
                })();
                let (parent, name, file, before) = match opened {
                    Err(Refusal::Link) => {
                        plan.omitted.push(Excluded {
                            source,
                            reason: Skip::Link,
                        });
                        continue;
                    }
                    other => other?,
                };
                if before.directory
                    && crate::disk::local_files::is_regenerable_cache_path(&format!(
                        "{}/",
                        name.to_lowercase()
                    ))
                    && !include_dirs.contains(&source)
                {
                    plan.omitted.push(Excluded {
                        source,
                        reason: Skip::Regenerable,
                    });
                    continue;
                }
                if let Some(first) = seen.insert(key, plan.files.len()) {
                    collisions.extend([plan.files[first].source.clone(), source.clone()]);
                }
                if before.directory {
                    parent.children(name, &file, |child| {
                        let child = format!("{source}/{child}");
                        charge_path(&mut budget, &child)?;
                        pending.push((child, path_start));
                        Ok(())
                    })?;
                }
                let secret = sensitive(&source, before.directory);
                if secret {
                    plan.omitted.push(Excluded {
                        source: source.clone(),
                        reason: Skip::Secret,
                    });
                }
                plan.files.push(Source {
                    source,
                    path_start,
                    before,
                    secret,
                });
                if plan.files.len() as u64 > MAX_ENTRIES {
                    return Err(Refusal::LimitExceeded {
                        totals: Totals {
                            entries: plan.files.len() as u64,
                            bytes: plan
                                .files
                                .iter()
                                .map(|s| s.before.bytes)
                                .fold(0, u64::saturating_add),
                        },
                    });
                }
            }
            plan.problems
                .extend(collisions.into_iter().map(|source| Problem {
                    source,
                    reason: Refusal::NameCollision,
                }));
            plan.problems.sort_by(|a, b| a.source.cmp(&b.source));
            plan.omitted.sort_by(|a, b| a.source.cmp(&b.source));
            plan.files.sort_by(|a, b| a.path().cmp(b.path()));
            Ok(plan)
        })
        .await
    }

    pub fn excluded(&self) -> &[Excluded] {
        &self.omitted
    }
    pub fn problems(&self) -> &[Problem] {
        &self.problems
    }

    /// What `pack` would send, before compression.
    pub fn totals(&self) -> Totals {
        self.sum(false)
    }

    fn sum(&self, approved: bool) -> Totals {
        let selected = || self.files.iter().filter(|f| approved || !f.secret);
        Totals {
            entries: selected().count() as u64,
            bytes: selected()
                .map(|s| s.before.bytes)
                .fold(0, u64::saturating_add),
        }
    }

    pub(super) fn into_excluded(self) -> Vec<Excluded> {
        self.omitted
    }

    pub(super) fn into_problems(self) -> Vec<Problem> {
        self.problems
    }

    /// The archive without secrets, and the names it leaves out for the sender's own eyes.
    pub(super) async fn pack_listed(self) -> (Result<Packed, Refusal>, Vec<Excluded>) {
        let listed = self
            .omitted
            .iter()
            .map(|item| Excluded {
                source: item.source.clone(),
                reason: item.reason,
            })
            .collect();
        (self.pack().await, listed)
    }

    pub fn valid_root_name(name: &str) -> bool {
        !name.contains('/') && portable(name).is_ok()
    }

    /// Consume a reviewed snapshot. A checked directory never grants access to
    /// its children. A checked child includes only its structural ancestors.
    pub async fn pack_selected(
        mut self,
        caller: &Caller,
        id: &str,
        destination: &str,
        selected: &[String],
        previous: Totals,
    ) -> Result<Packed, Refusal> {
        owner(caller)?;
        if id != self.id || destination != self.destination {
            return Err(Refusal::AccessDenied);
        }
        let selected = selected.to_vec();
        super::blocking(move || {
            if !selected.is_empty() {
                self.include_secrets(&selected)?;
            }
            let totals = self.totals();
            if totals.entries > 0 {
                previous.with_folder(totals).check()?;
            }
            self.write(false)
        })
        .await
    }

    fn include_secrets(&mut self, selected: &[String]) -> Result<(), Refusal> {
        let mut pending: HashSet<&str> = selected.iter().map(String::as_str).collect();
        if pending.len() != selected.len() {
            return Err(Refusal::AccessDenied);
        }
        let mut parents = HashSet::new();
        for item in &self.files {
            if item.secret && pending.remove(item.source.as_str()) {
                let mut path = item.path();
                while let Some((parent, _)) = path.rsplit_once('/') {
                    if !parents.insert(&item.source[..item.path_start + parent.len()]) {
                        break;
                    }
                    path = parent;
                }
            }
        }
        if !pending.is_empty() {
            return Err(Refusal::AccessDenied);
        }
        let mut included = selected
            .iter()
            .map(String::as_str)
            .chain(parents)
            .map(str::to_owned)
            .collect::<HashSet<_>>();
        self.omitted
            .retain(|item| item.reason != Skip::Secret || !included.contains(&item.source));
        for item in &mut self.files {
            if included.remove(&item.source) {
                item.secret = false;
            }
        }
        Ok(())
    }

    pub async fn pack(self) -> Result<Packed, Refusal> {
        super::blocking(move || self.write(false)).await
    }

    pub async fn pack_confirmed(
        self,
        caller: &Caller,
        id: &str,
        destination: &str,
        shown: &[String],
    ) -> Result<Packed, Refusal> {
        owner(caller)?;
        if id != self.id
            || destination != self.destination
            || !self
                .omitted
                .iter()
                .filter(|o| o.reason == Skip::Secret)
                .map(|o| &o.source)
                .eq(shown)
        {
            return Err(Refusal::AccessDenied);
        }
        super::blocking(move || self.write(true)).await
    }

    fn checked(&self, item: &Source) -> Result<File, Refusal> {
        let (parent, name) = Dir::open(&self.root)?.parent(&item.source)?;
        let file = parent.source_child(name)?;
        if stamp(&file)? != item.before {
            return Err(Refusal::SourceChanged);
        }
        Ok(file)
    }

    fn write(self, approved: bool) -> Result<Packed, Refusal> {
        if let Some(issue) = self.problems.first() {
            return Err(issue.reason.clone());
        }
        let mut omitted = Omissions::default();
        for item in &self.omitted {
            match item.reason {
                Skip::Secret if !approved => omitted.secrets += 1,
                Skip::Secret => (),
                Skip::Regenerable => omitted.regenerable += 1,
                Skip::Link => omitted.links += 1,
            }
        }
        let selected = || self.files.iter().filter(|f| approved || !f.secret);
        let totals = self.sum(approved);
        if totals.entries == 0 && !self.omitted.is_empty() {
            return Err(Refusal::NothingToSend { omitted });
        }
        totals.check()?;
        let path_bytes = selected().map(|s| s.path().len() as u64).sum();
        let mut zip = archive::Writer::new(totals, path_bytes)?;
        let mut entries = Vec::new();
        let checked = |item| {
            self.checked(item).map_err(|error| match error {
                Refusal::FileInUse => Refusal::FileInUse,
                _ => Refusal::SourceChanged,
            })
        };
        for item in selected() {
            let file = checked(item)?;
            let path = item.path().to_owned();
            entries.push(if item.before.directory {
                zip.directory(&path)?;
                Entry::Directory { path }
            } else {
                let bytes = item.before.bytes;
                let sha256 = zip.file(&path, file, bytes)?;
                Entry::File {
                    path,
                    bytes,
                    sha256,
                }
            });
        }
        for item in selected() {
            checked(item)?;
        }
        zip.finish(entries, totals, omitted, self.id, self.destination)
    }
}

#[test]
fn regression_shared_paths_fit_the_manifest_budget() {
    let mut budget = PATH_BUDGET;
    let mut path = String::new();
    for n in [33, 33, 29] {
        path.push_str(&"가".repeat(n));
        charge_path(&mut budget, &path).unwrap();
        path.push('/');
    }
    for i in 0..95_000 {
        let file = format!("{path}{i:05}.txt");
        charge_path(&mut budget, &file).unwrap();
    }
    assert!(charge_path(&mut 1, "a").is_err());
}
