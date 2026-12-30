//! The local project a checkout belongs to. A cache hit needs neither a git launch nor main's runner environment.

use std::borrow::Borrow;
use std::collections::{HashMap, HashSet, VecDeque};
use std::hash::Hash;
use std::path::Path;
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant};

use futures_util::{StreamExt, stream};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use tokio::sync::{OnceCell, Semaphore};

use super::{
    origin::{Facts, facts},
    run::Git,
};
use crate::clock::now_ms;
use crate::fs::disk::spelled;
use crate::ipc::{Handled, IpcContext};
use crate::run::{Opts, Runner};
use crate::server::{Fault, Registry, Reply, Scope};

#[derive(Clone, Serialize)]
struct Project {
    root: String,
    project: String,
    worktree: Option<Worktree>,
}

#[derive(Clone, Serialize)]
struct Worktree {
    branch: Option<String>,
    folder: String,
}

fn project(f: Facts) -> Option<Project> {
    let separators = ['/', '\\'];
    let common = f.common_dir.trim_end_matches(separators);
    let root = if common.rsplit(separators).next() == Some(".git") {
        common.strip_suffix(".git")?.trim_end_matches(separators)
    } else {
        f.primary.as_deref()?
    };
    let linked = f.git_dir.trim_end_matches(separators) != common;
    project_at(
        root,
        linked.then(|| Worktree {
            branch: f.branch,
            folder: f.toplevel.unwrap_or(f.git_dir),
        }),
    )
}

fn project_at(root: &str, worktree: Option<Worktree>) -> Option<Project> {
    if root.is_empty() {
        return None;
    }
    let name = root
        .rsplit(['/', '\\'])
        .find(|part| !part.is_empty())
        .unwrap_or(root);
    let name = name
        .strip_suffix(".git")
        .filter(|s| !s.is_empty())
        .unwrap_or(name);
    Some(Project {
        project: name.to_owned(),
        root: root.to_owned(),
        worktree,
    })
}

/// What one look-up found, and when it ended.
pub(crate) struct Landed<V> {
    at: u64,
    value: V,
}

/// One look-up of a key, shared by every ask while it runs.
pub(crate) type Flight<V> = Arc<OnceCell<Landed<V>>>;

/// Look-ups by key: one per key however many ask while it runs, its answer kept for `keep(answer)` ms counted from
/// when it ended. A look-up under way never ages out, so one that outlasts its keep (a loaded Windows machine took
/// over 5 s, and every ask after that started three more gits) is joined, never started again beside itself. One
/// dropped or called off before it ended leaves its cell empty: an ask waiting on it, or the next one, looks up at
/// once. Past `cap` keys the oldest that ended (or that nobody runs or waits on any more) goes; a look-up under way
/// never does, so a second ask for its key joins it however full the cache is.
pub(crate) struct Flights<K, V> {
    entries: HashMap<K, Flight<V>>,
    order: VecDeque<K>,
    cap: usize,
    keep: fn(&V) -> u64,
}

impl<K: Clone + Eq + Hash, V> Flights<K, V> {
    pub(crate) fn new(cap: usize, keep: fn(&V) -> u64) -> Self {
        Self {
            entries: HashMap::new(),
            order: VecDeque::new(),
            cap,
            keep,
        }
    }

    /// The flight of `key` to share at `now`: one under way, or one that ended and whose answer is still kept.
    pub(crate) fn fresh<Q>(&self, key: &Q, now: u64) -> Option<Flight<V>>
    where
        K: Borrow<Q>,
        Q: Hash + Eq + ?Sized,
    {
        let flight = self.entries.get(key)?;
        let kept = flight
            .get()
            .is_none_or(|landed| now.saturating_sub(landed.at) < (self.keep)(&landed.value));
        kept.then(|| Arc::clone(flight))
    }

    /// The answer kept for `key` at `now`: none while it is looked up or once its keep ran out.
    pub(crate) fn kept<Q>(&self, key: &Q, now: u64) -> Option<V>
    where
        K: Borrow<Q>,
        Q: Hash + Eq + ?Sized,
        V: Clone,
    {
        let flight = self.fresh(key, now)?;
        flight.get().map(|landed| landed.value.clone())
    }

    /// [`Self::fresh`]'s flight of `key`, else a new one in its place.
    pub(crate) fn start<Q>(&mut self, key: &Q, now: u64) -> Flight<V>
    where
        K: Borrow<Q> + for<'a> From<&'a Q>,
        Q: Hash + Eq + ?Sized,
    {
        if let Some(flight) = self.fresh(key, now) {
            return flight;
        }
        let flight = Arc::new(OnceCell::new());
        if let Some(entry) = self.entries.get_mut(key) {
            *entry = Arc::clone(&flight);
            return flight;
        }
        if self.entries.len() >= self.cap
            && let Some(at) = self.order.iter().position(|key| {
                self.entries
                    .get::<K>(key)
                    .is_none_or(|flight| !under_way(flight))
            })
            && let Some(old) = self.order.remove(at)
        {
            self.entries.remove::<K>(&old);
        }
        let key = K::from(key);
        self.order.push_back(key.clone());
        self.entries.insert(key, Arc::clone(&flight));
        flight
    }

