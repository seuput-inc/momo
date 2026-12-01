//! Ephemeral VMs from local recipes: commands the person configures on this computer (or approves from a project)
//! that create, report on, stop, resume and destroy a VM. Momo connects no cloud provider and holds no account or
//! credential for one; whatever a recipe's commands start (and whatever that costs) is the person's own tooling.
//!
//! - **Recipes.** `<userData>/ephemeral-vms/recipes.json`. A recipe is argv lists, never a shell line: `create` and
//!   `destroy` are required, `status`, `stop` and `resume` optional. A typed line is split into argv here
//!   (`split_argv`: whitespace, quotes group, nothing is expanded). Placeholders `{instance}`, `{handle}` and
//!   `{recipe}` are replaced inside arguments, and the same values arrive as `MOMO_VM_*` variables. Every value put
//!   into an argument is validated (`[A-Za-z0-9._:-]`, no `..`, never a leading `-`), so nothing a command printed can
//!   become an option, a path step or a shell word.
//! - **Trust.** A recipe runs only while its fingerprint (SHA-256 of its commands and timeout) is the one approved. A
//!   recipe the person saves here is approved as saved; one imported from a project's `.momo/vm-recipes.json` is not
//!   approved until the person approves exactly the fingerprint they were shown, and any change to its commands in the
//!   file takes the approval away. No path runs an unapproved recipe: not an action, not a cleanup, not a restart's
//!   reconciliation (those mark the instance failed and keep it counted until the person approves and destroys).
//! - **Ledger.** `<userData>/ephemeral-vms/instances.json`: every instance with its recipe, status (`creating`,
//!   `running`, `stopped`, `destroying`, `failed`), the operation in flight, its generation (the attempt token),
//!   whether a resource may exist (`owned`), the handle `create` reported (`momo-vm-handle: <h>` on stdout) and the
//!   last error. The record is written before its command starts, so a crash never leaves a resource nobody knows of.
//! - **Generation fence.** Every operation bumps the instance's generation and reports back with the one it started
//!   under; an answer whose generation or operation no longer matches (cancelled, destroyed, superseded, from before a
//!   restart) changes nothing. A late successful `create` is the one answer that can carry a resource: it becomes an
//!   orphan record of its own (owned, counted) whose destroy runs at once, so a race never leaves an uncounted VM.
//!   A recipe's `destroy` must therefore succeed when the VM is already gone.
//! - **Cancel and destroy** end the running command's whole tree (`run.rs`) and only then start the cleanup or
//!   destroy. A failed or timed-out `create` is cleaned up the same way and stays as a `failed`, unowned record the
//!   person dismisses. An explicit destroy removes the record once `destroy` succeeded: nothing is archived or kept.
//! - **Restart.** The ledger is read again when the core starts (`ipc::resume_at_start`): an interrupted `create` is
//!   cleaned up, an interrupted `destroy` runs again, an interrupted `stop`/`resume`/`status` asks `status` (or turns
//!   `failed` without one). On Windows a command in flight ends with the core (its job); on macOS the recorded process
//!   group is ended first when the same process (pid and start time) still runs.
//! - **Accounting.** `owned` instances are counted against `MAX_OWNED` and each recipe's `maxInstances`; a create
//!   past either is refused.

pub(crate) mod ipc;
mod run;
#[cfg(test)]
mod tests;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::json;
use sha2::{Digest, Sha256};

use crate::server::Fault;

/// Instances that may hold a resource, across every recipe.
pub const MAX_OWNED: usize = 16;
pub const MAX_RECIPES: usize = 32;
pub const MAX_PER_RECIPE: usize = 8;
const DEFAULT_PER_RECIPE: usize = 2;
const DEFAULT_TIMEOUT_SECS: u64 = 600;
pub const MAX_TIMEOUT_SECS: u64 = 3600;
const DIR: &str = "ephemeral-vms";
const RECIPES: &str = "recipes.json";
const INSTANCES: &str = "instances.json";
/// The folder recipe commands run in.
const WORK: &str = "work";
/// A project's recipes, imported only when the person asks and run only once approved.
pub const REPO_FILE: &str = ".momo/vm-recipes.json";
const REPO_FILE_MAX: u64 = 64 * 1024;
const VERSION: u32 = 1;
const MAX_ID: usize = 40;
pub const MAX_NAME: usize = 60;
const MAX_ARGS: usize = 64;
const MAX_ARG: usize = 4096;
const MAX_HANDLE: usize = 128;
/// How long an operation that supersedes another waits for that one's tree to end.
const PREVIOUS_WITHIN: Duration = Duration::from_secs(30);
/// The stdout line `create` reports the VM's handle with.
pub const HANDLE_LINE: &str = "momo-vm-handle:";
/// The stdout line `status` reports with: `running`, `stopped` or `missing`.
pub const STATUS_LINE: &str = "momo-vm-status:";
/// Names Windows keeps for devices.
const RESERVED: [&str; 22] = [
    "con", "prn", "aux", "nul", "com1", "com2", "com3", "com4", "com5", "com6", "com7", "com8",
    "com9", "lpt1", "lpt2", "lpt3", "lpt4", "lpt5", "lpt6", "lpt7", "lpt8", "lpt9",
];

