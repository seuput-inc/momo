//! This computer's memory server as the sync reads and writes it: the core's own client (`aimemory`), one request per
//! question as main's `AiMemoryClient` asked it (the token is read again for each), the durable pages by key, how
//! this server names each repository's project, and a conclusion stream read from a cursor.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use serde_json::Number;

use super::wire::{Copy, PageWire, Source, is_durable_path, page_key};
use crate::aimemory::client::{CODE_NOT_FOUND, Client, Server, ambiguous_project};
use crate::aimemory::ops::{
    ConclusionInput, Conclusions, CopyInput, PageAt, PageRef, Project, ProjectRef, Repository,
};
use crate::server::Fault;

#[derive(Clone)]
pub struct Store {
    server: Arc<Server>,
}

impl Store {
    pub fn new(server: Server) -> Store {
        Store {
            server: Arc::new(server),
        }
    }

    fn client(&self) -> Arc<Client> {
        Client::new(Server::clone(&self.server))
    }

    pub async fn projects(&self) -> Result<Vec<Project>, Fault> {
        self.client().projects().await
    }

    pub async fn name_status(&self, project: &ProjectRef) -> Result<String, Fault> {
        self.client().name_status(project).await
    }

    /// Every latest page, expired ones too: a retired page must cross as retired, never be missed and re-created.
    pub async fn all_pages(&self, project: &ProjectRef) -> Result<Vec<PageRef>, Fault> {
        self.client().all_pages(project).await
    }

    pub async fn page_copy(&self, at: &PageAt) -> Result<Copy, Fault> {
        Ok(Copy::of(self.client().page_copy(at).await?))
    }

    /// Only over the version `expected` (a `page_copy` id) or, with none, only where nothing is; false: it moved on.
    pub async fn write_page_copy(
        &self,
        page: &PageWire,
        origin: Option<&str>,
        expected: Option<&str>,
    ) -> Result<bool, Fault> {
        let copy = CopyInput {
            title: page.title.clone(),
            kind: page.kind.clone(),
            tier: page.tier.clone(),
            body: page.body.clone(),
            tags: page.tags.clone(),
            pinned: page.pinned,
            metadata: page.metadata.to_map(),
            expires_at: page.expires_at.clone(),
            repository: page.repository(),
        };
        self.client()
            .write_page_copy(
                &at(&page.workspace, &page.project, &page.path),
                &copy,
                origin,
                expected,
            )
            .await
    }

    pub async fn conclusions(
        &self,
        source: Source,
        after: u64,
        limit: u64,
    ) -> Result<Conclusions, Fault> {
        self.client()
            .conclusions(source.name(), &Number::from(after), &Number::from(limit))
            .await
    }

    /// Insert-if-absent under `origin`, a status per item in order.
    pub async fn write_conclusions(
        &self,
        project: &ProjectRef,
        origin: &str,
        items: &[ConclusionInput],
        repository: Option<&Repository>,
    ) -> Result<Vec<String>, Fault> {
        self.client()
            .write_conclusions(project, origin, items, repository)
            .await
    }
}

pub fn project_key(workspace: &str, project: &str) -> String {
    format!("{workspace}\u{0}{project}")
}

/// Extracts `project_key(workspace, project)` from a `page_key(workspace, project, path)`.
pub fn project_key_of_page_key(key: &str) -> Option<String> {
    let mut parts = key.splitn(3, '\u{0}');
    let workspace = parts.next()?;
    let project = parts.next()?;
    let _path = parts.next()?;
    Some(project_key(workspace, project))
}

/// Matches `ai_memory_core::repository_identity::project_name_from`: invalid characters become `-`, runs collapse,
/// ends are trimmed, empty becomes `"repository"`.
fn project_name_from(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for c in raw.chars() {
        let keep = c.is_alphanumeric() || matches!(c, '-' | '_' | '.');
        let c = if keep { c } else { '-' };
        if !(c == '-' && out.ends_with('-')) {
            out.push(c);
        }
    }
    let out = out.trim_matches('-').to_owned();
    if out.is_empty() {
        "repository".to_owned()
    } else {
        out
    }
}

