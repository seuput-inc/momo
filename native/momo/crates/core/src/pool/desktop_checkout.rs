//! The desktop owns the live, local checkout roster. git status and the bridge
//! agree on the exact instance and edit stamp before a claim can be retired.
use super::{Ctx, desktop_launch::probe};
use crate::{agentctl::service::host::canonical_local_path_key as key, sidecar::LocalLane};
use futures_util::future::join_all;
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::{HashMap, HashSet},
    path::{Component, Path, PathBuf},
    time::Duration,
};

#[derive(Default, Deserialize)]
struct Status {
    files: Vec<PathBuf>,
    #[serde(default)]
    stamps: Vec<u64>,
    #[serde(default)]
    pending: HashSet<PathBuf>,
    instance: String,
    task: Option<String>,
}

#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Place {
    toplevel: PathBuf,
    common_dir: PathBuf,
}

struct Member {
    seq: u64,
    id: String,
    title: String,
    session: Option<String>,
    cwd: String,
    lane: LocalLane,
}

#[derive(Default)]
struct Known {
    sent: Value,
    status: Status,
    place: Option<Place>,
    checked_until: u64,
    cwd: String,
    // Keep proof of a committed stamp if the retire ack got lost.
    committed: HashSet<(PathBuf, u64)>,
}

fn relative<'a>(file: &'a Path, top: &Path) -> Option<&'a Path> {
    let rel = file.strip_prefix(top).ok()?;
    (!rel.as_os_str().is_empty() && rel.components().all(|c| matches!(c, Component::Normal(_))))
        .then_some(rel)
}

impl Known {
    fn claims(&self, top: &Path) -> Vec<PathBuf> {
        let mut files = Vec::new();
        for (i, file) in self.status.files.iter().enumerate() {
            if relative(file, top).is_some()
                && !self
                    .status
                    .stamps
                    .get(i)
                    .is_some_and(|stamp| self.committed.contains(&(file.clone(), *stamp)))
            {
                files.push(file.clone());
            }
        }
        let mut pending: Vec<_> = self
            .status
            .pending
            .iter()
            .filter(|f| relative(f, top).is_some() && !files.contains(f))
            .cloned()
            .collect();
        pending.sort();
        files.extend(pending);
        files
    }

    fn update(&mut self, status: Status) {
        if self.status.instance != status.instance {
            self.sent = Value::Null;
            self.committed.clear();
        }
        self.status = status;
    }

    async fn retire(&mut self, m: &Member, top: &Path, listed: &HashSet<PathBuf>) {
        let held: HashSet<_> = self
            .status
            .files
            .iter()
            .cloned()
            .zip(self.status.stamps.iter().copied())
            .collect();
        self.committed.retain(|claim| held.contains(claim));
        let candidates = held
            .into_iter()
            .filter(|(file, _)| !self.status.pending.contains(file))
            .filter_map(|(file, stamp)| Some((relative(&file, top)?.to_path_buf(), file, stamp)));
        let mut files = Vec::new();
        for (rel, file, stamp) in candidates {
            if !listed.contains(&rel) || self.committed.contains(&(file.clone(), stamp)) {
                files.push(json!({"file":file,"stamp":stamp}));
                self.committed.insert((file, stamp));
            }
        }
        if !files.is_empty()
            && let Some(mut after) = read(
                &m.lane,
                "checkout_retire",
                json!({"instance":self.status.instance,"files":files}),
            )
            .await
        {
            after.task = self.status.task.take();
            self.update(after);
        }
    }
}

async fn read(lane: &LocalLane, method: &'static str, args: Value) -> Option<Status> {
    let raw = lane
        .bridge(method, &args, Duration::from_secs(2))
        .await
        .ok()??;
    serde_json::from_str(raw.get()).ok()
}

impl Member {
    fn matches(&self, entry: &super::state::Entry) -> bool {
        self.seq == entry.seq
            && self.id == entry.tab_id
            && entry.cwd.as_deref() == Some(&self.cwd)
            && entry.session_file == self.session
            && entry
                .local_lane
                .as_ref()
                .is_some_and(|lane| lane.same_lane(&self.lane))
    }
}