    pub(crate) fn remove<Q>(&mut self, key: &Q)
    where
        K: Borrow<Q>,
        Q: Hash + Eq + ?Sized,
    {
        if self.entries.remove(key).is_some() {
            self.order
                .retain(|entry| <K as Borrow<Q>>::borrow(entry) != key);
        }
    }
}

/// Whether someone runs `flight`'s look-up or waits on it (each holds the flight while it does).
fn under_way<V>(flight: &Flight<V>) -> bool {
    flight.get().is_none() && Arc::strong_count(flight) > 1
}

/// `flight`'s answer: the one it ended with, the look-up under way, else `look_up`'s, ended at `clock()`. A look-up
/// that fails ends nothing.
pub(crate) async fn land<V, Fut>(
    flight: &Flight<V>,
    clock: impl FnOnce() -> u64,
    look_up: impl FnOnce() -> Fut,
) -> Result<&V, Fault>
where
    Fut: Future<Output = Result<V, Fault>>,
{
    let landed = flight
        .get_or_try_init(|| async move {
            let value = look_up().await?;
            Ok::<_, Fault>(Landed { at: clock(), value })
        })
        .await?;
    Ok(&landed.value)
}

/// How many folders git is asked about at once, whoever asks: the sidebar's ask for up to 200 folders started them
/// all together.
const LOOKUPS: usize = 8;

/// A project found is kept 30 s from when its look-up ended, an unknown one 5 s.
fn keep(origin: &Option<Project>) -> u64 {
    if origin.is_some() { 30_000 } else { 5_000 }
}

struct Origins {
    flights: Mutex<Flights<Arc<str>, Option<Project>>>,
    turns: Semaphore,
}

impl Default for Origins {
    fn default() -> Self {
        Self {
            flights: Mutex::new(Flights::new(500, keep)),
            turns: Semaphore::new(LOOKUPS),
        }
    }
}

impl Origins {
    /// `cwd`'s project at `now`: the answer kept, the look-up under way, else `look_up`'s once one of the `LOOKUPS`
    /// turns is free, ended at `clock()`.
    async fn origin<Fut>(
        &self,
        cwd: &str,
        now: u64,
        clock: impl FnOnce() -> u64,
        look_up: impl FnOnce() -> Fut,
    ) -> Result<Option<Project>, Fault>
    where
        Fut: Future<Output = Result<Option<Project>, Fault>>,
    {
        let flight = self.flights.lock().unwrap().start(cwd, now);
        let origin = land(&flight, clock, move || async move {
            let _turn = self.turns.acquire().await;
            look_up().await
        })
        .await?;
        Ok(origin.clone())
    }
}

static ORIGINS: LazyLock<Origins> = LazyLock::new(Origins::default);

/// The project `cwd` belongs to, from git (none without one). A look-up whose request was called off ends nothing,
/// so an ask still waiting on it looks up again rather than share an answer git never gave.
async fn look_up(cwd: &str, git: Option<Runner>, scope: Scope) -> Result<Option<Project>, Fault> {
    let facts = match git {
        Some(runner) => facts(&Git::new(runner, scope.clone()), cwd, 10_000).await,
        None => None,
    };
    if scope.cancelled() {
        return Err(Fault::cancelled());
    }
    let Some(mut origin) = facts.and_then(project) else {
        return Ok(None);
    };
    if let Ok(root) = tokio::fs::canonicalize(&origin.root).await {
        origin.root = spelled(&root);
    }
    Ok(Some(origin))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Params {
    cwd: String,
    now: Option<u64>,
    git: Option<Runner>,
}

async fn answer(params: Params, fetch: bool, scope: Scope) -> Result<Reply, Fault> {
    let Params {
        cwd,
        now: pinned,
        git,
    } = params;
    if tokio::fs::metadata(&cwd).await.is_err() {
        ORIGINS.flights.lock().unwrap().remove(cwd.as_str());
        return Reply::json(&());
    }
    let now = pinned.unwrap_or_else(now_ms);
    if !fetch {
        let kept = ORIGINS.flights.lock().unwrap().kept(cwd.as_str(), now);
        return match kept {
            Some(origin) => Reply::json(&origin),
            None => Reply::json(&"needsGit"),
        };
    }
    let clock = move || pinned.unwrap_or_else(now_ms);
    let origin = ORIGINS
        .origin(&cwd, now, clock, || look_up(&cwd, git, scope))
        .await?;
    Reply::json(&origin)
}

pub(super) fn register(registry: &mut Registry) {
    registry.add("git.cachedProjectOrigin", |call| {
        Box::pin(async move { answer(call.params()?, false, call.scope).await })
    });
    registry.add("git.projectOrigin", |call| {
        Box::pin(async move { answer(call.params()?, true, call.scope).await })
    });
}

fn worktree_kind_of(branch: Option<&str>) -> &'static str {
    match branch {
        Some(b) if super::agent_branch(b) => "agent",
        _ => "other",
    }
}

