//! Only the desktop can request this copy. The source never becomes a
//! binding: even a normal sync could publish a pending edit or seed a branch.
use super::*;
use crate::home_repo::{
    firewall,
    git::{Git, Prepared, Stage},
    inbox::Edit,
    templates,
};

impl HomeRepo {
    pub(super) fn organize(&self, name: &str, access: &Access<'_>) -> Result<Arc<Binding>> {
        self.check_access(access)?;
        let original = self
            .remote
            .identity(name, false, false, self.scope.clone())?;
        Binding::key(&original)?;
        if !original.repo.repository.eq_ignore_ascii_case(name) {
            return Err(Error::Forbidden);
        }
        self.check_access(access)?;
        storage::directory(&self.root)?;
        let scratch = Stage::create(&self.root)?;
        let source = Git::new(
            scratch.path().to_owned(),
            &original,
            self.scope.clone(),
            self.remote.url(&original),
        )?;
        source.initialize()?;
        source.check_destination()?;
        let head = source.remote_head()?.ok_or(Error::RevisionConflict)?;
        source.fetch(&head)?;
        // Refuse a stale button after the owner repaired the repository.
        match source.inspect_remote(&Default::default(), &head) {
            Err(Error::Firewall(_)) => {}
            Err(error) => return Err(error),
            Ok(()) => return Err(Error::RevisionConflict),
        }

        let target = self.create_copy(&original, access)?;
        let mut batch = Batch::new(&target.git);
        let mut contents = templates::Import::default();
        let skipped = source.import_markdown(&head, |path, text| {
            self.check_access(access)?;
            // Never turn a legacy path into a checkout path or install an
            // untrusted AGENTS.md or SKILL.md as instructions.
            batch.add(contents.document(path), text)
        })?;
        batch.add(
            "archive/legacy-files.md".into(),
            format!(
                "# Files kept in the original repository\n\n- Non-Markdown files: {}\n- Files over 256 KiB: {}\n- Other excluded files: {}\n",
                skipped.other, skipped.large, skipped.unsafe_file
            ),
        )?;
        contents.navigation(|path, text| batch.add(path, text))?;
        let tip = batch.finish()?;
        self.check_access(access)?;
        if self
            .remote
            .identity(name, false, false, self.scope.clone())?
            != original
        {
            return Err(Error::Forbidden);
        }
        if source.remote_head()?.as_ref() != Some(&head) {
            return Err(Error::RevisionConflict);
        }
        target.publish_import(tip, &self.owner_sync(access))?;
        Ok(target)
    }

    fn create_copy(&self, original: &Identity, access: &Access<'_>) -> Result<Arc<Binding>> {
        let (_, stem) = original
            .repo
            .repository
            .split_once('/')
            .ok_or(Error::InvalidPath)?;
        let stem = if firewall::validate_text(stem).is_ok() {
            stem
        } else {
            "knowledge"
        };
        // A short name selects the signed-in user's account even for an
        // organization-owned source. Never adopt a pre-existing repository.
        for n in 1..=10 {
            self.check_access(access)?;
            let suffix = if n == 1 {
                "-home".into()
            } else {
                format!("-home-{n}")
            };
            let name = format!("{}{suffix}", &stem[..stem.len().min(100 - suffix.len())]);
            let created = match self.remote.identity(&name, true, false, self.scope.clone()) {
                Err(Error::RemoteRejected) => continue,
                result => result?,
            };
            let id = Binding::key(&created)?;
            let repo = &created.repo;
            self.check_access(access)?;
            if created.account != original.account
                || repo.id == original.repo.id
                || !repo
                    .repository
                    .split_once('/')
                    .is_some_and(|(_, s)| s.eq_ignore_ascii_case(&name))
                || self.remote.url(&created) == self.remote.url(original)
                || self
                    .remote
                    .identity(&repo.repository, false, false, self.scope.clone())?
                    != created
            {
                return Err(Error::Forbidden);
            }
            // Reserve a fresh object store. A stale journal or local object
            // from a previous binding must never enter this publication.
            storage::create_dir(&self.root.join(id))?;
            let target = Binding::open(
                &self.root,
                created,
                self.remote.clone(),
                self.scope.clone(),
                true,
            )?;
            target.live(access)?;
            target.git.check_destination()?;
            if target.git.remote_head()?.is_some() {
                return Err(Error::RevisionConflict);
            }
            return Ok(Arc::new(target));
        }
        Err(Error::RemoteRejected)
    }
}

/// Bound memory and each commit by the normal publication budget. Git::prepare
/// admits the actual staged blobs, tree, single parent and message of every
/// commit before it can be the parent of another batch.
struct Batch<'a> {
    git: &'a Git,
    tip: Option<String>,
    edits: Vec<Edit>,
    bytes: usize,
}

impl<'a> Batch<'a> {
    fn new(git: &'a Git) -> Self {
        let mut edits = templates::seed();
        edits.retain(|e| e.path != "index.md");
        let bytes = edits
            .iter()
            .filter_map(|e| e.text.as_ref())
            .map(String::len)
            .sum();
        Self {
            git,
            tip: None,
            edits,
            bytes,
        }
    }

    fn add(&mut self, path: String, text: String) -> Result<()> {
        if self.bytes + text.len() > firewall::BATCH_LIMIT {
            self.flush()?;
        }
        self.bytes += text.len();
        self.edits.push(Edit {
            path,
            text: Some(text),
            resolved: None,
        });
        Ok(())
    }

    fn flush(&mut self) -> Result<()> {
        let base = self.tip.as_deref();
        let Prepared::Commit(oid) = self.git.prepare(
            base,
            base,
            &self.edits,
            None,
            "Organize knowledge documents",
        )?
        else {
            return Err(Error::RevisionConflict);
        };
        self.tip = Some(oid);
        self.edits.clear();
        self.bytes = 0;
        Ok(())
    }

    fn finish(mut self) -> Result<String> {
        self.flush()?;
        self.tip.ok_or(Error::RevisionConflict)
    }
}