/// Derives `(canonical_name, legacy_name)` for a `git_remote` identity (`github.com/org/api` -> `org-api`, `api`),
/// matching `ai_memory_core::repository_identity::{path_style_name, legacy_basename_name}`.
fn git_remote_keys(identity: &str) -> (Option<String>, Option<String>) {
    let mut segments = identity.split('/').filter(|segment| !segment.is_empty());
    let _host = segments.next();
    let rest: Vec<&str> = segments.collect();
    let canonical = (!rest.is_empty()).then(|| project_name_from(&rest.join("-")));
    let legacy = rest.last().map(|segment| project_name_from(segment));
    (canonical, legacy)
}

pub fn at(workspace: &str, project: &str, path: &str) -> PageAt {
    PageAt {
        project: ProjectRef {
            workspace: workspace.to_owned(),
            project: project.to_owned(),
        },
        path: path.to_owned(),
    }
}

/// A seq, next or last the server wrote, as a position.
pub fn position(number: &Number) -> u64 {
    number.as_u64().unwrap_or_else(|| {
        number
            .as_f64()
            .filter(|n| *n >= 0.0)
            .map_or(0, |n| n as u64)
    })
}

/// One durable page of this server.
pub struct Entry {
    pub key: String,
    pub at_ref: PageAt,
    /// The page's `updated_at` on this server ("" when it reports none).
    pub at: String,
}

/// A project the server refused to read because its name is ambiguous (e.g. a captured project colliding with
/// another project's canonical or legacy key).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkippedProject {
    pub workspace: String,
    pub project: String,
    pub error: String,
}

/// This server's durable pages, in the order the server listed them, by key.
#[derive(Default)]
pub struct Index {
    pub entries: Vec<Entry>,
    pub skipped: Vec<SkippedProject>,
    by_key: HashMap<String, usize>,
}

impl Index {
    pub async fn read(store: &Store) -> Result<Index, Fault> {
        let mut index = Index::default();
        for project in store.projects().await? {
            let at_project = ProjectRef {
                workspace: project.workspace.clone(),
                project: project.project.clone(),
            };
            let pages = match store.all_pages(&at_project).await {
                Ok(pages) => pages,
                Err(fault) if ambiguous_project(&fault) => {
                    index.skipped.push(SkippedProject {
                        workspace: at_project.workspace,
                        project: at_project.project,
                        error: fault.message,
                    });
                    continue;
                }
                Err(fault) => return Err(fault),
            };
            for page in pages {
                if !is_durable_path(&page.path) {
                    continue;
                }
                let key = page_key(&page.workspace, &page.project, &page.path);
                let entry = Entry {
                    key: key.clone(),
                    at_ref: at(&page.workspace, &page.project, &page.path),
                    at: page.updated_at.clone().unwrap_or_default(),
                };
                match index.by_key.get(&key) {
                    Some(&at) => index.entries[at] = entry,
                    None => {
                        index.by_key.insert(key, index.entries.len());
                        index.entries.push(entry);
                    }
                }
            }
        }
        Ok(index)
    }

    pub fn get(&self, key: &str) -> Option<&Entry> {
        self.by_key.get(key).map(|&at| &self.entries[at])
    }

    pub fn has(&self, key: &str) -> bool {
        self.by_key.contains_key(key)
    }
}

/// How this server names each repository's project. Two computers may name one repository differently (the paired
/// Windows host's path-style `momo`, this Mac's `momo`); a page or a conclusion carries its project's
/// repository identity and is filed under this computer's project for that repository. Without an identity on the
/// item, or a project here that holds it, the name stands, as before identities crossed.
#[derive(Default)]
pub struct ProjectNames {
    repository_of: HashMap<String, Repository>,
    name_of: HashMap<String, String>,
    /// Project keys (`workspace\0name`) claimed by a listed repository-backed project via its stored name, canonical
    /// key, or legacy basename key. Identity-less bare-name items must never route into these.
    repository_claimed_names: HashSet<String>,
    /// Project keys (`workspace\0name`) matched by more than one listed project via exact name, canonical key, or
    /// legacy basename key.
    catalog_ambiguous: HashSet<String>,
    /// Listed identity-less non-reserved projects, probed via `/admin/project-coordinate` when needed to catch
    /// collisions hidden from `/api/v1/projects` (e.g. restricted projects).
    unclaimed: Vec<ProjectRef>,
}