fn path_base_name(file: &str) -> &str {
    file.rsplit(['/', '\\'])
        .find(|part| !part.is_empty())
        .unwrap_or(file)
}

/// `<name>` of an older Momo's worktree folder `gui-<name>-<hash7>`.
fn legacy_worktree_name(folder: &str) -> Option<&str> {
    let rest = path_base_name(folder).strip_prefix("gui-")?;
    let (slug, hash) = rest.rsplit_once('-')?;
    (!slug.is_empty()
        && hash.len() == 7
        && hash
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)))
    .then_some(slug)
}

fn worktree_folder_slug(folder: &str) -> String {
    legacy_worktree_name(folder)
        .unwrap_or_else(|| path_base_name(folder))
        .to_owned()
}

/// Whether a folder is named like a checkout Momo made, `…/momo/workspaces/<repo>/<name>` or an older
/// `gui-<name>-<hash7>` (`isMomoWorktreeFolder`, `src/shared/project-origin.ts`, whose cases the test shares): one that
/// is gone was a worktree, never a project. A paired computer's folder too, so only the name can say.
pub fn is_momo_worktree_folder(folder: &str) -> bool {
    if legacy_worktree_name(folder).is_some() {
        return true;
    }
    let windows = folder.contains('\\') || folder.as_bytes().get(1) == Some(&b':');
    let mut parts = folder
        .strip_suffix(['/', '\\'])
        .unwrap_or(folder)
        .rsplit(['/', '\\']);
    let (name, repo) = (parts.next(), parts.next());
    let is = |part: Option<&str>, wanted: &str| {
        part.is_some_and(|part| part == wanted || windows && part.eq_ignore_ascii_case(wanted))
    };
    name.is_some_and(|part| !part.is_empty())
        && repo.is_some_and(|part| !part.is_empty())
        && is(parts.next(), "workspaces")
        && is(parts.next(), "momo")
        && parts.next().is_some()
}

fn project_origin_value(origin: &Project) -> Value {
    json!({
        "project": origin.project,
        "root": origin.root,
        "worktree": origin.worktree.as_ref().map(|tree| json!({
            "branch": tree.branch,
            "kind": worktree_kind_of(tree.branch.as_deref()),
            "slug": worktree_folder_slug(&tree.folder),
        })),
    })
}

fn find_git_bin(path_env: &str) -> Option<String> {
    let names: &[&str] = if cfg!(windows) {
        &["git.exe", "git"]
    } else {
        &["git"]
    };
    for dir in std::env::split_paths(path_env) {
        if dir.as_os_str().is_empty() {
            continue;
        }
        for name in names {
            let candidate = dir.join(name);
            if candidate.is_file() {
                return Some(candidate.to_string_lossy().into_owned());
            }
        }
    }
    #[cfg(target_os = "macos")]
    for extra in ["/opt/homebrew/bin/git", "/usr/local/bin/git"] {
        if Path::new(extra).is_file() {
            return Some(extra.to_owned());
        }
    }
    None
}

/// How long a git found along a PATH is trusted: every request of the GUI asks for one, and the walk is a file check
/// per PATH folder (a network folder on Windows can take seconds).
const GIT_BIN_KEPT: Duration = Duration::from_secs(30);
/// How long "no git on this PATH" is trusted: a git installed meanwhile is found soon.
const NO_GIT_KEPT: Duration = Duration::from_secs(5);

/// The last PATH walked, when, and the git found along it.
type GitBin = Option<(String, Instant, Option<String>)>;

static GIT_BIN: Mutex<GitBin> = Mutex::new(None);

/// The git `cache` holds for `path_env` while it is fresh at `now` (`Some(None)`: none is there).
fn kept_git_bin(cache: &GitBin, path_env: &str, now: Instant) -> Option<Option<String>> {
    let (path, at, bin) = cache.as_ref()?;
    let kept = if bin.is_some() {
        GIT_BIN_KEPT
    } else {
        NO_GIT_KEPT
    };
    (path == path_env && now.saturating_duration_since(*at) < kept).then(|| bin.clone())
}