/// A peer's visibility and claims belong to this pass, independent of which
/// member receives them. Resolve the session path once, outside the pair loop.
struct Peer<'a> {
    member: &'a Member,
    known: &'a Known,
    place: &'a Place,
    hidden: bool,
    claims: Vec<PathBuf>,
}

impl<'a> Peer<'a> {
    fn new(member: &'a Member, known: &'a Known, hidden: Option<&HashSet<String>>) -> Self {
        let place = known.place.as_ref().expect("a checkout group has a place");
        let hidden = hidden.is_none_or(|paths| {
            !paths.is_empty()
                && member
                    .session
                    .as_ref()
                    .is_some_and(|s| paths.contains(&key(s)))
        });
        Self {
            member,
            known,
            place,
            hidden,
            claims: known.claims(&place.toplevel),
        }
    }

    fn row(&self, top: &Path, mine: &HashSet<&Path>) -> Value {
        let m = self.member;
        let their_top = &self.place.toplevel;
        let files: Vec<_> = self
            .claims
            .iter()
            .filter_map(|f| relative(f, their_top).map(|r| top.join(r)))
            .collect();
        let shared: Vec<_> = files
            .iter()
            .filter(|f| mine.contains(f.as_path()))
            .collect();
        let mut row = json!({"id":null,"title":"","files":files});
        if !shared.is_empty() {
            row["shared"] = json!(shared);
        }
        if !self.hidden {
            row["id"] = json!(m.id);
            row["title"] = json!(m.title);
            if let Some(path) = &m.session {
                row["sessionPath"] = json!(path)
            }
            if let Some(task) = &self.known.status.task {
                row["task"] = json!(task)
            }
            if top != their_top {
                row["worktree"] = json!(their_top);
                row["worktreeFiles"] = json!(self.claims);
            }
        }
        row
    }
}

/// A timeout keeps the last answer visible. Only a fresh stamp is evidence
/// for retirement, and all writers in one worktree share one git status.
async fn refresh_claims(
    known: &mut HashMap<u64, Known>,
    groups: &HashMap<PathBuf, Vec<&Member>>,
    git: &Value,
) {
    let members = groups.values().filter(|g| g.len() > 1).flatten().copied();
    let answers = join_all(
        members.map(|m| async move { (m, read(&m.lane, "checkout_status", json!({})).await) }),
    )
    .await;
    let mut fresh = HashMap::new();
    let mut paths: HashMap<PathBuf, HashSet<PathBuf>> = HashMap::new();
    for (m, answer) in answers {
        let Some(status) = answer else { continue };
        let k = known.get_mut(&m.seq).unwrap();
        k.update(status);
        let top = &k.place.as_ref().unwrap().toplevel;
        for file in &k.status.files {
            if !k.status.pending.contains(file)
                && let Some(rel) = relative(file, top)
            {
                paths.entry(top.clone()).or_default().insert(rel.to_owned());
            }
        }
        fresh.insert(m.seq, m);
    }
    let listings = join_all(paths.into_iter().map(|(top, paths)| async move {
        let listed = probe(
            "git.checkoutStatus",
            json!({"git":git,"toplevel":top,"paths":paths}),
        )
        .await
        .ok()?;
        Some((
            top,
            serde_json::from_value::<HashSet<PathBuf>>(listed).ok()?,
        ))
    }))
    .await
    .into_iter()
    .flatten()
    .collect::<HashMap<_, _>>();
    let mut retire = Vec::new();
    for (seq, k) in known.iter_mut() {
        if let Some(m) = fresh.get(seq)
            && let Some(place) = &k.place
            && let Some((top, listed)) = listings.get_key_value(&place.toplevel)
        {
            retire.push(k.retire(m, top, listed));
        }
    }
    join_all(retire).await;
}