/// The place an item names: its workspace, project and repository identity.
pub trait Located {
    fn workspace(&self) -> &str;
    fn project(&self) -> &str;
    fn identity(&self) -> Option<&str>;
    fn set_project(&mut self, project: String);
}

impl ProjectNames {
    pub async fn read(store: &Store) -> Result<ProjectNames, Fault> {
        let mut names = ProjectNames::default();
        names.refresh(store).await?;
        Ok(names)
    }

    /// Read the server's projects again (a write may just have made a repository's project).
    pub async fn refresh(&mut self, store: &Store) -> Result<(), Fault> {
        self.repository_of.clear();
        self.name_of.clear();
        self.repository_claimed_names.clear();
        self.catalog_ambiguous.clear();
        self.unclaimed.clear();
        let mut key_counts: HashMap<String, usize> = HashMap::new();
        for project in store.projects().await? {
            let mut candidate_names: HashSet<String> = HashSet::new();
            candidate_names.insert(project.project.clone());
            let identity = project.identity.filter(|identity| !identity.is_empty());
            if let Some(identity) = identity {
                let source = project.identity_source.unwrap_or_default();
                let stored_key = project_key(&project.workspace, &project.project);
                self.repository_claimed_names.insert(stored_key.clone());
                if source == "git_remote" || (source.is_empty() && identity.contains('/')) {
                    let (canonical, legacy) = git_remote_keys(&identity);
                    if let Some(canonical) = canonical {
                        self.repository_claimed_names
                            .insert(project_key(&project.workspace, &canonical));
                        candidate_names.insert(canonical);
                    }
                    if let Some(legacy) = legacy {
                        self.repository_claimed_names
                            .insert(project_key(&project.workspace, &legacy));
                        candidate_names.insert(legacy);
                    }
                }
                self.repository_of.insert(
                    stored_key,
                    Repository {
                        identity: identity.clone(),
                        source,
                    },
                );
                self.name_of
                    .entry(format!("{}\u{0}{}", project.workspace, identity))
                    .or_insert_with(|| project.project.clone());
            } else if !project.project.starts_with('_') {
                self.unclaimed.push(ProjectRef {
                    workspace: project.workspace.clone(),
                    project: project.project.clone(),
                });
            }
            for candidate in candidate_names {
                *key_counts
                    .entry(project_key(&project.workspace, &candidate))
                    .or_default() += 1;
            }
        }
        self.catalog_ambiguous = key_counts
            .into_iter()
            .filter(|(_, count)| *count > 1)
            .map(|(key, _)| key)
            .collect();
        Ok(())
    }

    /// The repository the project of that name here was claimed by.
    pub fn repository_of(&self, workspace: &str, project: &str) -> Option<&Repository> {
        self.repository_of
            .get(&format!("{workspace}\u{0}{project}"))
    }

    /// Whether `project` in `workspace` is claimed by a local repository-backed project (by its stored name, canonical
    /// key, or legacy basename key).
    pub fn is_claimed_by_repository(&self, workspace: &str, project: &str) -> bool {
        self.repository_claimed_names
            .contains(&project_key(workspace, project))
    }

    /// Whether `project` in `workspace` is matched by more than one listed project (e.g. an identity-less folder
    /// colliding with a repository's canonical or legacy key).
    pub fn is_catalog_ambiguous(&self, workspace: &str, project: &str) -> bool {
        self.catalog_ambiguous
            .contains(&project_key(workspace, project))
    }

    /// The project an item lives in here: this computer's name for its repository's project; none when the item
    /// names a repository and the project here of the same name belongs to another (the same `owner/repo` on another
    /// forge), or when an identity-less bare-name item would resolve into a repository-backed project (via exact name,
    /// canonical key, or legacy basename key). Otherwise an identity-less item keeps its canonical folder name.
    fn local_project(&self, item: &impl Located) -> Option<String> {
        let Some(identity) = item.identity().filter(|identity| !identity.is_empty()) else {
            if self.is_claimed_by_repository(item.workspace(), item.project()) {
                return None;
            }
            return Some(item.project().to_owned());
        };
        if let Some(local) = self
            .name_of
            .get(&format!("{}\u{0}{identity}", item.workspace()))
        {
            return Some(local.clone());
        }
        match self.repository_of(item.workspace(), item.project()) {
            Some(held) if held.identity != identity => None,
            _ => Some(item.project().to_owned()),
        }
    }