/// What `cache` holds for `path_env` while it is fresh, else `walk`'s answer, kept from `now`. A walk that began
/// before the one `cache` holds never replaces it: a slow walk of an older PATH (or of a PATH since changed back) is
/// not the newest word.
fn look_up_git_bin(
    cache: &Mutex<GitBin>,
    path_env: &str,
    now: Instant,
    walk: impl FnOnce(&str) -> Option<String>,
) -> Option<String> {
    if let Some(bin) = kept_git_bin(&cache.lock().unwrap(), path_env, now) {
        return bin;
    }
    let bin = walk(path_env);
    let mut cache = cache.lock().unwrap();
    if cache.as_ref().is_none_or(|(_, at, _)| *at <= now) {
        *cache = Some((path_env.to_owned(), now, bin.clone()));
    }
    bin
}

/// One PATH walk at a time: the callers that come while it runs take what it found.
static GIT_BIN_WALK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// The git along `path_env` (`find_git_bin`), walked again only once the PATH changed or what was found aged, and then
/// once on the blocking pool however many ask meanwhile.
async fn git_bin(path_env: String) -> Option<String> {
    if let Some(bin) = kept_git_bin(&GIT_BIN.lock().unwrap(), &path_env, Instant::now()) {
        return bin;
    }
    let _walk = GIT_BIN_WALK.lock().await;
    let now = Instant::now();
    tokio::task::spawn_blocking(move || look_up_git_bin(&GIT_BIN, &path_env, now, find_git_bin))
        .await
        .ok()
        .flatten()
}

/// A git with the core's spawn environment (`run::spawn_env_base`: the `tools` hub's login-shell environment, the
/// ambient repository selectors dropped) and main's git rules; none when git is not found on its PATH.
pub async fn default_git_runner() -> Option<Runner> {
    let mut env = crate::run::spawn_env_base().await;
    let path_env = env
        .get("PATH")
        .or_else(|| env.get("Path"))
        .cloned()
        .unwrap_or_else(|| std::env::var("PATH").unwrap_or_default());
    let bin = git_bin(path_env).await?;
    env.insert("GIT_OPTIONAL_LOCKS".into(), "0".into());
    env.insert("GIT_TERMINAL_PROMPT".into(), "0".into());
    env.insert("GCM_INTERACTIVE".into(), "never".into());
    env.insert("GIT_PAGER".into(), "cat".into());
    env.insert("LC_ALL".into(), "C".into());
    Some(Runner {
        bin,
        args: vec![
            "-c".into(),
            "core.quotepath=false".into(),
            "-c".into(),
            "color.ui=false".into(),
        ],
        env,
        timeout_ms: 60_000,
        max_bytes: 8 * 1024 * 1024,
        ..Default::default()
    })
}

/// `cwd` made absolute against this process's folder.
fn absolute(cwd: &str) -> Option<String> {
    if Path::new(cwd).is_absolute() {
        return Some(cwd.to_owned());
    }
    let dir = std::env::current_dir().ok()?;
    Some(dir.join(cwd).to_string_lossy().into_owned())
}

/// The sidebar refreshes hundreds of linked folders together. A folder's .git file only selects
/// the batch. Git must also name that exact checkout and its branch. Detached, unborn, relocated
/// and unrecognised checkouts still take the ordinary origin read.
type Checkouts = HashMap<String, String>;
type Batch = Mutex<HashMap<String, Arc<OnceCell<Option<Checkouts>>>>>;

async fn checked_out(cwd: &str, runner: Runner) -> Option<Checkouts> {
    let git = Git::new(runner, Scope::detached());
    // Loose shortening matches origin::read, even for a branch that shares its name with a tag.
    let output = git
        .run(
            cwd,
            &[
                "-c",
                "core.warnAmbiguousRefs=false",
                "for-each-ref",
                "--format=%(refname:short)%00%(worktreepath)%00",
                "refs/heads",
            ],
            Opts {
                timeout_ms: Some(10_000),
                ..Opts::default()
            },
        )
        .await
        .ok()?;
    if output.code != 0 || output.truncated {
        return None;
    }
    let printed = std::str::from_utf8(&output.stdout).ok()?;
    let mut fields = printed.split_terminator('\0');
    let mut found = HashMap::new();
    while let Some(branch) = fields.next() {
        let branch = branch.trim_start_matches(['\r', '\n']);
        if branch.is_empty() {
            break;
        }
        let folder = fields.next()?;
        if !folder.is_empty() {
            found.insert(super::read::native(folder), branch.to_owned());
        }
    }
    Some(found)
}