/// A failure the renderer names by its code (`ipcError.<code>`): the message carries the `[code] ` marker.
fn refusal(code: &'static str, message: impl Into<String>) -> Fault {
    Fault::new(code, format!("[{code}] {}", message.into()))
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_millis() as i64)
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Status {
    Creating,
    Running,
    Stopped,
    Destroying,
    Failed,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Op {
    Create,
    Resume,
    Stop,
    Destroy,
    Status,
}

impl Op {
    fn word(self) -> &'static str {
        match self {
            Op::Create => "create",
            Op::Resume => "resume",
            Op::Stop => "stop",
            Op::Destroy => "destroy",
            Op::Status => "status",
        }
    }
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Source {
    /// Saved by the person on this computer: approved as saved.
    User,
    /// Imported from a project's `.momo/vm-recipes.json`: runs only once approved.
    Repo,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Commands {
    pub create: Vec<String>,
    pub destroy: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stop: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resume: Option<Vec<String>>,
}

impl Commands {
    fn of(&self, op: Op) -> Option<&Vec<String>> {
        match op {
            Op::Create => Some(&self.create),
            Op::Destroy => Some(&self.destroy),
            Op::Status => self.status.as_ref(),
            Op::Stop => self.stop.as_ref(),
            Op::Resume => self.resume.as_ref(),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Recipe {
    pub id: String,
    pub name: String,
    pub source: Source,
    /// The project folder a `repo` recipe came from.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin: Option<String>,
    pub commands: Commands,
    pub timeout_secs: u64,
    pub max_instances: usize,
    /// The fingerprint the person approved; the recipe runs only while it is the current one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub approved: Option<String>,
    pub created_at: i64,
    pub updated_at: i64,
}

impl Recipe {
    pub fn fingerprint(&self) -> String {
        fingerprint(&self.commands, self.timeout_secs)
    }

    pub fn trusted(&self) -> bool {
        self.approved.as_deref() == Some(self.fingerprint().as_str())
    }

    fn timeout(&self) -> Duration {
        Duration::from_secs(self.timeout_secs)
    }
}

fn fingerprint(commands: &Commands, timeout_secs: u64) -> String {
    let canonical = json!({ "commands": commands, "timeoutSecs": timeout_secs });
    crate::hex(&Sha256::digest(canonical.to_string().as_bytes()))
}

/// The process of an operation in flight (macOS), so a restart can end it if it outlived the core.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Process {
    pub pid: u32,
    pub started_ms: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Instance {
    pub id: String,
    /// The name the recipe's commands see as `{instance}`: the id, or for an orphan the instance it was created for.
    pub vm: String,
    pub recipe: String,
    pub status: Status,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub op: Option<Op>,
    /// The attempt token: bumped by every operation; an answer under an older one is refused.
    pub generation: u64,
    /// Whether a resource of it may exist: counted until a destroy succeeded.
    pub owned: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub handle: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// The destroy in flight cleans up after a failed create: on success the record stays as `failed`, unowned.
    #[serde(default)]
    pub keep_failed: bool,
    /// A record made for a late `create` answer after its instance was cancelled or superseded.
    #[serde(default)]
    pub orphan: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub process: Option<Process>,
    pub created_at: i64,
    pub updated_at: i64,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RecipesFile {
    version: u32,
    recipes: Vec<Recipe>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct InstancesFile {
    version: u32,
    instances: Vec<Instance>,
}

/// A recipe as the page lists it.
#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct RecipeView {
    #[serde(flatten)]
    pub recipe: Recipe,
    pub fingerprint: String,
    pub trusted: bool,
    pub owned: usize,
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct VmsState {
    pub recipes: Vec<RecipeView>,
    pub instances: Vec<Instance>,
    pub owned: usize,
    pub max_owned: usize,
}

/// A command as typed (one line, split here) or as argv.
#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(untagged)]
pub enum ArgvInput {
    Line(String),
    Argv(Vec<String>),
}

/// A recipe as the page saves it or a project's file lists it.
#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct RecipeInput {
    #[serde(default)]
    pub id: Option<String>,
    pub name: String,
    pub create: ArgvInput,
    pub destroy: ArgvInput,
    #[serde(default)]
    pub status: Option<ArgvInput>,
    #[serde(default)]
    pub stop: Option<ArgvInput>,
    #[serde(default)]
    pub resume: Option<ArgvInput>,
    #[serde(default)]
    pub timeout_secs: Option<u64>,
    #[serde(default)]
    pub max_instances: Option<usize>,
}

#[derive(Deserialize)]
struct RepoFile {
    recipes: Vec<RecipeInput>,
}

/// Splits a typed command into argv: whitespace separates, `"…"` and `'…'` group, `\"` inside double quotes is a
/// quote; nothing else is interpreted (no variables, globs, pipes or redirections), and a backslash elsewhere stays
/// (Windows paths).
pub fn split_argv(line: &str) -> Result<Vec<String>, Fault> {
    let mut argv = Vec::new();
    let mut current = String::new();
    let mut started = false;
    let mut chars = line.chars().peekable();
    while let Some(ch) = chars.next() {
        match ch {
            '"' => {
                started = true;
                loop {
                    match chars.next() {
                        Some('\\') if chars.peek() == Some(&'"') => {
                            chars.next();
                            current.push('"');
                        }
                        Some('"') => break,
                        Some(other) => current.push(other),
                        None => return Err(refusal("vm_recipe_invalid", "A quote is not closed")),
                    }
                }
            }
            '\'' => {
                started = true;
                loop {
                    match chars.next() {
                        Some('\'') => break,
                        Some(other) => current.push(other),
                        None => return Err(refusal("vm_recipe_invalid", "A quote is not closed")),
                    }
                }
            }
            ch if ch.is_whitespace() => {
                if started {
                    argv.push(std::mem::take(&mut current));
                    started = false;
                }
            }
            other => {
                started = true;
                current.push(other);
            }
        }
    }
    if started {
        argv.push(current);
    }
    Ok(argv)
}

pub fn valid_recipe_id(id: &str) -> bool {
    let mut chars = id.chars();
    id.len() <= MAX_ID
        && chars
            .next()
            .is_some_and(|first| first.is_ascii_lowercase() || first.is_ascii_digit())
        && chars.all(|ch| ch.is_ascii_lowercase() || ch.is_ascii_digit() || ch == '-')
        && !RESERVED.contains(&id)
}

pub fn valid_instance_id(id: &str) -> bool {
    id.strip_prefix("vm-").is_some_and(|hex| {
        hex.len() == 16
            && hex
                .chars()
                .all(|ch| ch.is_ascii_digit() || ('a'..='f').contains(&ch))
    })
}

/// A handle a command reported: it is put into arguments, so it can be no option, path step or shell word.
pub fn valid_handle(handle: &str) -> bool {
    let mut chars = handle.chars();
    handle.len() <= MAX_HANDLE
        && chars
            .next()
            .is_some_and(|first| first.is_ascii_alphanumeric())
        && chars.all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '.' | '_' | ':' | '-'))
        && !handle.contains("..")
}

fn argv_of(input: &ArgvInput, what: &str) -> Result<Vec<String>, Fault> {
    let argv = match input {
        ArgvInput::Line(line) => split_argv(line)?,
        ArgvInput::Argv(argv) => argv.clone(),
    };
    let invalid = |why: &str| refusal("vm_recipe_invalid", format!("The {what} command {why}"));
    let Some(program) = argv.first() else {
        return Err(invalid("is empty"));
    };
    if program.trim().is_empty() {
        return Err(invalid("names no program"));
    }
    if argv.len() > MAX_ARGS {
        return Err(invalid("has too many arguments"));
    }
    if argv
        .iter()
        .any(|arg| arg.len() > MAX_ARG || arg.contains('\0'))
    {
        return Err(invalid("has an argument that is too long or holds a NUL"));
    }
    Ok(argv)
}

fn optional_argv(input: Option<&ArgvInput>, what: &str) -> Result<Option<Vec<String>>, Fault> {
    match input {
        None => Ok(None),
        Some(ArgvInput::Line(line)) if line.trim().is_empty() => Ok(None),
        Some(ArgvInput::Argv(argv)) if argv.is_empty() => Ok(None),
        Some(input) => argv_of(input, what).map(Some),
    }
}

fn name_of(name: &str) -> Result<String, Fault> {
    let name = name.trim();
    if name.is_empty() || name.chars().count() > MAX_NAME || name.chars().any(char::is_control) {
        return Err(refusal(
            "vm_recipe_invalid",
            format!("A recipe's name is 1 to {MAX_NAME} characters"),
        ));
    }
    Ok(name.to_owned())
}

/// Turns what the page or a project's file gives into a recipe's parts.
fn parse_input(input: &RecipeInput) -> Result<(String, Commands, u64, usize), Fault> {
    let name = name_of(&input.name)?;
    let commands = Commands {
        create: argv_of(&input.create, "create")?,
        destroy: argv_of(&input.destroy, "destroy")?,
        status: optional_argv(input.status.as_ref(), "status")?,
        stop: optional_argv(input.stop.as_ref(), "stop")?,
        resume: optional_argv(input.resume.as_ref(), "resume")?,
    };
    if commands.stop.is_some() != commands.resume.is_some() {
        return Err(refusal(
            "vm_recipe_invalid",
            "Stop and resume come together: give both or neither",
        ));
    }
    let timeout = input.timeout_secs.unwrap_or(DEFAULT_TIMEOUT_SECS);
    if !(1..=MAX_TIMEOUT_SECS).contains(&timeout) {
        return Err(refusal(
            "vm_recipe_invalid",
            format!("The timeout is 1 to {MAX_TIMEOUT_SECS} seconds"),
        ));
    }
    let max = input.max_instances.unwrap_or(DEFAULT_PER_RECIPE);
    if !(1..=MAX_PER_RECIPE).contains(&max) {
        return Err(refusal(
            "vm_recipe_invalid",
            format!("A recipe owns 1 to {MAX_PER_RECIPE} VMs"),
        ));
    }
    Ok((name, commands, timeout, max))
}

/// A recipe id from a name: lowercase letters, digits and dashes.
fn slug(name: &str) -> String {
    let mut slug = String::new();
    for ch in name.chars().flat_map(char::to_lowercase) {
        if ch.is_ascii_lowercase() || ch.is_ascii_digit() {
            slug.push(ch);
        } else if !slug.is_empty() && !slug.ends_with('-') {
            slug.push('-');
        }
    }
    let mut slug: String = slug
        .trim_end_matches('-')
        .chars()
        .take(MAX_ID - 7)
        .collect();
    while slug.ends_with('-') {
        slug.pop();
    }
    slug
}

fn random_hex(bytes: usize) -> String {
    let mut buffer = vec![0u8; bytes];
    if crate::sys::random(&mut buffer).is_err() {
        // A clock-derived value still differs per call within this process.
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |since| since.as_nanos());
        for (index, byte) in buffer.iter_mut().enumerate() {
            *byte = (nanos >> ((index % 16) * 8)) as u8 ^ index as u8;
        }
    }
    crate::hex(&buffer)
}

/// Fills `{instance}`, `{handle}` and `{recipe}` (every value validated before it gets here).
fn fill(argv: &[String], vm: &str, handle: &str, recipe: &str) -> Vec<String> {
    argv.iter()
        .map(|arg| {
            arg.replace("{instance}", vm)
                .replace("{handle}", handle)
                .replace("{recipe}", recipe)
        })
        .collect()
}

/// Refuses a symlink or junction where the app's own folder or file is expected.
fn refuse_link(path: &Path) -> Result<(), Fault> {
    match std::fs::symlink_metadata(path) {
        Ok(meta) if meta.file_type().is_symlink() => Err(refusal(
            "vm_path_invalid",
            format!("{} is a link", path.display()),
        )),
        _ => Ok(()),
    }
}

fn read<T: DeserializeOwned>(file: &Path) -> Result<Option<T>, Fault> {
    refuse_link(file)?;
    match std::fs::read(file) {
        Ok(bytes) => serde_json::from_slice(&bytes).map(Some).map_err(|error| {
            refusal(
                "vm_unreadable",
                format!("{} cannot be read: {error}", file.display()),
            )
        }),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(refusal(
            "vm_unreadable",
            format!("{} cannot be read: {error}", file.display()),
        )),
    }
}

/// What is told when anything changed.
pub(crate) type Notify = Box<dyn Fn(&VmsState) + Send + Sync>;

#[derive(Default)]
struct Ledger {
    recipes: Vec<Recipe>,
    instances: Vec<Instance>,
    running: HashMap<String, Running>,
}

impl Ledger {
    fn owned(&self) -> usize {
        self.instances
            .iter()
            .filter(|instance| instance.owned)
            .count()
    }

    fn owned_by(&self, recipe: &str) -> usize {
        self.instances
            .iter()
            .filter(|instance| instance.owned && instance.recipe == recipe)
            .count()
    }

    fn state(&self) -> VmsState {
        VmsState {
            recipes: self
                .recipes
                .iter()
                .map(|recipe| RecipeView {
                    recipe: recipe.clone(),
                    fingerprint: recipe.fingerprint(),
                    trusted: recipe.trusted(),
                    owned: self.owned_by(&recipe.id),
                })
                .collect(),
            instances: self.instances.clone(),
            owned: self.owned(),
            max_owned: MAX_OWNED,
        }
    }

    fn index(&self, id: &str) -> Result<usize, Fault> {
        if !valid_instance_id(id) {
            return Err(refusal("vm_id_invalid", "Not an instance id"));
        }
        self.instances
            .iter()
            .position(|instance| instance.id == id)
            .ok_or_else(|| refusal("vm_not_found", "No such VM"))
    }

    fn recipe(&self, id: &str) -> Option<&Recipe> {
        self.recipes.iter().find(|recipe| recipe.id == id)
    }

    fn new_instance_id(&self) -> String {
        loop {
            let id = format!("vm-{}", random_hex(8));
            if !self.instances.iter().any(|instance| instance.id == id) {
                return id;
            }
        }
    }
}

/// An operation in flight: its generation, how to cancel it, and when its tree has ended.
struct Running {
    generation: u64,
    cancel: Arc<AtomicBool>,
    done: Arc<Done>,
}

#[derive(Default)]
struct Done {
    finished: Mutex<bool>,
    changed: Condvar,
}

impl Done {
    fn finish(&self) {
        *self
            .finished
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = true;
        self.changed.notify_all();
    }

    fn wait(&self, within: Duration) -> bool {
        let guard = self
            .finished
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let (guard, _) = self
            .changed
            .wait_timeout_while(guard, within, |finished| !*finished)
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        *guard
    }
}

/// What an operation reports back with.
#[derive(Clone, Debug)]
struct Ticket {
    id: String,
    vm: String,
    recipe: String,
    generation: u64,
    op: Op,
    timeout: Duration,
}

/// An operation ready to start once the ledger is saved and unlocked.
struct Launch {
    ticket: Ticket,
    argv: Vec<String>,
    env: Vec<(String, String)>,
    cancel: Arc<AtomicBool>,
    done: Arc<Done>,
    /// The operation this one supersedes: cancelled only once the ledger saying so is saved (a failed save puts it
    /// back untouched), and its tree ends before this one starts.
    superseded: Option<Running>,
}

pub struct Vms {
    dir: PathBuf,
    ledger: Mutex<Ledger>,
    /// Told after every completed operation (tests wait on it).
    settled: Condvar,
    notify: Notify,
}

impl Vms {
    /// `<userData>/ephemeral-vms`.
    pub fn dir_of(user_data: &Path) -> PathBuf {
        user_data.join(DIR)
    }

    /// Reads the recipes and the ledger and resolves what a previous run left in flight.
    pub fn open(dir: PathBuf, notify: Notify) -> Result<Arc<Vms>, Fault> {
        refuse_link(&dir)?;
        let recipes = read::<RecipesFile>(&dir.join(RECIPES))?
            .map(|file| file.recipes)
            .unwrap_or_default();
        let instances = read::<InstancesFile>(&dir.join(INSTANCES))?
            .map(|file| file.instances)
            .unwrap_or_default();
        let recipes: Vec<Recipe> = recipes
            .into_iter()
            .filter(|recipe| {
                let fine = valid_recipe_id(&recipe.id);
                if !fine {
                    eprintln!("momo-core: vms: dropped a recipe with an invalid id");
                }
                fine
            })
            .collect();
        let instances: Vec<Instance> = instances
            .into_iter()
            .filter(|instance| {
                let fine = valid_instance_id(&instance.id) && valid_vm_name(&instance.vm);
                if !fine {
                    eprintln!("momo-core: vms: dropped a ledger record with an invalid id");
                }
                fine
            })
            .map(|mut instance| {
                if instance
                    .handle
                    .as_deref()
                    .is_some_and(|handle| !valid_handle(handle))
                {
                    instance.handle = None;
                    instance.op = None;
                    instance.status = Status::Failed;
                    instance.error = Some("the recorded handle is invalid".to_owned());
                }
                instance
            })
            .collect();
        let vms = Arc::new(Vms {
            dir,
            ledger: Mutex::new(Ledger {
                recipes,
                instances,
                running: HashMap::new(),
            }),
            settled: Condvar::new(),
            notify,
        });
        vms.reconcile();
        Ok(vms)
    }

    fn lock(&self) -> MutexGuard<'_, Ledger> {
        self.ledger
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    pub fn state(&self) -> VmsState {
        self.lock().state()
    }

    fn save(&self, ledger: &Ledger) -> Result<(), Fault> {
        let recipes = serde_json::to_vec_pretty(&RecipesFile {
            version: VERSION,
            recipes: ledger.recipes.clone(),
        })
        .map_err(|error| Fault::new("internal", error.to_string()))?;
        let instances = serde_json::to_vec_pretty(&InstancesFile {
            version: VERSION,
            instances: ledger.instances.clone(),
        })
        .map_err(|error| Fault::new("internal", error.to_string()))?;
        refuse_link(&self.dir)?;
        for (name, bytes) in [(RECIPES, recipes), (INSTANCES, instances)] {
            let file = self.dir.join(name);
            refuse_link(&file)?;
            crate::disk::tree::write_atomic_if(&file, &bytes, Some(0o600), 0o700, &|| true)?;
        }
        Ok(())
    }

    /// Runs `change` on the ledger; saves it (undoing the change when the save fails); tells the windows; starts what
    /// the change launched.
    fn mutate<T>(
        self: &Arc<Self>,
        change: impl FnOnce(&mut Ledger, &mut Vec<Launch>) -> Result<T, Fault>,
    ) -> Result<(VmsState, T), Fault> {
        let mut launches = Vec::new();
        let mut ledger = self.lock();
        let recipes = ledger.recipes.clone();
        let instances = ledger.instances.clone();
        let value = change(&mut ledger, &mut launches);
        let value = value.and_then(|value| self.save(&ledger).map(|()| value));
        let value = match value {
            Ok(value) => value,
            Err(fault) => {
                // Nothing launched has started and nothing superseded was cancelled: put the ledger back.
                for launch in &mut launches {
                    ledger.running.remove(&launch.ticket.id);
                    if let Some(previous) = launch.superseded.take() {
                        ledger.running.insert(launch.ticket.id.clone(), previous);
                    }
                }
                ledger.recipes = recipes;
                ledger.instances = instances;
                return Err(fault);
            }
        };
        let state = ledger.state();
        drop(ledger);
        (self.notify)(&state);
        for launch in launches {
            self.spawn(launch);
        }
        Ok((state, value))
    }

    // ── Recipes ──────────────────────────────────────────────────────────────────────────────────────────────────

    /// Saves a recipe the person typed: approved as saved. An id names the recipe to change.
    pub fn save_recipe(self: &Arc<Self>, input: &RecipeInput) -> Result<(VmsState, String), Fault> {
        let (name, commands, timeout_secs, max_instances) = parse_input(input)?;
        if let Some(id) = &input.id
            && !valid_recipe_id(id)
        {
            return Err(refusal("vm_id_invalid", "Not a recipe id"));
        }
        self.mutate(|ledger, _| {
            let now = now_ms();
            let approved = Some(fingerprint(&commands, timeout_secs));
            if let Some(id) = &input.id
                && let Some(recipe) = ledger.recipes.iter_mut().find(|recipe| &recipe.id == id)
            {
                if recipe.source != Source::User {
                    return Err(refusal(
                        "vm_recipe_conflict",
                        "A project's recipe changes in its project's file",
                    ));
                }
                recipe.name = name;
                recipe.commands = commands;
                recipe.timeout_secs = timeout_secs;
                recipe.max_instances = max_instances;
                recipe.approved = approved;
                recipe.updated_at = now;
                return Ok(recipe.id.clone());
            }
            if ledger.recipes.len() >= MAX_RECIPES {
                return Err(refusal(
                    "vm_limit",
                    format!("At most {MAX_RECIPES} recipes"),
                ));
            }
            let taken = |id: &str| ledger.recipes.iter().any(|recipe| recipe.id == id);
            let id = match &input.id {
                Some(id) => id.clone(),
                None => {
                    let base = slug(&name);
                    if valid_recipe_id(&base) && !taken(&base) {
                        base
                    } else {
                        let base = if base.is_empty() {
                            "recipe".to_owned()
                        } else {
                            base
                        };
                        loop {
                            let id = format!("{base}-{}", random_hex(3));
                            if valid_recipe_id(&id) && !taken(&id) {
                                break id;
                            }
                        }
                    }
                }
            };
            ledger.recipes.push(Recipe {
                id: id.clone(),
                name,
                source: Source::User,
                origin: None,
                commands,
                timeout_secs,
                max_instances,
                approved,
                created_at: now,
                updated_at: now,
            });
            Ok(id)
        })
    }

    /// Reads `<project>/.momo/vm-recipes.json` into `repo` recipes. None is approved by this; a recipe whose commands
    /// did not change keeps its approval, any other loses it. A user recipe with the same id is never replaced.
    pub fn import_repo(self: &Arc<Self>, project: &str) -> Result<(VmsState, Vec<String>), Fault> {
        let root = Path::new(project);
        if project.is_empty() || !root.is_absolute() || project.contains('\0') {
            return Err(refusal(
                "vm_path_invalid",
                "The project folder must be an absolute path",
            ));
        }
        let file = root.join(REPO_FILE);
        refuse_link(&root.join(".momo"))?;
        refuse_link(&file)?;
        let meta = std::fs::metadata(&file).map_err(|_| {
            refusal(
                "vm_repo_missing",
                format!("{} was not found", file.display()),
            )
        })?;
        if !meta.is_file() || meta.len() > REPO_FILE_MAX {
            return Err(refusal(
                "vm_recipe_invalid",
                format!("{} is not a file of at most 64 KB", file.display()),
            ));
        }
        let bytes = std::fs::read(&file)
            .map_err(|error| refusal("vm_unreadable", format!("{}: {error}", file.display())))?;
        let parsed: RepoFile = serde_json::from_slice(&bytes).map_err(|error| {
            refusal("vm_recipe_invalid", format!("{}: {error}", file.display()))
        })?;
        let mut parsed_recipes = Vec::new();
        for input in &parsed.recipes {
            let id = input
                .id
                .clone()
                .filter(|id| valid_recipe_id(id))
                .ok_or_else(|| refusal("vm_id_invalid", "Every project recipe needs a valid id"))?;
            parsed_recipes.push((id, parse_input(input)?));
        }
        let origin = project.to_owned();
        self.mutate(move |ledger, _| {
            let now = now_ms();
            let mut imported = Vec::new();
            for (id, (name, commands, timeout_secs, max_instances)) in parsed_recipes {
                if let Some(recipe) = ledger.recipes.iter_mut().find(|recipe| recipe.id == id) {
                    if recipe.source != Source::Repo || recipe.origin.as_deref() != Some(&origin) {
                        return Err(refusal(
                            "vm_recipe_conflict",
                            format!("A recipe named {id} already exists"),
                        ));
                    }
                    if fingerprint(&commands, timeout_secs) != recipe.fingerprint() {
                        recipe.approved = None;
                    }
                    recipe.name = name;
                    recipe.commands = commands;
                    recipe.timeout_secs = timeout_secs;
                    recipe.max_instances = max_instances;
                    recipe.updated_at = now;
                } else {
                    if ledger.recipes.len() >= MAX_RECIPES {
                        return Err(refusal(
                            "vm_limit",
                            format!("At most {MAX_RECIPES} recipes"),
                        ));
                    }
                    ledger.recipes.push(Recipe {
                        id: id.clone(),
                        name,
                        source: Source::Repo,
                        origin: Some(origin.clone()),
                        commands,
                        timeout_secs,
                        max_instances,
                        approved: None,
                        created_at: now,
                        updated_at: now,
                    });
                }
                imported.push(id);
            }
            Ok(imported)
        })
    }

    /// Approves exactly the fingerprint the person was shown; a recipe changed since is refused.
    pub fn approve(self: &Arc<Self>, id: &str, shown: &str) -> Result<VmsState, Fault> {
        self.mutate(|ledger, _| {
            let recipe = ledger
                .recipes
                .iter_mut()
                .find(|recipe| recipe.id == id)
                .ok_or_else(|| refusal("vm_recipe_not_found", "No such recipe"))?;
            let current = recipe.fingerprint();
            if current != shown {
                return Err(refusal(
                    "vm_recipe_changed",
                    "The recipe changed after it was shown: review it again",
                ));
            }
            recipe.approved = Some(current);
            recipe.updated_at = now_ms();
            Ok(())
        })
        .map(|(state, ())| state)
    }

    /// Deletes a recipe none of whose VMs may still exist (records that hold nothing go with it).
    pub fn delete_recipe(self: &Arc<Self>, id: &str) -> Result<VmsState, Fault> {
        self.mutate(|ledger, _| {
            if ledger.recipe(id).is_none() {
                return Err(refusal("vm_recipe_not_found", "No such recipe"));
            }
            if ledger
                .instances
                .iter()
                .any(|instance| instance.recipe == id && (instance.owned || instance.op.is_some()))
            {
                return Err(refusal(
                    "vm_recipe_in_use",
                    "Destroy this recipe's VMs first",
                ));
            }
            ledger.instances.retain(|instance| instance.recipe != id);
            ledger.recipes.retain(|recipe| recipe.id != id);
            Ok(())
        })
        .map(|(state, ())| state)
    }

    // ── Instances ────────────────────────────────────────────────────────────────────────────────────────────────

    /// Records a new instance (before anything runs) and starts its recipe's `create`.
    pub fn create(self: &Arc<Self>, recipe_id: &str) -> Result<(VmsState, String), Fault> {
        self.mutate(|ledger, launches| {
            let recipe = ledger
                .recipe(recipe_id)
                .ok_or_else(|| refusal("vm_recipe_not_found", "No such recipe"))?;
            if !recipe.trusted() {
                return Err(refusal(
                    "vm_recipe_untrusted",
                    "Approve this recipe before it runs",
                ));
            }
            if ledger.owned() >= MAX_OWNED {
                return Err(refusal(
                    "vm_limit",
                    format!("At most {MAX_OWNED} VMs at once"),
                ));
            }
            if ledger.owned_by(recipe_id) >= recipe.max_instances {
                return Err(refusal(
                    "vm_limit",
                    format!("This recipe owns at most {} VMs", recipe.max_instances),
                ));
            }
            let id = ledger.new_instance_id();
            let now = now_ms();
            ledger.instances.push(Instance {
                id: id.clone(),
                vm: id.clone(),
                recipe: recipe_id.to_owned(),
                status: Status::Creating,
                op: None,
                generation: 0,
                owned: true,
                handle: None,
                error: None,
                keep_failed: false,
                orphan: false,
                process: None,
                created_at: now,
                updated_at: now,
            });
            let index = ledger.instances.len() - 1;
            launches.push(start(ledger, index, Op::Create, None)?);
            Ok(id)
        })
    }

    /// Cancels a create in flight: its tree ends, then `destroy` cleans up whatever it provisioned, then the record
    /// goes.
    pub fn cancel(self: &Arc<Self>, id: &str) -> Result<VmsState, Fault> {
        self.mutate(|ledger, launches| {
            let index = ledger.index(id)?;
            if ledger.instances[index].op != Some(Op::Create) {
                return Err(refusal(
                    "vm_busy",
                    "Only a VM being created can be cancelled",
                ));
            }
            let instance = &mut ledger.instances[index];
            instance.error = None;
            instance.keep_failed = false;
            launches.push(supersede(ledger, index, Op::Destroy)?);
            Ok(())
        })
        .map(|(state, ())| state)
    }

    /// Destroys a VM for good (no archive), superseding anything in flight. A record that holds nothing just goes.
    pub fn destroy(self: &Arc<Self>, id: &str, confirm: Option<&str>) -> Result<VmsState, Fault> {
        if confirm != Some(id) {
            return Err(refusal(
                "vm_confirm_required",
                "Destroying a VM is for good: confirm with its id",
            ));
        }
        self.mutate(|ledger, launches| {
            let index = ledger.index(id)?;
            let instance = &ledger.instances[index];
            if !instance.owned && instance.op.is_none() {
                ledger.instances.remove(index);
                return Ok(());
            }
            if instance.op == Some(Op::Destroy) {
                return Ok(());
            }
            ledger.instances[index].keep_failed = false;
            launches.push(supersede(ledger, index, Op::Destroy)?);
            Ok(())
        })
        .map(|(state, ())| state)
    }

    pub fn stop(self: &Arc<Self>, id: &str) -> Result<VmsState, Fault> {
        self.settled_op(id, Op::Stop, |instance| instance.status == Status::Running)
    }

    /// Resumes a stopped VM (or one whose stop or resume failed) as the same instance.
    pub fn resume(self: &Arc<Self>, id: &str) -> Result<VmsState, Fault> {
        self.settled_op(id, Op::Resume, |instance| {
            matches!(instance.status, Status::Stopped | Status::Failed)
        })
    }

    /// Asks the recipe's `status` what became of the VM.
    pub fn refresh(self: &Arc<Self>, id: &str) -> Result<VmsState, Fault> {
        self.settled_op(id, Op::Status, |instance| {
            matches!(
                instance.status,
                Status::Running | Status::Stopped | Status::Failed
            )
        })
    }

    fn settled_op(
        self: &Arc<Self>,
        id: &str,
        op: Op,
        allowed: impl Fn(&Instance) -> bool,
    ) -> Result<VmsState, Fault> {
        self.mutate(|ledger, launches| {
            let index = ledger.index(id)?;
            let instance = &ledger.instances[index];
            if instance.op.is_some() {
                return Err(refusal("vm_busy", "Wait for the VM's current step"));
            }
            if !instance.owned || instance.orphan || !allowed(instance) {
                return Err(refusal(
                    "vm_state",
                    format!("The VM cannot {} now", op.word()),
                ));
            }
            launches.push(start(ledger, index, op, None)?);
            Ok(())
        })
        .map(|(state, ())| state)
    }

    /// Removes a record that holds nothing (a create that failed and was cleaned up).
    pub fn dismiss(self: &Arc<Self>, id: &str) -> Result<VmsState, Fault> {
        self.mutate(|ledger, _| {
            let index = ledger.index(id)?;
            let instance = &ledger.instances[index];
            if instance.owned || instance.op.is_some() {
                return Err(refusal("vm_state", "Destroy the VM instead"));
            }
            ledger.instances.remove(index);
            Ok(())
        })
        .map(|(state, ())| state)
    }

    // ── Running ──────────────────────────────────────────────────────────────────────────────────────────────────

    fn spawn(self: &Arc<Self>, launch: Launch) {
        let vms = Arc::clone(self);
        thread::spawn(move || {
            let Launch {
                ticket,
                argv,
                env,
                cancel,
                done,
                superseded,
            } = launch;
            if let Some(previous) = superseded
                && {
                    previous.cancel.store(true, Ordering::SeqCst);
                    !previous.done.wait(PREVIOUS_WITHIN)
                }
            {
                eprintln!(
                    "momo-core: vms: {} {}: the superseded step had not ended after {} s",
                    ticket.id,
                    ticket.op.word(),
                    PREVIOUS_WITHIN.as_secs()
                );
            }
            let outcome = if cancel.load(Ordering::SeqCst) {
                run::Outcome::Cancelled
            } else {
                let cwd = vms.dir.join(WORK);
                match prepare_work(&cwd) {
                    Ok(()) => run::run(
                        &run::Invocation {
                            argv: &argv,
                            env: &env,
                            cwd: &cwd,
                            timeout: ticket.timeout,
                            on_start: &|pid| vms.started(&ticket, pid),
                        },
                        &cancel,
                    ),
                    Err(fault) => run::Outcome::NotStarted(fault.message),
                }
            };
            vms.complete(&ticket, &outcome);
            done.finish();
        });
    }

    /// Records the process of an operation in flight where a restart may need to end it (macOS: pid and start).
    fn started(&self, ticket: &Ticket, pid: u32) {
        #[cfg(unix)]
        {
            let Some(started_ms) = crate::sys::started_ms(pid) else {
                return;
            };
            let mut ledger = self.lock();
            let Some(instance) = ledger.instances.iter_mut().find(|instance| {
                instance.id == ticket.id && instance.generation == ticket.generation
            }) else {
                return;
            };
            instance.process = Some(Process { pid, started_ms });
            if let Err(fault) = self.save(&ledger) {
                eprintln!(
                    "momo-core: vms: could not record a process: {}",
                    fault.message
                );
            }
        }
        #[cfg(windows)]
        {
            // A command in flight is in the core's kill-on-close job: it ends with the core.
            let _ = (ticket, pid);
        }
    }

    /// Applies an operation's outcome, unless its generation was superseded (the fence).
    fn complete(self: &Arc<Self>, ticket: &Ticket, outcome: &run::Outcome) {
        let mut launches = Vec::new();
        let mut ledger = self.lock();
        if ledger
            .running
            .get(&ticket.id)
            .is_some_and(|running| running.generation == ticket.generation)
        {
            ledger.running.remove(&ticket.id);
        }
        let current = ledger.instances.iter().position(|instance| {
            instance.id == ticket.id
                && instance.generation == ticket.generation
                && instance.op == Some(ticket.op)
        });
        let changed = match current {
            Some(index) => {
                apply(&mut ledger, &mut launches, index, ticket, outcome);
                true
            }
            None => fenced(&mut ledger, &mut launches, ticket, outcome),
        };
        if changed && let Err(fault) = self.save(&ledger) {
            eprintln!(
                "momo-core: vms: the ledger was not saved: {}",
                fault.message
            );
        }
        let state = changed.then(|| ledger.state());
        drop(ledger);
        self.settled.notify_all();
        if let Some(state) = state {
            (self.notify)(&state);
        }
        for launch in launches {
            self.spawn(launch);
        }
    }

    /// Resolves what a previous run of the core left in flight.
    fn reconcile(self: &Arc<Self>) {
        let mut launches = Vec::new();
        let mut ledger = self.lock();
        let mut changed = false;
        for index in 0..ledger.instances.len() {
            let instance = &mut ledger.instances[index];
            let interrupted = instance.op.or(match instance.status {
                Status::Creating => Some(Op::Create),
                Status::Destroying => Some(Op::Destroy),
                _ => None,
            });
            let Some(op) = interrupted else { continue };
            changed = true;
            if let Some(process) = instance.process.take() {
                end_interrupted(process);
            }
            instance.op = None;
            let next = match op {
                Op::Create => {
                    instance.error = Some("interrupted while creating: cleaned up".to_owned());
                    instance.keep_failed = true;
                    Op::Destroy
                }
                Op::Destroy => Op::Destroy,
                Op::Resume | Op::Stop | Op::Status => Op::Status,
            };
            if next == Op::Destroy {
                instance.status = Status::Destroying;
            }
            let has_status = ledger
                .recipe(&ledger.instances[index].recipe)
                .is_some_and(|recipe| recipe.commands.status.is_some());
            if next == Op::Status && !has_status {
                let instance = &mut ledger.instances[index];
                instance.status = Status::Failed;
                instance.error = Some(format!(
                    "interrupted during {}: its state is unknown",
                    op.word()
                ));
                continue;
            }
            match start(&mut ledger, index, next, None) {
                Ok(launch) => launches.push(launch),
                Err(fault) => blocked(&mut ledger.instances[index], &fault),
            }
        }
        if changed && let Err(fault) = self.save(&ledger) {
            eprintln!(
                "momo-core: vms: the ledger was not saved: {}",
                fault.message
            );
        }
        let state = changed.then(|| ledger.state());
        drop(ledger);
        if let Some(state) = state {
            (self.notify)(&state);
        }
        for launch in launches {
            self.spawn(launch);
        }
    }

    /// Waits until `settled` holds or `within` passed; whether it holds.
    #[cfg(test)]
    fn wait_until(&self, within: Duration, settled: impl Fn(&VmsState) -> bool) -> bool {
        let deadline = std::time::Instant::now() + within;
        let mut ledger = self.lock();
        loop {
            if settled(&ledger.state()) {
                return true;
            }
            let left = deadline.saturating_duration_since(std::time::Instant::now());
            if left.is_zero() {
                return false;
            }
            ledger = self
                .settled
                .wait_timeout(ledger, left)
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .0;
        }
    }
}

/// A VM name is an instance id (an orphan keeps its instance's).
fn valid_vm_name(vm: &str) -> bool {
    valid_instance_id(vm)
}

fn prepare_work(cwd: &Path) -> Result<(), Fault> {
    if let Some(parent) = cwd.parent() {
        refuse_link(parent)?;
    }
    refuse_link(cwd)?;
    std::fs::create_dir_all(cwd)
        .map_err(|error| refusal("vm_unreadable", format!("{}: {error}", cwd.display())))
}

/// An instance its recipe cannot serve now (gone or not approved): failed, still counted while it may own something.
fn blocked(instance: &mut Instance, fault: &Fault) {
    instance.op = None;
    instance.status = Status::Failed;
    instance.keep_failed = false;
    instance.error = Some(fault.message.clone());
    instance.updated_at = now_ms();
}

/// The recipe and command `op` of the instance would run: refused when the recipe is gone or not approved, or has no
/// command for `op`.
fn command_for(ledger: &Ledger, index: usize, op: Op) -> Result<(&Recipe, &Vec<String>), Fault> {
    let instance = &ledger.instances[index];
    let recipe = ledger.recipe(&instance.recipe).ok_or_else(|| {
        refusal(
            "vm_recipe_not_found",
            "Its recipe is gone: its VM cannot be reached",
        )
    })?;
    if !recipe.trusted() {
        return Err(refusal(
            "vm_recipe_untrusted",
            "Its recipe changed and is not approved: approve it to continue",
        ));
    }
    let template = recipe.commands.of(op).ok_or_else(|| {
        refusal(
            "vm_state",
            format!("The recipe has no {} command", op.word()),
        )
    })?;
    Ok((recipe, template))
}

/// Bumps the instance's generation, marks `op` in flight and prepares its command (`command_for` refusals).
fn start(
    ledger: &mut Ledger,
    index: usize,
    op: Op,
    superseded: Option<Running>,
) -> Result<Launch, Fault> {
    let (recipe, template) = command_for(ledger, index, op)?;
    let instance = &ledger.instances[index];
    let handle = instance
        .handle
        .clone()
        .unwrap_or_else(|| instance.vm.clone());
    let argv = fill(template, &instance.vm, &handle, &recipe.id);
    let timeout = recipe.timeout();
    let recipe_id = recipe.id.clone();
    let instance = &mut ledger.instances[index];
    instance.generation += 1;
    instance.op = Some(op);
    instance.process = None;
    instance.updated_at = now_ms();
    let mut env = vec![
        ("MOMO_VM_INSTANCE".to_owned(), instance.vm.clone()),
        ("MOMO_VM_RECIPE".to_owned(), recipe_id.clone()),
        ("MOMO_VM_ACTION".to_owned(), op.word().to_owned()),
        (
            "MOMO_VM_ATTEMPT".to_owned(),
            instance.generation.to_string(),
        ),
    ];
    if let Some(handle) = &instance.handle {
        env.push(("MOMO_VM_HANDLE".to_owned(), handle.clone()));
    }
    let ticket = Ticket {
        id: instance.id.clone(),
        vm: instance.vm.clone(),
        recipe: recipe_id,
        generation: instance.generation,
        op,
        timeout,
    };
    let cancel = Arc::new(AtomicBool::new(false));
    let done = Arc::new(Done::default());
    ledger.running.insert(
        ticket.id.clone(),
        Running {
            generation: ticket.generation,
            cancel: Arc::clone(&cancel),
            done: Arc::clone(&done),
        },
    );
    Ok(Launch {
        ticket,
        argv,
        env,
        cancel,
        done,
        superseded,
    })
}

/// Takes over from the operation in flight (its answer is fenced off by the new generation): `spawn` ends it and starts
/// `op` once its tree ended. Refused before anything changes when `op` cannot run.
fn supersede(ledger: &mut Ledger, index: usize, op: Op) -> Result<Launch, Fault> {
    command_for(ledger, index, op)?;
    let id = ledger.instances[index].id.clone();
    let previous = ledger.running.remove(&id);
    if op == Op::Destroy {
        ledger.instances[index].status = Status::Destroying;
    }
    start(ledger, index, op, previous)
}

fn apply(
    ledger: &mut Ledger,
    launches: &mut Vec<Launch>,
    index: usize,
    ticket: &Ticket,
    outcome: &run::Outcome,
) {
    let now = now_ms();
    let instance = &mut ledger.instances[index];
    instance.op = None;
    instance.process = None;
    instance.updated_at = now;
    let failure = |what: &str| format!("{what} {}", outcome.describe(ticket.timeout));
    match ticket.op {
        Op::Create => {
            let handle = outcome.reported(HANDLE_LINE);
            if !outcome.succeeded() {
                instance.error = Some(failure("create"));
            } else if handle
                .as_deref()
                .is_some_and(|handle| !valid_handle(handle))
            {
                instance.error = Some("create reported an invalid handle".to_owned());
            } else {
                instance.status = Status::Running;
                instance.handle = handle;
                instance.error = None;
                return;
            }
            // A failed create may have provisioned part of a VM: clean up, then keep the failure to show.
            instance.keep_failed = true;
            instance.status = Status::Destroying;
            match start(ledger, index, Op::Destroy, None) {
                Ok(launch) => launches.push(launch),
                Err(fault) => blocked(&mut ledger.instances[index], &fault),
            }
        }
        Op::Destroy => {
            if outcome.succeeded() {
                if instance.keep_failed {
                    instance.status = Status::Failed;
                    instance.owned = false;
                    instance.handle = None;
                    instance.keep_failed = false;
                } else {
                    ledger.instances.remove(index);
                }
            } else {
                instance.status = Status::Failed;
                instance.keep_failed = false;
                instance.error = Some(failure("destroy"));
            }
        }
        Op::Resume | Op::Stop => {
            if outcome.succeeded() {
                instance.status = if ticket.op == Op::Resume {
                    Status::Running
                } else {
                    Status::Stopped
                };
                instance.error = None;
            } else {
                instance.status = Status::Failed;
                instance.error = Some(failure(ticket.op.word()));
            }
        }
        Op::Status => {
            if !outcome.succeeded() {
                instance.status = Status::Failed;
                instance.error = Some(failure("status"));
                return;
            }
            match outcome.reported(STATUS_LINE).as_deref() {
                Some("running") => {
                    instance.status = Status::Running;
                    instance.error = None;
                }
                Some("stopped") => {
                    instance.status = Status::Stopped;
                    instance.error = None;
                }
                // The recipe says the VM is gone: nothing is owned any more.
                Some("missing") => {
                    ledger.instances.remove(index);
                }
                other => {
                    instance.status = Status::Failed;
                    instance.error =
                        Some(format!("status reported {}", other.unwrap_or("nothing")));
                }
            }
        }
    }
}

/// An answer the fence refused. A late successful `create` may have made a VM nobody would destroy: it becomes an
/// orphan record (owned, counted) whose destroy starts at once. Whether the ledger changed.
fn fenced(
    ledger: &mut Ledger,
    launches: &mut Vec<Launch>,
    ticket: &Ticket,
    outcome: &run::Outcome,
) -> bool {
    eprintln!(
        "momo-core: vms: {} {} answered under generation {}, which is no longer current: ignored",
        ticket.id,
        ticket.op.word(),
        ticket.generation
    );
    if ticket.op != Op::Create || !outcome.succeeded() {
        return false;
    }
    let handle = outcome
        .reported(HANDLE_LINE)
        .filter(|handle| valid_handle(handle));
    let now = now_ms();
    let id = ledger.new_instance_id();
    ledger.instances.push(Instance {
        id,
        vm: ticket.vm.clone(),
        recipe: ticket.recipe.clone(),
        status: Status::Destroying,
        op: None,
        generation: 0,
        owned: true,
        handle,
        error: Some("a create answered after it was cancelled: cleaning up".to_owned()),
        keep_failed: false,
        orphan: true,
        process: None,
        created_at: now,
        updated_at: now,
    });
    let index = ledger.instances.len() - 1;
    match start(ledger, index, Op::Destroy, None) {
        Ok(launch) => launches.push(launch),
        Err(fault) => blocked(&mut ledger.instances[index], &fault),
    }
    true
}

/// macOS: ends a recorded process group that is still the same process (pid and start time); elsewhere nothing to do
/// (Windows ended it with the core's job; Linux cannot tell a reused pid apart and leaves it).
fn end_interrupted(process: Process) {
    #[cfg(unix)]
    if crate::sys::started_ms(process.pid) == Some(process.started_ms) {
        crate::sys::signal_group(process.pid, true);
    }
    #[cfg(windows)]
    let _ = process;
}