    /// The item under this computer's name for its repository's project (`localize`).
    pub fn localize<T: Located>(&self, mut item: T) -> Option<T> {
        let project = self.local_project(&item)?;
        if project != item.project() {
            item.set_project(project);
        }
        Some(item)
    }

    /// Where an item written with its repository lives now. A write that made the repository's project here names it
    /// as this server does (path style: `acme-api`), not as the sender did (`team-notes`), so a repository this
    /// computer did not know is looked up again after the write.
    pub async fn landed<T: Located + Clone>(
        &mut self,
        store: &Store,
        item: &T,
    ) -> Result<T, Fault> {
        let Some(identity) = item.identity().filter(|identity| !identity.is_empty()) else {
            return Ok(item.clone());
        };
        if self
            .name_of
            .contains_key(&format!("{}\u{0}{identity}", item.workspace()))
        {
            return Ok(item.clone());
        }
        self.refresh(store).await?;
        let mut landed = item.clone();
        if let Some(project) = self.local_project(item) {
            landed.set_project(project);
        }
        Ok(landed)
    }
}

/// Detects all ambiguous project keys (`workspace\0project`) on `store` by combining catalog collision detection from
/// `/api/v1/projects` with `/admin/project-coordinate` probing on identity-less projects (gracefully skipping the
/// coordinate probe on older servers that return 404).
pub async fn detect_ambiguous_projects(
    store: &Store,
    names: &ProjectNames,
) -> Result<HashSet<String>, Fault> {
    let mut ambiguous = names.catalog_ambiguous.clone();
    for at_project in &names.unclaimed {
        let pk = project_key(&at_project.workspace, &at_project.project);
        if ambiguous.contains(&pk) {
            continue;
        }
        match store.name_status(at_project).await {
            Ok(status) if status == "ambiguous" => {
                ambiguous.insert(pk);
            }
            Ok(_) => {}
            Err(fault) if fault.code == CODE_NOT_FOUND => break,
            Err(fault) if fault.code == "memory_down" || fault.code == "memory_tls" => {
                return Err(fault);
            }
            Err(_) => {}
        }
    }
    Ok(ambiguous)
}

impl Located for PageWire {
    fn workspace(&self) -> &str {
        &self.workspace
    }
    fn project(&self) -> &str {
        &self.project
    }
    fn identity(&self) -> Option<&str> {
        self.identity.as_deref()
    }
    fn set_project(&mut self, project: String) {
        self.project = project;
    }
}

impl Located for super::wire::ConclusionWire {
    fn workspace(&self) -> &str {
        &self.workspace
    }
    fn project(&self) -> &str {
        &self.project
    }
    fn identity(&self) -> Option<&str> {
        self.identity.as_deref()
    }
    fn set_project(&mut self, project: String) {
        self.project = project;
    }
}

/// A page of a conclusion stream from the cursor `after`, read from the database `known`.
pub struct StreamPage {
    pub page: Conclusions,
    pub after: u64,
}

pub fn cursor_fits(page: &Conclusions, after: u64, known: Option<&str>) -> bool {
    known == Some(page.store.as_str()) && after <= position(&page.last)
}

/// A page of a conclusion stream from the cursor `after`, which was read from the database `known`. Seqs restart in a
/// fresh database (delete all memory) and a restored backup rewinds them, so a cursor is good only for the store it
/// came from and while it is not past the stream's end; otherwise the page is read from 0 (`after: 0`). Offering rows
/// again is safe: a server answers `same` to a conclusion it holds.
pub async fn read_conclusions(
    store: &Store,
    source: Source,
    after: u64,
    known: Option<&str>,
    limit: u64,
) -> Result<StreamPage, Fault> {
    let page = store.conclusions(source, after, limit).await?;
    if after == 0 || cursor_fits(&page, after, known) {
        return Ok(StreamPage { page, after });
    }
    Ok(StreamPage {
        page: store.conclusions(source, 0, limit).await?,
        after: 0,
    })
}