async fn linked_project(batch: &Batch, cwd: &str, runner: &Runner) -> Option<Project> {
    let folder = std::path::PathBuf::from(cwd);
    let (root, folder) = super::read::blocking(move || {
        let root = crate::fs::linked_root(&folder)?;
        Some((root, spelled(&std::fs::canonicalize(folder).ok()?)))
    })
    .await
    .ok()??;
    let listing = batch
        .lock()
        .unwrap()
        .entry(root.clone())
        .or_default()
        .clone();
    let checkouts = listing
        .get_or_init(|| checked_out(cwd, runner.clone()))
        .await
        .as_ref()?;
    let branch = checkouts.get(&folder)?.clone();
    project_at(
        &root,
        Some(Worktree {
            branch: Some(branch),
            folder,
        }),
    )
}

async fn resolve_one_origin(
    cwd: &str,
    now: u64,
    runner: Option<&Runner>,
    batch: &Batch,
) -> Option<Value> {
    if cwd.is_empty() {
        return None;
    }
    let abs = absolute(cwd)?;
    if tokio::fs::metadata(&abs).await.is_err() {
        ORIGINS.flights.lock().unwrap().remove(abs.as_str());
        return None;
    }
    let origin = ORIGINS
        .origin(&abs, now, now_ms, || async {
            if let Some(runner) = runner
                && let Some(project) = linked_project(batch, &abs, runner).await
            {
                return Ok(Some(project));
            }
            look_up(&abs, runner.cloned(), Scope::detached()).await
        })
        .await
        .ok()??;
    Some(project_origin_value(&origin))
}

/// Direct core IPC `project-origin:get`: resolves up to 200 unique folder paths to their git `ProjectOrigin` (or null).
pub fn ipc_project_origin_get(_ctx: IpcContext, args: Vec<Value>) -> Handled {
    Box::pin(async move {
        let mut seen = HashSet::new();
        let mut folders = Vec::new();
        if let Some(items) = args.first().and_then(Value::as_array) {
            for item in items {
                if let Some(cwd) = item.as_str()
                    && !cwd.is_empty()
                    && seen.insert(cwd.to_owned())
                {
                    folders.push(cwd.to_owned());
                    if folders.len() >= 200 {
                        break;
                    }
                }
            }
        }
        Ok(Some(Value::Object(project_origins(folders).await)))
    })
}

/// Each folder's git `ProjectOrigin` (or null), from the cache the sidebar's `project-origin:get` fills: a fresh
/// entry needs no git launch. Shared by that IPC and the agent tools' worktree listing. The folders are read a few at
/// a time (`LOOKUPS`).
pub async fn project_origins(folders: Vec<String>) -> Map<String, Value> {
    if folders.is_empty() {
        return Map::new();
    }
    let now = now_ms();
    let needs_git = {
        let flights = ORIGINS.flights.lock().unwrap();
        folders.iter().any(|cwd| {
            let abs = absolute(cwd).unwrap_or_else(|| cwd.clone());
            flights.kept(abs.as_str(), now).is_none()
        })
    };
    let runner = if needs_git {
        default_git_runner().await
    } else {
        None
    };
    resolve_origins(folders, now, runner.as_ref()).await
}

async fn resolve_origins(
    folders: Vec<String>,
    now: u64,
    runner: Option<&Runner>,
) -> Map<String, Value> {
    let batch = Batch::default();
    let resolved: Vec<_> = stream::iter(folders.iter().cloned())
        .map(|cwd| {
            let batch = &batch;
            async move { resolve_one_origin(&cwd, now, runner, batch).await }
        })
        .buffered(LOOKUPS)
        .collect()
        .await;
    let mut out = Map::with_capacity(folders.len());
    for (cwd, origin) in folders.into_iter().zip(resolved) {
        out.insert(cwd, origin.unwrap_or(Value::Null));
    }
    out
}

#[cfg(test)]
mod tests {
    use std::pin::{Pin, pin};
    use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
    use std::task::{Context, Waker};

    use super::*;
    use serde_json::json;

    #[test]
    fn project_from_checkout_facts() {
        for (common, own, primary, expected) in [
            (
                "/main/.git/",
                "/main/.git",
                None,
                json!({"project":"main","root":"/main","worktree":null}),
            ),
            (
                r"C:\w\p.git",
                r"C:\w\p.git",
                Some(r"C:\w\p.git"),
                json!({"project":"p","root":r"C:\w\p.git","worktree":null}),
            ),
            (
                "/a/.git",
                "/A/.git",
                None,
                json!({"project":"a","root":"/a","worktree":{"branch":null,"folder":"/A/.git"}}),
            ),
            ("/.git", "/.git", None, json!(null)),
            ("/store", "/store", None, json!(null)),
        ] {
            let facts = Facts {
                common_dir: common.into(),
                git_dir: own.into(),
                branch: None,
                toplevel: None,
                primary: primary.map(str::to_owned),
                listing_failure: None,
                commit: None,
            };
            assert_eq!(serde_json::to_value(project(facts)).unwrap(), expected);
        }
    }