async fn sweep(ctx: &Ctx, known: &mut HashMap<u64, Known>) {
    let members: Vec<_> = ctx.with(|pool| {
        pool.entries
            .iter()
            .filter(|e| {
                // A paired device's host tab edits this computer's checkout too.
                (e.win_id > 0 || e.win_id == super::peer::HOST)
                    && e.device.is_none()
                    && !e.hosted_view
                    && e.backend
                        .is_none_or(|backend| backend == crate::agent::BackendId::Omp)
                    && matches!(e.status.as_str(), "ready" | "running")
            })
            .filter_map(|e| {
                Some(Member {
                    seq: e.seq,
                    id: e.tab_id.clone(),
                    title: e.title.clone().flatten().unwrap_or_default(),
                    session: e.session_file.clone(),
                    cwd: e.cwd.clone()?,
                    lane: e.local_lane.clone()?,
                })
            })
            .collect()
    });
    let roster: HashMap<_, _> = members.iter().map(|m| (m.seq, m)).collect();
    known.retain(|seq, _| roster.contains_key(seq));
    ctx.with(|p| {
        for e in &mut p.entries {
            if !known.contains_key(&e.seq) || members.len() < 2 {
                e.checkout_peers.clear()
            }
        }
    });
    if members.len() < 2 && known.values().all(|k| k.sent.is_null()) {
        return;
    }
    let Some(git) = crate::git::project::default_git_runner().await else {
        return;
    };
    let git = json!(git);
    let now = momo_base::clock::now_ms();
    let mut places = HashMap::new();
    let mut groups: HashMap<PathBuf, Vec<&Member>> = HashMap::new();
    for m in &members {
        let k = known.entry(m.seq).or_default();
        if k.cwd != m.cwd {
            *k = Known {
                cwd: m.cwd.clone(),
                ..Default::default()
            };
        }
        if now >= k.checked_until {
            if !places.contains_key(&m.cwd) {
                let place = probe(
                    "git.checkoutPlace",
                    json!({"git":git,"cwd":m.cwd,"timeoutMs":2000}),
                )
                .await
                .ok()
                .and_then(|v| serde_json::from_value::<Place>(v).ok());
                places.insert(m.cwd.clone(), place);
            }
            k.place = places[&m.cwd].clone();
            k.checked_until = now + 30_000;
        }
        if let Some(place) = &k.place {
            groups.entry(place.common_dir.clone()).or_default().push(m);
        } else {
            ctx.with(|p| {
                if let Some(e) = p.by_seq_mut(m.seq) {
                    e.checkout_peers.clear()
                }
            });
        }
    }
    refresh_claims(known, &groups, &git).await;
    let hidden = ctx
        .with(|p| {
            crate::sessions::ipc::peer::hidden_paths(p.desktop.as_ref()?.inputs["prefs"].as_str()?)
                .ok()
        })
        .map(|paths| paths.iter().map(|s| key(s)).collect::<HashSet<_>>());
    // Status and Git calls can outlive a tab, session or lane. Recheck all
    // identities now. No yield until every recipient's payload is ready.
    let current = ctx.with(|pool| {
        pool.entries
            .iter()
            .filter_map(|entry| {
                let member = roster.get(&entry.seq)?;
                (!pool.quitting && member.matches(entry)).then_some(entry.seq)
            })
            .collect::<HashSet<_>>()
    });
    let mut sends = Vec::new();
    let mut peer_ids = HashMap::new();
    for group in groups.values() {
        let hidden = hidden.as_ref().filter(|_| group.len() > 1);
        let peers: Vec<_> = group
            .iter()
            .filter(|m| current.contains(&m.seq))
            .map(|m| Peer::new(m, &known[&m.seq], hidden))
            .collect();
        for me in &peers {
            let m = me.member;
            let k = me.known;
            let place = me.place;
            let top = &place.toplevel;
            let mine = me.claims.iter().map(PathBuf::as_path).collect();
            let mut worktree = Vec::new();
            let mut repo = Vec::new();
            let mut ids = Vec::new();
            for other in &peers {
                if m.seq == other.member.seq {
                    continue;
                }
                let row = other.row(top, &mine);
                if !other.hidden {
                    ids.push(other.member.id.clone())
                }
                if other.place.toplevel == *top {
                    worktree.push(row)
                } else {
                    repo.push(row)
                }
            }
            peer_ids.insert(m.seq, ids);
            if worktree.is_empty() && repo.is_empty() && k.sent.is_null() {
                continue;
            }
            let mut payload = json!({"toplevel":top,"commonDir":place.common_dir});
            payload["worktree"] = Value::Array(worktree);
            payload["repo"] = Value::Array(repo);
            payload["canMessage"] = Value::Bool(true);
            if payload != k.sent {
                sends.push(async move {
                    let sent = m
                        .lane
                        .bridge("checkout_peers_set", &payload, Duration::from_secs(2))
                        .await
                        .is_ok();
                    (m.seq, sent.then_some(payload))
                });
            }
        }
    }
    ctx.with(|pool| {
        for entry in &mut pool.entries {
            if let Some(ids) = peer_ids.remove(&entry.seq) {
                entry.checkout_peers = ids;
            }
        }
    });
    for (seq, result) in join_all(sends).await {
        if let Some(sent) = result {
            known.get_mut(&seq).unwrap().sent =
                if sent["worktree"] == json!([]) && sent["repo"] == json!([]) {
                    Value::Null
                } else {
                    sent
                };
        }
    }
}

