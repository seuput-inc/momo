//! The one reservation between removing a worktree and opening a tab in it, and the exits a removal waits for
//! (`src/main/worktree-removals.ts`, `src/main/omp-exits.ts`). A removal claims its real folder in one hub call, after
//! checking that no open session's folder is it or inside it; a tab that would start in a claimed folder is refused
//! until the claim is released. An omp told to stop is noted by the real folder it ran in, and a removal asks which
//! noted exits lie in its folder. Main keeps only the exits' promises (by ticket) and the last acknowledged checkpoint,
//! so a replaced core reopens with every claim and pending exit it held.

use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap};
use std::path::{Component, Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::value::RawValue;
use serde_json::{Value, json};

use super::{Kind, Outcome, params};
use crate::server::Fault;

pub(super) const KIND: Kind = Kind {
    name: "worktreeRemovals",
    open,
    call,
    close: |id| STATES.with_borrow_mut(|states| drop(states.remove(&id))),
};

thread_local! {
    static STATES: RefCell<HashMap<u64, State>> = RefCell::default();
}

#[derive(Default, Deserialize, Serialize)]
struct State {
    revision: u64,
    /// Held worktrees (real paths) by claim ticket.
    claims: BTreeMap<u64, String>,
    /// The real folder each noted, still running omp ran in, by exit ticket.
    exits: BTreeMap<u64, String>,
}

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "camelCase", rename_all_fields = "camelCase")]
enum Step {
    /// Whether a removal holds `cwd` (it is a claimed worktree or inside one).
    Holds {
        cwd: String,
    },
    /// Claims `worktree` under main's `ticket` unless another claim holds that very worktree or one of `open`
    /// (session folders) is it or inside it.
    Claim {
        ticket: u64,
        worktree: String,
        open: Vec<String>,
    },
    /// Whether one of `folders` is the claimed worktree or inside it.
    ClaimCovers {
        ticket: u64,
        folders: Vec<String>,
    },
    Release {
        ticket: u64,
    },
    /// The OS's real path of `folder`, or its resolved path when it does not exist.
    Real {
        folder: String,
    },
    /// Whether one of `folders` (already real) is `root`'s real path or inside it.
    Contains {
        root: String,
        folders: Vec<String>,
    },
    NoteExit {
        ticket: u64,
        cwd: String,
    },
    Exited {
        ticket: u64,
    },
    /// The tickets of noted exits whose folder is `folder` or inside it.
    ExitsIn {
        folder: String,
    },
}

fn open(id: u64, opts: &RawValue, _: super::Out) -> Result<(), Fault> {
    #[derive(Deserialize)]
    struct Open {
        checkpoint: Option<State>,
    }

    let opts: Open = params(opts)?;
    STATES.with_borrow_mut(|states| states.insert(id, opts.checkpoint.unwrap_or_default()));
    Ok(())
}

fn call(id: u64, method: &str, args: &RawValue) -> Outcome {
    if method != "step" {
        return Outcome::fault("no_method", method);
    }
    let step = match params(args) {
        Ok(step) => step,
        Err(fault) => return Outcome::Now(Err(fault)),
    };
    STATES.with_borrow_mut(|states| match states.get_mut(&id) {
        Some(state) => Outcome::ok(&state.step(step)),
        None => Outcome::fault("no_instance", format!("No worktree removals instance {id}")),
    })
}

impl State {
    fn step(&mut self, step: Step) -> Value {
        match step {
            Step::Holds { cwd } => {
                if self.claims.is_empty() {
                    return json!(false);
                }
                let folder = real_folder(&cwd);
                json!(self.claims.values().any(|held| covers(held, &folder)))
            }
            Step::Claim {
                ticket,
                worktree,
                open,
            } => {
                let held = real_folder(&worktree);
                if self.claims.values().any(|claimed| *claimed == held)
                    || open
                        .iter()
                        .any(|folder| covers(&held, &real_folder(folder)))
                {
                    return json!({ "claimed": false });
                }
                self.claims.insert(ticket, held);
                self.changed(json!({ "claimed": true }))
            }
            Step::ClaimCovers { ticket, folders } => {
                json!(self.claims.get(&ticket).is_some_and(|held| {
                    folders
                        .iter()
                        .any(|folder| covers(held, &real_folder(folder)))
                }))
            }
            Step::Release { ticket } => {
                if self.claims.remove(&ticket).is_none() {
                    return json!({});
                }
                self.changed(json!({}))
            }
            Step::Real { folder } => json!(real_folder(&folder)),
            Step::Contains { root, folders } => {
                let root = real_folder(&root);
                json!(folders.iter().any(|folder| covers(&root, folder)))
            }
            Step::NoteExit { ticket, cwd } => {
                let folder = real_folder(&cwd);
                self.exits.insert(ticket, folder);
                self.changed(json!({}))
            }
            Step::Exited { ticket } => {
                if self.exits.remove(&ticket).is_none() {
                    return json!({});
                }
                self.changed(json!({}))
            }
            Step::ExitsIn { folder } => {
                let root = real_folder(&folder);
                let tickets: Vec<u64> = self
                    .exits
                    .iter()
                    .filter(|(_, cwd)| covers(&root, cwd))
                    .map(|(ticket, _)| *ticket)
                    .collect();
                json!(tickets)
            }
        }
    }

    fn changed(&mut self, mut reply: Value) -> Value {
        self.revision += 1;
        reply["checkpoint"] = json!(self);
        reply
    }
}

/// The one form every comparison uses: the OS's real path (Windows: long names, on-disk case, native separators and
/// no `\\?\` prefix), or, for a folder that does not exist, the absolute path with `.` and `..` resolved.
fn real_folder(folder: &str) -> String {
    match std::fs::canonicalize(folder) {
        Ok(real) => strip_verbatim(&real.to_string_lossy()),
        Err(_) => resolved(folder).to_string_lossy().into_owned(),
    }
}