    /// Every GUI git request asks for a git: the PATH is walked once while what was found holds, and again for another
    /// PATH, once a found git is 30 s old, or once "none" is 5 s old.
    #[test]
    fn walks_a_path_for_git_once_while_what_it_found_holds() {
        let cache = Mutex::new(None);
        let walks = std::cell::Cell::new(0);
        let walk = |found: Option<&'static str>| {
            let walks = &walks;
            move |_: &str| {
                walks.set(walks.get() + 1);
                found.map(str::to_owned)
            }
        };
        let at = Instant::now();
        let secs = |n: u64| at + Duration::from_secs(n);
        let git = Some("/a/git".to_owned());
        assert_eq!(look_up_git_bin(&cache, "/a", at, walk(Some("/a/git"))), git);
        for later in [1, 10, 29] {
            assert_eq!(look_up_git_bin(&cache, "/a", secs(later), walk(None)), git);
        }
        assert_eq!(walks.get(), 1, "a kept git walked the PATH again");
        assert_eq!(look_up_git_bin(&cache, "/b", secs(29), walk(None)), None);
        assert_eq!(
            look_up_git_bin(&cache, "/b", secs(33), walk(Some("/b/git"))),
            None
        );
        assert_eq!(walks.get(), 2);
        let found = look_up_git_bin(&cache, "/b", secs(34), walk(Some("/b/git")));
        assert_eq!(found.as_deref(), Some("/b/git"));
        assert_eq!(look_up_git_bin(&cache, "/b", secs(64), walk(None)), None);
        assert_eq!(walks.get(), 4);
    }

    /// Two walks of an aged PATH that ran at once: the one that began later is kept, also when the earlier one ends
    /// last.
    #[test]
    fn a_walk_that_began_earlier_never_replaces_a_later_one() {
        let cache = Mutex::new(None);
        let older = Instant::now();
        let newer = older + Duration::from_secs(1);
        let (walking, under_way) = std::sync::mpsc::channel::<()>();
        let (go, wait) = std::sync::mpsc::channel::<()>();
        std::thread::scope(|threads| {
            let slow = threads.spawn(|| {
                look_up_git_bin(&cache, "/a", older, move |_| {
                    walking.send(()).unwrap();
                    wait.recv().unwrap();
                    Some("/old/git".to_owned())
                })
            });
            under_way.recv().unwrap();
            let found = look_up_git_bin(&cache, "/a", newer, |_| Some("/new/git".to_owned()));
            assert_eq!(found.as_deref(), Some("/new/git"));
            go.send(()).unwrap();
            assert_eq!(slow.join().unwrap().as_deref(), Some("/old/git"));
        });
        assert_eq!(
            kept_git_bin(&cache.lock().unwrap(), "/a", newer),
            Some(Some("/new/git".to_owned())),
            "an older walk replaced a newer one"
        );
    }

    fn named(name: &str) -> Option<Project> {
        Some(Project {
            root: format!("/{name}"),
            project: name.to_owned(),
            worktree: None,
        })
    }

    fn name(origin: Result<Option<Project>, Fault>) -> Option<String> {
        origin.unwrap().map(|origin| origin.project)
    }

    /// Polls `ask` once: whether it still waits.
    fn waiting<F: Future>(ask: Pin<&mut F>) -> bool {
        ask.poll(&mut Context::from_waker(Waker::noop()))
            .is_pending()
    }

    /// A look-up that outlasts any keep (a loaded Windows machine) is joined by every ask that comes meanwhile, never
    /// started again beside itself.
    #[test]
    fn a_look_up_under_way_is_joined_however_long_it_takes() {
        let mut cache = Flights::<Arc<str>, _>::new(500, keep);
        let flight = cache.start("repo", 0);
        for later in [4_999, 5_000, 6_000, 60_000] {
            assert!(
                Arc::ptr_eq(&flight, &cache.start("repo", later)),
                "a look-up under way at {later} ms was started again"
            );
        }
    }

    /// A full cache never drops a look-up under way, so a second ask for its key joins it; an answer that ended (or a
    /// look-up nobody runs or waits on any more) makes room, the oldest first.
    #[test]
    fn a_full_cache_keeps_its_look_ups_under_way() {
        let mut cache = Flights::<Arc<str>, _>::new(2, keep);
        let a = cache.start("a", 0);
        let b = cache.start("b", 0);
        let c = cache.start("c", 0);
        for (key, flight) in [("a", &a), ("b", &b), ("c", &c)] {
            assert!(
                Arc::ptr_eq(flight, &cache.start(key, 1)),
                "a look-up of {key} under way was started again"
            );
        }
        assert!(b.set(Landed { at: 1, value: None }).is_ok());
        let d = cache.start("d", 1);
        assert!(!Arc::ptr_eq(&b, &cache.start("b", 1)), "b's answer stayed");
        for (key, flight) in [("a", &a), ("c", &c), ("d", &d)] {
            assert!(
                Arc::ptr_eq(flight, &cache.start(key, 1)),
                "{key} was dropped"
            );
        }
    }

    /// Kept from when the look-up ended, not from when it began: a project found 30 s, an unknown one 5 s.
    #[test]
    fn answers_are_kept_from_when_their_look_up_ended() {
        for (origin, kept) in [(named("p"), 30_000), (None, 5_000)] {
            let mut cache = Flights::<Arc<str>, _>::new(500, keep);
            let flight = cache.start("repo", 0);
            assert!(
                flight
                    .set(Landed {
                        at: 60_000,
                        value: origin
                    })
                    .is_ok()
            );
            assert!(Arc::ptr_eq(
                &flight,
                &cache.start("repo", 60_000 + kept - 1)
            ));
            assert!(!Arc::ptr_eq(&flight, &cache.start("repo", 60_000 + kept)));
        }
    }

    /// Asks that come 6 s and 60 s after a look-up began, while it still runs, take its answer: one look-up, kept
    /// from when it ended.
    #[tokio::test]
    async fn asks_during_a_slow_look_up_share_it() {
        let origins = Origins::default();
        let looked = AtomicUsize::new(0);
        let gate = tokio::sync::Notify::new();
        let slow = || async {
            looked.fetch_add(1, SeqCst);
            gate.notified().await;
            Ok(named("p"))
        };
        let again = || async {
            looked.fetch_add(1, SeqCst);
            Ok(None)
        };
        let mut first = pin!(origins.origin("repo", 0, || 60_000, slow));
        assert!(waiting(first.as_mut()));
        let mut during = pin!(origins.origin("repo", 6_000, || 0, again));
        assert!(waiting(during.as_mut()));
        let mut late = pin!(origins.origin("repo", 60_000, || 0, again));
        assert!(waiting(late.as_mut()));
        assert_eq!(looked.load(SeqCst), 1);
        gate.notify_one();
        assert_eq!(name(first.await).as_deref(), Some("p"));
        assert_eq!(name(during.await).as_deref(), Some("p"));
        assert_eq!(name(late.await).as_deref(), Some("p"));
        let kept = origins.origin("repo", 89_999, || 0, again).await;
        assert_eq!(name(kept).as_deref(), Some("p"));
        assert_eq!(looked.load(SeqCst), 1);
        assert_eq!(
            name(origins.origin("repo", 90_000, || 0, again).await),
            None
        );
        assert_eq!(looked.load(SeqCst), 2);
    }

    /// A look-up dropped, or whose request was called off, before it ended leaves nothing behind: the ask waiting on
    /// it, or the next one, looks up at once.
    #[tokio::test]
    async fn a_look_up_dropped_or_called_off_is_taken_over_at_once() {
        let origins = Origins::default();
        let looked = AtomicUsize::new(0);
        let hangs = || async {
            looked.fetch_add(1, SeqCst);
            std::future::pending().await
        };
        let quick = || async {
            looked.fetch_add(1, SeqCst);
            Ok(named("p"))
        };
        let mut first = Box::pin(origins.origin("repo", 0, || 0, hangs));
        assert!(waiting(first.as_mut()));
        let mut waiter = pin!(origins.origin("repo", 1, || 1, quick));
        assert!(waiting(waiter.as_mut()));
        drop(first);
        assert_eq!(name(waiter.await).as_deref(), Some("p"));
        assert_eq!(looked.load(SeqCst), 2);

        let called_off = || async {
            looked.fetch_add(1, SeqCst);
            Err(Fault::cancelled())
        };
        assert!(origins.origin("other", 0, || 0, called_off).await.is_err());
        assert_eq!(
            name(origins.origin("other", 0, || 0, quick).await).as_deref(),
            Some("p")
        );
        assert_eq!(looked.load(SeqCst), 4);
    }

    /// However many folders are asked about at once, git reads `LOOKUPS` of them at a time.
    #[tokio::test]
    async fn looks_up_a_few_folders_at_a_time() {
        let origins = Origins::default();
        let (running, most) = (AtomicUsize::new(0), AtomicUsize::new(0));
        let asks = (0..3 * LOOKUPS).map(|n| {
            let (origins, running, most) = (&origins, &running, &most);
            async move {
                let look_up = || async {
                    most.fetch_max(running.fetch_add(1, SeqCst) + 1, SeqCst);
                    tokio::task::yield_now().await;
                    running.fetch_sub(1, SeqCst);
                    Ok(None)
                };
                origins.origin(&format!("repo-{n}"), 0, || 0, look_up).await
            }
        });
        let answers = futures_util::future::join_all(asks).await;
        assert!(answers.iter().all(|answer| matches!(answer, Ok(None))));
        assert_eq!(most.load(SeqCst), LOOKUPS);
    }

    #[tokio::test]
    async fn a_sidebar_batch_starts_one_git_for_all_linked_branches_and_none_on_a_hit() {
        use crate::git::{repo_at, sh};
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("repo");
        repo_at(&root);
        let mut folders = Vec::new();
        for n in 0..66 {
            let branch = format!("momo/agent/{n}");
            let path = temp.path().join(format!("worker {n}"));
            sh(
                &root,
                &["worktree", "add", "-qb", &branch, path.to_str().unwrap()],
            );
            folders.push(spelled(&std::fs::canonicalize(path).unwrap()));
        }
        sh(&root, &["tag", "momo/agent/1"]);
        let trace = temp.path().join("trace.json");
        let mut runner = crate::git::run::test_support::runner();
        runner.env.insert(
            "GIT_TRACE2_EVENT".into(),
            trace.to_string_lossy().into_owned(),
        );
        let starts = || {
            std::fs::read_to_string(&trace)
                .unwrap()
                .lines()
                .filter(|line| line.contains(r#""event":"start""#))
                .count()
        };
        let read = || resolve_origins(folders.clone(), now_ms(), Some(&runner));
        let origins = read().await;
        assert_eq!(starts(), 1);
        for (n, folder) in folders.iter().enumerate() {
            let prefix = if n == 1 { "heads/" } else { "" };
            assert_eq!(
                origins[folder]["worktree"]["branch"],
                format!("{prefix}momo/agent/{n}")
            );
            assert_eq!(origins[folder]["project"], "repo");
        }
        assert_eq!(read().await, origins);
        assert_eq!(starts(), 1);
        sh(Path::new(&folders[0]), &["switch", "--detach", "-q"]);
        let later = resolve_origins(folders.clone(), now_ms() + 31_000, Some(&runner)).await;
        assert!(later[&folders[0]]["worktree"].is_object());
        assert!(later[&folders[0]]["worktree"]["branch"].is_null());
        assert_eq!(starts(), 3, "one new listing and the detached checkout");
    }

    #[test]
    fn a_momo_worktree_is_known_by_its_folder_alone() {
        for folder in [
            "/Users/me/momo/workspaces/app/fix-login",
            "C:\\Users\\me\\Momo\\Workspaces\\app-1a2b3c4\\fix\\",
            "/Users/me/.omp/wt/gui-fix-login-1234567",
        ] {
            assert!(is_momo_worktree_folder(folder), "{folder}");
        }
        for folder in [
            "/Users/me/momo/workspaces/app",
            "/Users/me/momo/workspaces/app/fix/src",
            "/Users/me/Momo/Workspaces/app/fix",
            "/Users/me/momo/chats",
            "/work/acme-web",
            "/work/gui--1234567",
            "",
        ] {
            assert!(!is_momo_worktree_folder(folder), "{folder}");
        }
    }

    #[tokio::test]
    async fn ipc_project_origin_get_deduplicates_and_formats_worktree_origin() {
        use crate::ipc::Caller;
        assert_eq!(worktree_kind_of(Some("momo/agent/fix")), "agent");
        assert_eq!(worktree_kind_of(Some("omp/agent/fix")), "agent");
        assert_eq!(worktree_kind_of(Some("momo/fix")), "other");
        assert_eq!(worktree_kind_of(Some("omp/gui/fix")), "other");
        assert_eq!(worktree_kind_of(Some("main")), "other");
        assert_eq!(worktree_kind_of(None), "other");
        assert_eq!(
            worktree_folder_slug("/Users/a/.omp/wt/gui-my-slug-1a2b3c4"),
            "my-slug"
        );
        assert_eq!(
            worktree_folder_slug("/Users/a/plain-folder"),
            "plain-folder"
        );
        let ctx = || IpcContext {
            caller: Caller {
                key: "w1".into(),
                window: Some(1),
                conn_id: None,
                device_id: None,
                schedule_reservation_id: None,
                native_window: None,
            },
            user_data: None,
        };
        assert_eq!(
            ipc_project_origin_get(ctx(), vec![json!("not-an-array")])
                .await
                .unwrap(),
            Some(json!({}))
        );
        let missing = "/no/such/momo/folder/at/all";
        assert_eq!(
            ipc_project_origin_get(ctx(), vec![json!([missing, "", 42, missing])])
                .await
                .unwrap(),
            Some(json!({ missing: null }))
        );
    }
}