// One pass at a time on this desktop's hub. A burst of writes or tab
// changes requests one more pass even when git is still answering.
thread_local! {
    static CHANGED: std::rc::Rc<tokio::sync::Notify> = Default::default();
}

pub(super) fn changed() {
    CHANGED.with(|signal| signal.notify_one());
}

pub(super) fn start(ctx: &Ctx) {
    let delay = std::env::var_os("MOMO_TEST_MOMO_HOME")
        .filter(|s| !s.is_empty())
        .and_then(|_| {
            std::env::var("MOMO_TEST_CHECKOUT_PEERS_MS")
                .ok()?
                .parse::<u64>()
                .ok()
        })
        .filter(|v| *v >= 100)
        .unwrap_or(10_000);
    let ctx = ctx.clone();
    let signal = CHANGED.with(Clone::clone);
    super::spawn(async move {
        let mut known = HashMap::new();
        while ctx.out.open() && !ctx.with(|p| p.quitting) {
            tokio::select! {
                _=tokio::time::sleep(Duration::from_millis(delay))=>{},
                _=signal.notified()=>tokio::time::sleep(Duration::from_millis(250)).await,
            }
            if !ctx.out.open() || ctx.with(|p| p.quitting) {
                break;
            }
            sweep(&ctx, &mut known).await;
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn desktop_and_paired_host_receive_each_others_checkout_claims() {
        use crate::pool::{desktop_resume, peer::HOST, state::Entry};
        let (_profile, ctx) = desktop_resume::test_desktop_without_omp();
        ctx.with(|p| {
            let mut host = Entry::new(
                p.next_seq(),
                "hosted".into(),
                HOST,
                "agent".into(),
                "ready".into(),
            );
            host.cwd = p.entries[0].cwd.clone();
            p.entries.push(host);
        });
        let mut known = HashMap::new();
        let mut lanes = Vec::new();
        for (tab, file, other) in [("held", "local", "paired"), ("hosted", "paired", "local")] {
            let id = format!("checkout-host-{tab}");
            let (task, seen) = crate::sidecar::register_test_bridge_lane(&id);
            ctx.name_lane(tab, Some(id.clone()));
            crate::sidecar::unregister_test_lane(&id);
            lanes.push((tab, other, task, seen));
            // The test bridges return no fresh status. Keep the last confirmed claim.
            ctx.with(|p| {
                let e = p.entry(tab).unwrap();
                let cwd = e.cwd.clone().unwrap();
                let top = PathBuf::from(&cwd);
                known.insert(
                    e.seq,
                    Known {
                        cwd,
                        status: Status {
                            files: vec![top.join(file)],
                            ..Default::default()
                        },
                        place: Some(Place {
                            toplevel: top,
                            common_dir: "common".into(),
                        }),
                        checked_until: u64::MAX,
                        ..Default::default()
                    },
                );
            });
        }
        sweep(&ctx, &mut known).await;
        for (tab, other, task, mut seen) in lanes {
            assert_eq!(seen.try_recv().unwrap().0, "checkout_status");
            let (method, params) = seen.try_recv().unwrap();
            assert_eq!(method, "checkout_peers_set");
            assert_eq!(
                params["worktree"][0]["files"],
                json!([Path::new("/work").join(other)])
            );
            ctx.name_lane(tab, None);
            task.await.unwrap();
        }
    }

    #[tokio::test]
    async fn hidden_checkout_identity_is_withheld_without_losing_file_protection() {
        let id = "checkout-private";
        let (task, _) = crate::sidecar::register_test_bridge_lane(id);
        let m = Member {
            seq: 1,
            id: id.into(),
            title: "private".into(),
            session: Some("private.jsonl".into()),
            cwd: "their".into(),
            lane: crate::sidecar::local_lane(id).unwrap(),
        };
        crate::sidecar::unregister_test_lane(id);
        let mut entry =
            crate::pool::state::Entry::new(m.seq, m.id.clone(), 1, "agent".into(), "ready".into());
        entry.cwd = Some(m.cwd.clone());
        entry.local_lane = Some(m.lane.clone());
        entry.session_file = m.session.clone();
        assert!(m.matches(&entry));
        entry.seq += 1;
        assert!(!m.matches(&entry));
        entry.seq = m.seq;
        entry.session_file = None;
        assert!(!m.matches(&entry));
        entry.session_file = m.session.clone();
        entry.local_lane = None;
        assert!(!m.matches(&entry));
        let their = Path::new("their");
        let top = Path::new("mine");
        let mut other = Known {
            place: Some(Place {
                toplevel: their.into(),
                common_dir: "common".into(),
            }),
            ..Default::default()
        };
        other.status.files.push(their.join("file"));
        other.status.task = Some("private task".into());
        let file = top.join("file");
        let mine = HashSet::from([file.as_path()]);
        let paths = HashSet::from([key("./private.jsonl")]);
        let hidden = Peer::new(&m, &other, Some(&paths)).row(top, &mine);
        assert_eq!(hidden, Peer::new(&m, &other, None).row(top, &mine));
        assert_eq!(
            hidden,
            json!({"id":null,"title":"","files":[top.join("file")],"shared":[top.join("file")]})
        );
        let visible = Peer::new(&m, &other, Some(&HashSet::new())).row(top, &mine);
        assert_eq!(visible["id"], id);
        assert_eq!(visible["sessionPath"], "private.jsonl");
        assert_eq!(visible["worktreeFiles"], json!([their.join("file")]));
        drop(m);
        task.await.unwrap();
    }

    #[test]
    fn pending_and_newer_stamps_survive_committed_checkout_claims() {
        let top = Path::new("root");
        let file = top.join("src");
        let mut k = Known::default();
        k.update(Status {
            files: vec![file.clone(), top.join("../outside")],
            stamps: vec![1, 2],
            ..Default::default()
        });
        k.committed.insert((file.clone(), 1));
        assert!(k.claims(top).is_empty());
        k.status.pending.insert(file.clone());
        assert_eq!(k.claims(top), std::slice::from_ref(&file));
        k.status.pending.clear();
        k.status.stamps[0] = 3;
        assert_eq!(k.claims(top), std::slice::from_ref(&file));
        k.update(Status {
            instance: "next".into(),
            files: vec![file.clone()],
            stamps: vec![1],
            ..Default::default()
        });
        assert_eq!(k.claims(top), [file]);
    }
}