fn strip_verbatim(path: &str) -> String {
    if let Some(rest) = path.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{rest}")
    } else if let Some(rest) = path.strip_prefix(r"\\?\") {
        rest.to_owned()
    } else {
        path.to_owned()
    }
}

fn resolved(folder: &str) -> PathBuf {
    let absolute = std::path::absolute(folder).unwrap_or_else(|_| PathBuf::from(folder));
    let mut out = PathBuf::new();
    for part in absolute.components() {
        match part {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other),
        }
    }
    out
}

/// `folder` is `root` or strictly inside it (both real paths); Windows compares without case.
fn covers(root: &str, folder: &str) -> bool {
    if cfg!(windows) {
        let (root, folder) = (root.to_lowercase(), folder.to_lowercase());
        Path::new(&folder).starts_with(Path::new(&root))
    } else {
        Path::new(folder).starts_with(Path::new(root))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_root(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("momo-removals-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("gui-a").join("src")).unwrap();
        // The form the claims record: real, and on Windows without canonicalize's `\\?\` prefix.
        PathBuf::from(real_folder(&dir.to_string_lossy()))
    }

    fn step(state: &mut State, value: Value) -> Value {
        state.step(serde_json::from_value(value).unwrap())
    }

    #[test]
    fn covers_is_component_wise() {
        assert!(covers("/r", "/r"));
        assert!(covers("/r", "/r/a"));
        assert!(!covers("/r", "/rx/a"));
        assert!(!covers("/r/a", "/r"));
        assert!(covers("/", "/a"));
    }

    #[cfg(unix)]
    #[test]
    fn missing_folders_resolve_lexically_and_verbatim_prefixes_drop() {
        assert_eq!(
            real_folder("/momo-no-such-root/a/./b/../c"),
            PathBuf::from("/momo-no-such-root/a/c").to_string_lossy()
        );
        assert_eq!(strip_verbatim(r"\\?\C:\Users\a"), r"C:\Users\a");
        assert_eq!(strip_verbatim(r"\\?\UNC\srv\share"), r"\\srv\share");
    }

    #[test]
    fn a_claim_holds_its_worktree_and_refuses_a_second_claim_until_released() {
        let root = temp_root("claim");
        let worktree = root.join("gui-a").to_string_lossy().into_owned();
        let inner = root
            .join("gui-a")
            .join("src")
            .to_string_lossy()
            .into_owned();
        let mut state = State::default();

        let ticket = 7;
        let claim = step(
            &mut state,
            json!({ "op": "claim", "ticket": ticket, "worktree": worktree, "open": [] }),
        );
        assert_eq!(claim["claimed"], json!(true));
        assert_eq!(claim["checkpoint"]["claims"]["7"], json!(worktree));
        assert_eq!(
            step(&mut state, json!({ "op": "holds", "cwd": worktree })),
            json!(true)
        );
        assert_eq!(
            step(&mut state, json!({ "op": "holds", "cwd": inner })),
            json!(true)
        );
        assert_eq!(
            step(
                &mut state,
                json!({ "op": "holds", "cwd": root.to_string_lossy() })
            ),
            json!(false)
        );
        assert_eq!(
            step(
                &mut state,
                json!({ "op": "claim", "ticket": 8, "worktree": worktree, "open": [] })
            ),
            json!({ "claimed": false })
        );
        assert_eq!(
            step(
                &mut state,
                json!({ "op": "claimCovers", "ticket": ticket, "folders": [inner] })
            ),
            json!(true)
        );

        step(&mut state, json!({ "op": "release", "ticket": ticket }));
        assert_eq!(
            step(&mut state, json!({ "op": "holds", "cwd": worktree })),
            json!(false)
        );
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn an_open_session_inside_the_worktree_refuses_the_claim() {
        let root = temp_root("open");
        let worktree = root.join("gui-a").to_string_lossy().into_owned();
        let inner = root
            .join("gui-a")
            .join("src")
            .to_string_lossy()
            .into_owned();
        let mut state = State::default();

        let refused = step(
            &mut state,
            json!({ "op": "claim", "ticket": 1, "worktree": worktree, "open": [inner] }),
        );
        assert_eq!(refused, json!({ "claimed": false }));
        assert!(state.claims.is_empty());
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn exits_are_found_by_folder_and_survive_a_checkpoint() {
        let root = temp_root("exits");
        let worktree = root.join("gui-a").to_string_lossy().into_owned();
        let inner = root
            .join("gui-a")
            .join("src")
            .to_string_lossy()
            .into_owned();
        let mut state = State::default();

        step(
            &mut state,
            json!({ "op": "noteExit", "ticket": 1, "cwd": inner }),
        );
        let second = step(
            &mut state,
            json!({ "op": "noteExit", "ticket": 2, "cwd": root.to_string_lossy() }),
        );
        let first = 1;
        assert_eq!(
            step(&mut state, json!({ "op": "exitsIn", "folder": worktree })),
            json!([first])
        );

        let mut reopened: State = serde_json::from_value(second["checkpoint"].clone()).unwrap();
        assert_eq!(
            step(
                &mut reopened,
                json!({ "op": "exitsIn", "folder": worktree })
            ),
            json!([first])
        );
        step(&mut reopened, json!({ "op": "exited", "ticket": first }));
        assert_eq!(
            step(
                &mut reopened,
                json!({ "op": "exitsIn", "folder": worktree })
            ),
            json!([])
        );
        let _ = std::fs::remove_dir_all(root);
    }
}
