//! Bots on paired computers (orca-bots-remote; the owner's decision of 27 Nov 2026, Orca's
//! `src/main/bots/bot-registry.ts:1-60` keeps a bot on the computer that made it). A bot lives and runs on one
//! computer: its folder, memory, schedules and items stay in that computer's registry. That computer shares its bots
//! and items with the devices paired to it; each device keeps the last copy of every host's and sends its changes to
//! the host that owns the bot (`botsCommand`), whose answer is the next copy. Nothing is replicated and nothing is
//! written on the device.
//!
//! What crosses is versioned as the session list is (`shared/session-list-delta.ts`, `SessionListShare`): the whole
//! copy `{version, state}`, or a change `{base, version, set, remove}` by id, so a change crosses as the rows it touched
//! and a device that missed one (its copy is not at `base`) reads the whole copy again.

use std::collections::{BTreeMap, HashMap};
use std::fs::{File, OpenOptions};
use std::io::{Read, Write};
use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use super::super::types::RunOutcome;
use crate::agentctl::journal::bots::BotRecord;
use crate::agentctl::journal::rooms::{MESSAGES_KEPT, RoomLayout, recent_request};
use crate::agentctl::journal::{Clock, read_array, stringify, write_text};

// Between whole seeds, a crash can recover this much of the compact feed. Past it the host
// must reconnect unless a clean disconnect saved the latest seed; a warm delta never checkpoints.
const PATCH_BYTES: usize = 4 * 1024 * 1024;

/// One kind of row that crosses: a bot, or an item.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Bots,
    Items,
}

/// A computer's bots and items by id, in the order its state lists them.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Rows {
    bots: Vec<(String, Value)>,
    items: Vec<(String, Value)>,
}

fn copy_row(row: &Value, kind: Kind) -> Value {
    if kind == Kind::Bots {
        peer_bot(row.clone())
    } else {
        row.clone()
    }
}

fn shared_opener_ref(value: &str) -> bool {
    value.ends_with(".jsonl")
        || value
            .get(..9)
            .is_some_and(|prefix| prefix.eq_ignore_ascii_case("momo-wsl:"))
        || crate::schedules::rules::native_session_id(value)
}

fn shared_saved_worker_ref(value: &str) -> bool {
    value.ends_with(".jsonl")
        || value.starts_with("momo-journal:")
        || value.starts_with("direct:")
        || value
            .get(..9)
            .is_some_and(|prefix| prefix.eq_ignore_ascii_case("momo-wsl:"))
}

pub(super) fn peer_bot(mut row: Value) -> Value {
    if let Some(fields) = row.as_object_mut() {
        // Keep the host-authoritative `workers` list so paired peers receive the exact same
        // BotWorker schema as local views (#140). Also keep `workerLinks` derived from it so
        // older paired peers still reading `workerLinks` remain wire-compatible.
        let links_source = fields.get("workers").or_else(|| fields.get("workerLinks"));
        if let Some(Value::Array(workers)) = links_source {
            let links: Vec<Value> = workers
                .iter()
                .filter_map(|worker| {
                    let session = worker["session"].as_str().filter(|s| !s.is_empty())?;
                    let opener = worker["openedBySession"]
                        .as_str()
                        .filter(|o| shared_opener_ref(o))?;
                    let tab_id = worker["tabId"].as_str().filter(|id| !id.is_empty());
                    (tab_id.is_some() || shared_saved_worker_ref(session)).then(|| match tab_id {
                        Some(tab_id) => {
                            json!({"session": session, "openedBySession": opener, "tabId": tab_id})
                        }
                        None => json!({"session": session, "openedBySession": opener}),
                    })
                })
                .collect();
            fields.insert("workerLinks".into(), Value::Array(links));
        }
        for key in [
            "picture",
            "launch",
            "skillProjects",
            "hostMcp",
            "legacyPeerRequest",
            "chatHome",
            "chatPins",
        ] {
            fields.remove(key);
        }
    }
    row
}

fn rows_of(list: Option<&Value>, kind: Kind) -> Vec<(String, Value)> {
    list.and_then(Value::as_array)
        .map(|rows| {
            rows.iter()
                .filter_map(|row| Some((row.get("id")?.as_str()?.to_owned(), copy_row(row, kind))))
                .collect()
        })
        .unwrap_or_default()
}

fn values(rows: &[(String, Value)]) -> Vec<Value> {
    rows.iter().map(|(_, row)| row.clone()).collect()
}

/// What turns `before` into `after`: the rows new or different, and the ids no longer there.
fn diff(before: &[(String, Value)], after: &[(String, Value)]) -> (Vec<Value>, Vec<String>) {
    let set = after
        .iter()
        .filter(|(id, row)| !before.iter().any(|(old, was)| old == id && was == row))
        .map(|(_, row)| row.clone())
        .collect();
    let remove = before
        .iter()
        .filter(|(id, _)| !after.iter().any(|(new, _)| new == id))
        .map(|(id, _)| id.clone())
        .collect();
    (set, remove)
}

/// `rows` with `remove` gone and `set` in place (a new id goes last, as a host lists a new row).
fn apply(rows: &mut Vec<(String, Value)>, kind: Kind, set: Option<&Value>, remove: Option<&Value>) {
    let gone: Vec<&str> = remove
        .and_then(Value::as_array)
        .map(|ids| ids.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    rows.retain(|(id, _)| !gone.contains(&id.as_str()));
    for row in set.and_then(Value::as_array).into_iter().flatten() {
        let Some(id) = row.get("id").and_then(Value::as_str) else {
            continue;
        };
        match rows.iter_mut().find(|(known, _)| known == id) {
            Some(slot) => slot.1 = copy_row(row, kind),
            None => rows.push((id.to_owned(), copy_row(row, kind))),
        }
    }
}

impl Rows {
    /// The rows of a `BotsState` (its rooms stay on their computer).
    pub fn of(state: &Value) -> Rows {
        Rows {
            bots: rows_of(state.get("bots"), Kind::Bots),
            items: rows_of(state.get("items"), Kind::Items),
        }
    }

    pub fn state(&self) -> Value {
        json!({ "bots": values(&self.bots), "items": values(&self.items) })
    }

    fn has(&self, kind: Kind, id: &str) -> bool {
        let rows = match kind {
            Kind::Bots => &self.bots,
            Kind::Items => &self.items,
        };
        rows.iter().any(|(known, _)| known == id)
    }
}

/// `a` comes before `b` of the same run (`epoch.n`); versions of two runs are never compared.
fn older(a: &str, b: &str) -> bool {
    let (Some((epoch_a, n_a)), Some((epoch_b, n_b))) = (a.rsplit_once('.'), b.rsplit_once('.'))
    else {
        return false;
    };
    epoch_a == epoch_b
        && matches!((n_a.parse::<u64>(), n_b.parse::<u64>()), (Ok(x), Ok(y)) if x < y)
}

/// What this computer shares with its paired devices: its rows at a version (`epoch.n`, a new epoch each run, so a
/// copy of another run never matches).
pub struct Share {
    epoch: String,
    n: u64,
    rows: Option<Rows>,
}

impl Share {
    pub fn new(epoch: String) -> Share {
        Share {
            epoch,
            n: 0,
            rows: None,
        }
    }

    fn version(&self) -> String {
        format!("{}.{}", self.epoch, self.n)
    }

    /// Takes this computer's state as it is now: the change devices get, None when nothing changed or nothing was
    /// shared before (a device reads the whole copy as its link comes up).
    pub fn take(&mut self, state: &Value) -> Option<Value> {
        let rows = Rows::of(state);
        let held = self.rows.as_ref();
        if held == Some(&rows) {
            return None;
        }
        let base = self.version();
        self.n += 1;
        let change = held.map(|held| {
            let (bots, bots_gone) = diff(&held.bots, &rows.bots);
            let (items, items_gone) = diff(&held.items, &rows.items);
            json!({
                "base": base,
                "version": self.version(),
                "set": { "bots": bots, "items": items },
                "remove": { "bots": bots_gone, "items": items_gone },
            })
        });
        self.rows = Some(rows);
        change
    }

    /// The whole copy at its version (`{version, state}`); call `take` first.
    pub fn whole(&self) -> Value {
        json!({
            "version": self.version(),
            "state": self.rows.as_ref().map(Rows::state).unwrap_or_else(|| Rows::default().state()),
        })
    }
}

/// Kept apart from v1 item histories. A feed delta changes only its named rows and counts.
#[derive(Clone, Debug, serde::Deserialize, serde::Serialize)]
struct Feed {
    version: String,
    open: Map<String, Value>,
    counts: Map<String, Value>,
}

/// A paired host's bots as this computer last heard them.
#[derive(Clone, Debug, Default)]
pub struct HostCopy {
    pub name: String,
    pub online: bool,
    /// Its rows were read since its link came up: until then they are what it had when it went away.
    heard: bool,
    version: String,
    rows: Rows,
    feed: Option<Feed>,
    feed_dirty: bool,
    /// Its groups as this computer shows them (`rooms_shared::from_host`); None: it shares none (an older Momo).
    pub rooms: Option<Vec<Value>>,
}

/// Paired hosts' last genuine v1 rows and compact feeds, read offline after a relaunch.
#[derive(Default)]
pub struct Copies {
    file: Option<PathBuf>,
    hosts: BTreeMap<String, HostCopy>,
    patch_bytes: usize,
}

impl Copies {
    /// The copies kept in `file` (None: memory only); a damaged entry is left out.
    pub fn load(file: Option<PathBuf>) -> Copies {
        let mut legacy = false;
        let hosts = file
            .as_deref()
            .map(read_array)
            .unwrap_or_default()
            .into_iter()
            .filter_map(|mut entry| {
                legacy |= entry["state"]["bots"]
                    .as_array()
                    .is_some_and(|bots| bots.iter().any(|bot| bot.get("picture").is_some()));
                let feed = entry
                    .get_mut("feed")
                    .and_then(|v| serde_json::from_value(v.take()).ok());
                let rooms = entry
                    .get_mut("rooms")
                    .and_then(|v| serde_json::from_value(v.take()).ok());
                let text = |key: &str| entry.get(key)?.as_str().map(str::to_owned);
                Some((
                    text("device")?,
                    HostCopy {
                        name: text("name")?,
                        online: false,
                        heard: false,
                        version: text("version")?,
                        rows: Rows::of(entry.get("state")?),
                        feed,
                        feed_dirty: false,
                        rooms,
                    },
                ))
            })
            .collect();
        let mut copies = Copies {
            hosts,
            ..Copies::default()
        };
        if let Some(path) = &file {
            match File::open(path.with_extension("feed-deltas")) {
                Ok(log) => {
                    if !copies.restore_patches(log) {
                        for copy in copies.hosts.values_mut() {
                            copy.feed = None;
                        }
                    }
                    legacy = true;
                }
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => {
                    eprintln!("[bots] paired feed patches unreadable: {error}");
                    for copy in copies.hosts.values_mut() {
                        copy.feed = None;
                    }
                }
            }
        }
        copies.file = file;
        if legacy {
            copies.save();
        }
        copies
    }

    fn restore_patches(&mut self, log: File) -> bool {
        let mut bytes = Vec::new();
        if log
            .take((PATCH_BYTES + 1) as u64)
            .read_to_end(&mut bytes)
            .is_err()
            || bytes.len() > PATCH_BYTES
            || !bytes.is_empty() && !bytes.ends_with(b"\n")
        {
            return false;
        }
        for line in bytes.split(|b| *b == b'\n').filter(|line| !line.is_empty()) {
            let Ok((device, delta)) = serde_json::from_slice::<(String, Value)>(line) else {
                return false;
            };
            if delta["kind"] != "delta" {
                return false;
            }
            let Some(feed) = self.host(&device).and_then(|copy| copy.feed.as_ref()) else {
                continue;
            };
            if delta["base"].as_str() != Some(&feed.version) {
                // Replacing the snapshot and removing the previous journal is not atomic.
                let Some(version) = delta["version"].as_str() else {
                    return false;
                };
                if version == feed.version
                    || older(version, &feed.version)
                    || version.rsplit_once('.').map(|v| v.0)
                        != feed.version.rsplit_once('.').map(|v| v.0)
                {
                    continue;
                }
                return false;
            }
            if !self.feed(&device, "", false, &delta) {
                return false;
            }
        }
        true
    }

    fn append_patch(&mut self, device: &str, delta: &Value) {
        let Some(file) = &self.file else { return };
        if self.patch_bytes > PATCH_BYTES {
            return;
        }
        let mut line = serde_json::to_vec(&(device, delta)).expect("JSON values serialize");
        line.push(b'\n');
        self.patch_bytes = self.patch_bytes.saturating_add(line.len());
        let mut options = OpenOptions::new();
        options.append(true).create(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let bytes: &[u8] = if self.patch_bytes > PATCH_BYTES {
            b"!\n"
        } else {
            &line
        };
        if let Err(error) = options
            .open(file.with_extension("feed-deltas"))
            .and_then(|mut f| f.write_all(bytes))
        {
            eprintln!("[bots] paired feed patch not saved: {error}");
        }
    }

    fn save(&mut self) {
        let Some(file) = &self.file else { return };
        let entries: Vec<Value> = self
            .hosts
            .iter()
            .map(|(device, copy)| {
                let mut entry = json!({ "device": device, "name": copy.name, "version": copy.version, "state": copy.rows.state() });
                if let Some(feed) = &copy.feed {
                    entry["feed"] = json!(feed);
                }
                if let Some(rooms) = &copy.rooms {
                    entry["rooms"] = json!(rooms);
                }
                entry
            })
            .collect();
        if let Err(error) = write_text(file, &stringify(entries), Some(0o600)) {
            eprintln!("[bots] paired hosts' bots not saved: {error}");
        } else {
            match std::fs::remove_file(file.with_extension("feed-deltas")) {
                Ok(()) => self.patch_bytes = 0,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => self.patch_bytes = 0,
                Err(error) => eprintln!("[bots] old paired feed patches not removed: {error}"),
            }
            for copy in self.hosts.values_mut() {
                copy.feed_dirty = false;
            }
        }
    }

    /// Applies what `device` sent: its whole copy, a change of the copy held, or (no change) its name and link. False
    /// when the change is made on a version this copy does not hold: the whole copy is read again.
    pub fn apply(
        &mut self,
        device: &str,
        name: &str,
        online: bool,
        change: Option<&Value>,
    ) -> bool {
        let Some(change) = change else {
            if let Some(copy) = self.hosts.get_mut(device) {
                copy.name = name.to_owned();
                copy.heard &= online && copy.online;
                copy.online = online;
                if !online && copy.feed_dirty {
                    copy.feed_dirty = false;
                    self.save();
                }
            }
            return true;
        };
        let version = change.get("version").and_then(Value::as_str).unwrap_or("");
        if let Some(state) = change.get("state") {
            let behind = self
                .hosts
                .get(device)
                .is_some_and(|copy| older(version, &copy.version));
            if behind {
                // A read that answers behind a change already applied keeps the newer copy.
                if let Some(copy) = self.hosts.get_mut(device) {
                    copy.name = name.to_owned();
                    copy.online = online;
                    copy.heard = online;
                }
                return true;
            }
            let copy = self.hosts.entry(device.to_owned()).or_default();
            copy.name = name.to_owned();
            copy.online = online;
            copy.heard = online;
            copy.version = version.to_owned();
            copy.rows = Rows::of(state);
            if change["legacyOnly"] == true {
                copy.feed = None;
                copy.rooms = None;
            }
            self.save();
            return true;
        }
        let base = change.get("base").and_then(Value::as_str).unwrap_or("");
        let Some(copy) = self
            .hosts
            .get_mut(device)
            .filter(|copy| copy.version == base && !version.is_empty())
        else {
            return false;
        };
        let (set, remove) = (change.get("set"), change.get("remove"));
        apply(
            &mut copy.rows.bots,
            Kind::Bots,
            set.and_then(|set| set.get("bots")),
            remove.and_then(|remove| remove.get("bots")),
        );
        apply(
            &mut copy.rows.items,
            Kind::Items,
            set.and_then(|set| set.get("items")),
            remove.and_then(|remove| remove.get("items")),
        );
        copy.version = version.to_owned();
        copy.name = name.to_owned();
        copy.online = online;
        copy.heard = online;
        self.save();
        true
    }

    pub fn feed(&mut self, device: &str, name: &str, online: bool, reply: &Value) -> bool {
        let (Some(version), Some(counts)) =
            (reply["version"].as_str(), reply["counts"].as_object())
        else {
            return false;
        };
        match reply["kind"].as_str() {
            Some("seed") => {
                let (Some(open), Some(_)) = (reply["open"].as_array(), reply["bots"].as_array())
                else {
                    return false;
                };
                let open = open
                    .iter()
                    .filter_map(|row| Some((row["id"].as_str()?.to_owned(), row.clone())))
                    .collect();
                let copy = self.hosts.entry(device.to_owned()).or_default();
                copy.name = name.to_owned();
                copy.online = online;
                copy.heard = online;
                copy.rows.bots = rows_of(reply.get("bots"), Kind::Bots);
                copy.rooms = super::rooms_shared::from_host(reply.get("rooms"), device);
                copy.feed = Some(Feed {
                    version: version.to_owned(),
                    open,
                    counts: counts.clone(),
                });
                copy.feed_dirty = false;
                self.save();
            }
            Some("delta") => {
                let Some(copy) = self.hosts.get_mut(device) else {
                    return false;
                };
                let Some(feed) = &mut copy.feed else {
                    return false;
                };
                if reply["base"].as_str() != Some(&feed.version) {
                    return false;
                }
                copy.online = online;
                copy.heard = online;
                if version != feed.version {
                    let (Some(remove), Some(set)) =
                        (reply["remove"].as_array(), reply["set"].as_array())
                    else {
                        return false;
                    };
                    if remove.iter().any(|id| !id.is_string())
                        || set.iter().any(|row| !row["id"].is_string())
                    {
                        return false;
                    }
                    for id in remove.iter().filter_map(Value::as_str) {
                        feed.open.remove(id);
                    }
                    for row in set {
                        if let Some(id) = row["id"].as_str() {
                            feed.open.insert(id.to_owned(), row.clone());
                        }
                    }
                    feed.counts.extend(counts.clone());
                    version.clone_into(&mut feed.version);
                    copy.feed_dirty = true;
                    self.append_patch(device, reply);
                }
            }
            _ => return false,
        }
        true
    }

    pub fn cached(&self, device: &str, legacy: bool) -> Option<Value> {
        let copy = self.host(device)?;
        if !legacy && let Some(feed) = &copy.feed {
            let mut seed = json!({
                "protocol": 2, "kind": "seed", "version": feed.version, "counts": feed.counts,
                "open": feed.open.values().collect::<Vec<_>>(), "bots": values(&copy.rows.bots)
            });
            if let Some(rooms) = &copy.rooms {
                seed["rooms"] = json!(rooms);
            }
            return Some(json!({ "feed": seed }));
        }
        (!copy.version.is_empty())
            .then(|| json!({"legacy":{"version":copy.version,"state":copy.rows.state()}}))
    }

    pub fn sources(&self) -> Vec<Value> {
        self.hosts
            .iter()
            .map(|(device, copy)| json!({"device":device,"name":copy.name,"online":copy.online}))
            .collect()
    }

    /// A host no longer paired: its copy goes.
    pub fn forget(&mut self, device: &str) -> bool {
        let gone = self.hosts.remove(device).is_some();
        if gone {
            self.save();
        }
        gone
    }

    /// The host whose copy holds the bot or item `id`.
    pub fn owner(&self, kind: Kind, id: &str) -> Option<String> {
        self.owners(kind, id).next().map(str::to_owned)
    }

    pub(super) fn owners<'a>(&'a self, kind: Kind, id: &'a str) -> impl Iterator<Item = &'a str> {
        self.hosts
            .iter()
            .filter(move |(_, copy)| {
                (kind == Kind::Items
                    && copy
                        .feed
                        .as_ref()
                        .is_some_and(|feed| feed.open.contains_key(id)))
                    || copy.rows.has(kind, id)
            })
            .map(|(device, _)| device.as_str())
    }

    /// Every host's groups: the host's id, its name and the group.
    pub fn rooms(&self) -> impl Iterator<Item = (&str, &str, &Value)> {
        self.hosts.iter().flat_map(|(device, copy)| {
            let rooms = copy.rooms.iter().flatten();
            rooms.map(move |room| (device.as_str(), copy.name.as_str(), room))
        })
    }

    /// Groups whose localized roster identifies this computer's bot, even before its first question.
    pub(super) fn rooms_of<'a>(
        &'a self,
        bot: &'a str,
    ) -> impl Iterator<Item = (&'a str, &'a str, &'a Value)> {
        self.rooms().filter(move |(_, _, room)| {
            room["roster"].as_array().is_some_and(|roster| {
                roster
                    .iter()
                    .any(|member| member["id"] == bot && member.get("device").is_none())
            })
        })
    }

    /// The group `id` of the host `device`.
    pub fn room(&self, device: &str, id: &str) -> Option<&Value> {
        let rooms = self.host(device)?.rooms.as_ref()?;
        rooms.iter().find(|room| room["id"] == id)
    }

    /// The host of the bot `id` and its name.
    pub fn named(&self, id: &str) -> Option<(String, String)> {
        self.hosts.iter().find_map(|(device, copy)| {
            let (_, bot) = copy.rows.bots.iter().find(|(known, _)| known == id)?;
            Some((device.clone(), bot["name"].as_str()?.to_owned()))
        })
    }

    /// A copy is current only after the host has shared its rows on this connection.
    fn current(&self, device: &str) -> Option<&HostCopy> {
        self.host(device).filter(|copy| copy.online && copy.heard)
    }

    pub(super) fn current_bots(&self, device: &str) -> Option<Vec<(&str, &str)>> {
        self.current(device)?
            .rows
            .bots
            .iter()
            .map(|(id, row)| Some((id.as_str(), row["name"].as_str()?)))
            .collect()
    }

    /// The rows of the open items the bot `bot` has on `device`, as that host shows them now.
    pub fn open_items(&self, device: &str, bot: &str) -> Option<Vec<Value>> {
        let copy = self.current(device)?;
        let rows: Vec<&Value> = match &copy.feed {
            Some(feed) => feed.open.values().collect(),
            None => copy.rows.items.iter().map(|(_, row)| row).collect(),
        };
        let of_bot = rows.into_iter().filter(|row| row["bot"] == bot);
        Some(of_bot.cloned().collect())
    }

    /// The copy of paired host `device`.
    pub fn host(&self, device: &str) -> Option<&HostCopy> {
        self.hosts.get(device)
    }

    pub fn has_chat(&self, device: &str, session: &str, folder: &str) -> bool {
        self.host(device).is_some_and(|host| {
            host.rows.bots.iter().any(|(_, bot)| {
                bot["folder"].as_str() == Some(folder)
                    || bot["home"].as_str() == Some(session)
                    || bot["sessions"].as_array().is_some_and(|chats| {
                        chats.iter().any(|chat| chat.as_str() == Some(session))
                    })
            })
        })
    }

    pub(super) fn bot_rows(&self) -> impl Iterator<Item = (&str, &HostCopy, &Value)> {
        self.hosts.iter().flat_map(|(device, copy)| {
            copy.rows
                .bots
                .iter()
                .map(move |(_, bot)| (device.as_str(), copy, bot))
        })
    }

    /// A paired host's bot by its id, else its name (any case): its host and its row.
    pub fn bot(&self, key: &str) -> Option<(String, Value)> {
        let named = |bot: &Value| {
            bot.get("name")
                .and_then(Value::as_str)
                .is_some_and(|name| name.to_lowercase() == key.to_lowercase())
        };
        self.bot_rows()
            .find(|(_, _, bot)| bot.get("id").and_then(Value::as_str) == Some(key))
            .or_else(|| self.bot_rows().find(|(_, _, bot)| named(bot)))
            .map(|(device, _, bot)| (device.to_owned(), bot.clone()))
    }

    /// Every paired host whose copy holds a bot named `name` (any case), with the name that host goes by.
    pub fn hosts_of_bot(&self, name: &str) -> Vec<(String, String)> {
        let wanted = name.to_lowercase();
        self.hosts
            .iter()
            .filter(|(_, copy)| {
                copy.rows.bots.iter().any(|(_, bot)| {
                    bot.get("name")
                        .and_then(Value::as_str)
                        .is_some_and(|name| name.to_lowercase() == wanted)
                })
            })
            .map(|(device, copy)| (device.clone(), copy.name.clone()))
            .collect()
    }

    /// The bot of paired host `device` whose chats run in `folder` (a tab of that host in it is one of its chats).
    pub fn bot_in_folder(&self, device: &str, folder: &str) -> Option<Value> {
        self.hosts
            .get(device)?
            .rows
            .bots
            .iter()
            .map(|(_, bot)| bot)
            .find(|bot| bot.get("folder").and_then(Value::as_str) == Some(folder))
            .cloned()
    }

    /// `BotsState.remote`: each host's copy with its name and whether its link is up.
    pub fn json(&self) -> Vec<Value> {
        self.hosts
            .iter()
            .map(|(device, copy)| {
                let mut value = copy.rows.state();
                value["device"] = json!(device);
                value["name"] = json!(copy.name);
                value["online"] = json!(copy.online);
                value
            })
            .collect()
    }
}

/// A group on a paired device that asked one of this computer's bots (`roomAsk`): the bot's post to it goes back there.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AskedRoom {
    pub bot: String,
    pub room: String,
    pub name: String,
    pub device: String,
    pub device_name: String,
    /// Its questions, oldest first (the newest `ASKED_KEPT`).
    pub turns: Vec<AskedTurn>,
}

/// How many questions of one group are remembered for one bot.
const ASKED_KEPT: usize = 16;
/// A chat idle this long after an outcome began no other turn: a question it was asked while busy is over too.
const QUIET_MS: f64 = 3_000.0;
/// A chat idle this long without any outcome lost the question.
const QUIET_LOST_MS: f64 = 60_000.0;

/// One question of a device's group to a bot of this computer, and what became of it in the chat it went to.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AskedTurn {
    /// The question's mail, by which the device knows it.
    pub mail: String,
    pub chat: String,
    /// `chat` is the bot's own for that group, not its home chat (`AwayAsk`).
    pub room_chat: bool,
    pub at: f64,
    /// A relaunch waits for the device that owns the question to confirm that it is still open.
    #[serde(skip)]
    pub restored: bool,
    pub retried: bool,
    pub collect_posts: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub origin: Option<crate::agentctl::journal::rooms::GroupOrigin>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub followup: bool,
    /// The room owner may have missed the one-way post event. Return the same ids on its status read.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub posts: Vec<Value>,
    /// Successful cards so far, even before a post or the first status read.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub pending_ui: Vec<Value>,
    #[serde(skip_serializing_if = "RoomLayout::is_empty")]
    pub pending_layout: RoomLayout,
    /// Its final receipt must survive loss of the response too.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub result: Option<Value>,
    /// The chat's last outcome when it was handed over, or as `look` last saw it.
    #[serde(skip)]
    pub last: Option<RunOutcome>,
    /// The first outcome in a restored tab can belong to the preceding question.
    #[serde(skip)]
    pub observed: bool,
    /// How many of its turns can still be the one that answers: one handed over while a turn ran reads it in that
    /// turn or in the next.
    #[serde(skip)]
    pub turns: u8,
    /// The turn that runs until another outcome shows is surely this question's: the chat was idle at the hand-over.
    #[serde(skip)]
    pub own: bool,
    /// It is or was handed to the chat's tab; until then it only waits in the outbox.
    pub sent: bool,
    /// The chat took it.
    pub taken: bool,
    pub stopped: bool,
    /// The bot posted for it, in the turn that runs until `changed`.
    pub posted: bool,
    /// An outcome came since it was handed over (or since its last post).
    #[serde(skip)]
    pub changed: bool,
    /// Since when the chat is idle.
    #[serde(skip)]
    pub quiet: Option<f64>,
    pub over: bool,
}

/// Whether a question's turn is over.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Fate {
    Open,
    Over,
    Lost,
}

impl AskedTurn {
    /// Keep exactly the post the one-way event carries, without its route. A poll binds the route
    /// to the authenticated question and reuses the id even when the event already arrived.
    pub(super) fn keep_post(&mut self, post: &Value) -> bool {
        if !self.collect_posts || self.posts.len() >= MESSAGES_KEPT {
            return false;
        }
        let mut kept = json!({"id":post["id"], "text":post["text"]});
        for key in ["uiMessages", "uiOffsets", "roomPictures", "directUi"] {
            if let Some(value) = post.get(key) {
                kept[key] = value.clone();
            }
        }
        self.posts.push(kept);
        true
    }

    pub(super) fn needs_confirmation(&self) -> bool {
        self.restored || self.room_chat && self.collect_posts && !self.taken
    }

    pub(super) fn recent(&self, now: f64) -> bool {
        recent_request(self.at, now)
    }

    /// Sees the chat's last outcome: another one than before is a turn that ended.
    pub fn look(&mut self, last: Option<&RunOutcome>) {
        if self.restored && !self.observed {
            self.observed = true;
            self.last = last.cloned();
        }
        if self.sent && self.last.as_ref() != last {
            self.last = last.cloned();
            self.turns = self.turns.saturating_sub(1);
            self.own = false;
            self.changed = true;
        }
    }

    /// Whether the chat can still answer it.
    fn live(&self) -> bool {
        self.sent && self.turns > 0
    }

    /// What became of it, `idle` being whether its chat runs nothing at `now`.
    pub fn fate(&mut self, last: Option<&RunOutcome>, idle: bool, now: f64) -> Fate {
        self.look(last);
        let quiet = if idle {
            now - *self.quiet.get_or_insert(now)
        } else {
            self.quiet = None;
            -1.0
        };
        let fate = if self.over
            || self.sent && self.turns == 0
            || self.changed && (self.posted || quiet >= QUIET_MS)
        {
            Fate::Over
        } else if quiet >= QUIET_LOST_MS {
            Fate::Lost
        } else {
            Fate::Open
        };
        self.over = fate != Fate::Open;
        fate
    }
}

/// What this computer shares, what it holds of its hosts', and the devices' groups its bots were asked in.
pub struct Across {
    pub share: Share,
    pub copies: Copies,
    /// Routes and receipts, never the remote room or the question's contents.
    pub asked: Vec<AskedRoom>,
    pub(super) followups: Vec<super::room_followup::Pending>,
    asked_file: Option<PathBuf>,
    clock: Clock,
}

impl Across {
    /// A new run's (its versions start a new epoch), over the copies kept in `file`.
    pub fn started(file: Option<PathBuf>, clock: Clock) -> Across {
        let asked_file = file
            .as_ref()
            .map(|path| path.with_file_name("room-asks.json"));
        let now = clock();
        let mut followups = Vec::new();
        let asked = asked_file
            .as_deref()
            .map(read_array)
            .unwrap_or_default()
            .into_iter()
            .filter_map(|row| {
                if row.get("followupId").is_some() {
                    if let Ok(input) = serde_json::from_value::<super::room_followup::Pending>(row)
                        && recent_request(input.at, now)
                    {
                        followups.push(input);
                    }
                    return None;
                }
                let mut room: AskedRoom = serde_json::from_value(row).ok()?;
                room.turns.retain_mut(|turn| {
                    turn.restored = true;
                    turn.turns = u8::from(turn.sent && !turn.over && !turn.stopped);
                    turn.room_chat && turn.recent(now)
                });
                (!room.turns.is_empty()).then_some(room)
            })
            .collect();
        Across {
            share: Share::new(super::bots::new_id("bots")),
            copies: Copies::load(file),
            asked,
            followups,
            asked_file,
            clock,
        }
    }

    fn asked_json(&self) -> Result<String, String> {
        let now = (self.clock)();
        let mut rooms = self.asked.clone();
        rooms.retain_mut(|room| {
            room.turns.retain(|turn| turn.room_chat && turn.recent(now));
            !room.turns.is_empty()
        });
        let mut rows: Vec<_> = rooms.iter().map(|room| json!(room)).collect();
        rows.extend(
            self.followups
                .iter()
                .filter(|input| recent_request(input.at, now))
                .map(|input| json!(input)),
        );
        serde_json::to_string(&rows).map_err(|e| e.to_string())
    }

    pub(super) fn save_asked(&self) {
        let Some(file) = &self.asked_file else { return };
        if let Err(error) = self
            .asked_json()
            .and_then(|text| write_text(file, &text, Some(0o600)))
        {
            eprintln!("[rooms] paired receipts not saved: {error}");
        }
    }

    pub(super) fn forget_asked(&mut self, bot: &str) {
        let before = self.asked.len();
        self.asked.retain(|room| room.bot != bot);
        if self.asked.len() != before {
            self.save_asked();
        }
    }

    pub(super) fn asked_by(&self, bot: &str, room: &str) -> Option<&str> {
        self.asked
            .iter()
            .find(|item| item.bot == bot && item.room == room)
            .map(|item| item.device.as_str())
    }

    /// The questions to `bot` go by the names their chats have now: a provider confirms a new chat's id late.
    pub fn follow(&mut self, bot: &BotRecord) {
        self.map_chats(&bot.id, |chat| bot.superseded_sessions.get(chat));
    }

    fn map_chats<'a>(&mut self, bot: &str, next: impl Fn(&str) -> Option<&'a String>) -> bool {
        let mut changed = false;
        let asked = self.asked.iter_mut().filter(|asked| asked.bot == bot);
        for turn in asked.flat_map(|asked| asked.turns.iter_mut()) {
            if let Some(now) = next(&turn.chat).filter(|now| **now != turn.chat) {
                turn.chat.clone_from(now);
                changed = true;
            }
        }
        changed
    }

    /// A device can reconnect before the next poll. Commit the route with the
    /// directory move, without queuing a failed proposal for a disk-full retry.
    pub(super) fn move_asked(
        &mut self,
        bot: &str,
        moved: &HashMap<String, String>,
    ) -> Result<(), String> {
        let before = self.asked.clone();
        if self.map_chats(bot, |chat| moved.get(chat))
            && let Some(file) = &self.asked_file
            && let Err(error) = self.asked_json().and_then(|text| {
                crate::disk::saves::SAVES
                    .commit(file, text.as_bytes(), 0o600)
                    .map_err(|e| e.message)
            })
        {
            self.asked = before;
            return Err(error);
        }
        Ok(())
    }

    fn turns_in<'a>(
        &'a mut self,
        bot: &'a str,
        chat: &'a str,
    ) -> impl Iterator<Item = &'a mut AskedTurn> {
        self.asked
            .iter_mut()
            .filter(move |asked| asked.bot == bot)
            .flat_map(|asked| asked.turns.iter_mut())
            .filter(move |turn| turn.chat == chat)
    }

    /// The question `mail` of `room` is handed over now to its chat, which is `busy` or not after the outcome `last`:
    /// which of the chat's turns can answer it. Whether it was handed over before; None for one that is not known.
    pub fn hand(
        &mut self,
        bot: &str,
        room: &str,
        mail: &str,
        last: Option<&RunOutcome>,
        busy: bool,
    ) -> Option<bool> {
        let chat = self.turn(bot, room, mail)?.chat.clone();
        // One handed over before whose turn does not show yet comes first.
        let waits = self.turns_in(bot, &chat).any(|known| {
            known.look(last);
            known.live() && !known.over && known.mail != mail
        });
        // The turn that runs is one for the same group.
        let shared = self
            .asked
            .iter()
            .filter(|asked| asked.bot == bot && asked.room == room)
            .flat_map(|asked| &asked.turns)
            .any(|known| known.sent && known.own && !known.stopped && known.chat == chat);
        let turn = self.turn(bot, room, mail)?;
        if !turn.sent {
            turn.last = last.cloned();
            turn.turns = 1 + u8::from(busy || waits);
            turn.own = shared || !busy && !waits;
        }
        Some(std::mem::replace(&mut turn.sent, true))
    }

    /// The question `mail` of the device's group `room` to `bot`.
    pub fn turn(&mut self, bot: &str, room: &str, mail: &str) -> Option<&mut AskedTurn> {
        self.asked
            .iter_mut()
            .filter(|asked| asked.bot == bot && asked.room == room)
            .flat_map(|asked| asked.turns.iter_mut())
            .find(|turn| turn.mail == mail)
    }

    /// Whether what `chat` of `bot` says now can be in answer to a device's group, `last` being its last outcome: such a
    /// post asks nobody in another group. Unsure counts as yes.
    pub fn hands_off(&mut self, bot: &str, chat: &str, last: Option<&RunOutcome>) -> bool {
        let mut answering = false;
        for turn in self.turns_in(bot, chat) {
            turn.look(last);
            answering |= turn.live();
        }
        answering
    }

    /// The question of the device's group `room` that a post of `chat` answers now: a stopped one whose turn still runs,
    /// else the oldest that is not over. None: the chat speaks for no question of that group.
    pub fn answers(
        &mut self,
        bot: &str,
        room: &str,
        chat: &str,
        last: Option<&RunOutcome>,
    ) -> Option<String> {
        for turn in self.turns_in(bot, chat) {
            turn.look(last);
        }
        let asked = self
            .asked
            .iter_mut()
            .find(|asked| asked.bot == bot && asked.room == room)?;
        let live = |turn: &AskedTurn| turn.chat == chat && turn.live();
        let turns = &asked.turns;
        let at = turns
            .iter()
            .position(|turn| live(turn) && turn.stopped && turn.own)
            .or_else(|| {
                turns
                    .iter()
                    .position(|turn| live(turn) && !turn.stopped && !turn.over)
            })
            .or_else(|| turns.iter().rposition(live))?;
        let turn = &mut asked.turns[at];
        turn.posted = true;
        turn.changed = false;
        Some(turn.mail.clone())
    }

    /// The newest question of the device's group `room` that `chat`, the bot's own for that group, was handed. What the
    /// chat posts there after its turn (a worker it started reported) goes on in that question's chain.
    pub fn answered(&self, bot: &str, room: &str, chat: &str) -> Option<String> {
        let mut asked = self.asked.iter();
        let asked = asked.find(|asked| asked.bot == bot && asked.room == room)?;
        let mut turns = asked.turns.iter().rev();
        let turn = turns.find(|turn| turn.room_chat && turn.sent && turn.chat == chat)?;
        Some(turn.mail.clone())
    }

    /// Remembers that `asked.device`'s group asked `asked.bot` (its name and the device's as they are now) the question
    /// `mail`, which goes to `chat`, its home chat or one for that group (`room_chat`). The same question asked again is
    /// the one known.
    pub fn remember(
        &mut self,
        asked: AskedRoom,
        mail: &str,
        chat: &str,
        room_chat: bool,
        collect_posts: bool,
    ) {
        let at = self
            .asked
            .iter()
            .position(|known| known.bot == asked.bot && known.room == asked.room);
        let turns = at.map_or(Vec::new(), |at| self.asked.remove(at).turns);
        let mut asked = AskedRoom { turns, ..asked };
        if !asked.turns.iter().any(|known| known.mail == mail) {
            asked.turns.push(AskedTurn {
                mail: mail.to_owned(),
                collect_posts,
                at: (self.clock)(),
                chat: chat.to_owned(),
                room_chat,
                ..AskedTurn::default()
            });
            let old = asked.turns.len().saturating_sub(ASKED_KEPT);
            asked.turns.drain(..old);
        }
        self.asked.push(asked);
        self.save_asked();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn state(bots: &[(&str, &str)], items: &[(&str, &str)]) -> Value {
        json!({
            "bots": bots.iter().map(|(id, name)| json!({ "id": id, "name": name })).collect::<Vec<_>>(),
            "items": items.iter().map(|(id, status)| json!({ "id": id, "status": status })).collect::<Vec<_>>(),
            "rooms": [{ "id": "room-1" }],
        })
    }

    #[test]
    fn a_home_chat_answers_a_devices_group_until_the_turn_that_can_answer_is_over() {
        let outcome = |id| RunOutcome {
            id: Some(id),
            stop_reason: "stop".into(),
            error_message: None,
            reply: None,
        };
        let ask = |across: &mut Across, mail: &str, last: u64, busy: bool| {
            let asked = AskedRoom {
                bot: "ada".into(),
                room: "room-b".into(),
                name: "Team".into(),
                device: "dev-b".into(),
                device_name: "MacBook".into(),
                turns: Vec::new(),
            };
            across.remember(asked, mail, "/home", false, false);
            assert!(!across.hands_off("ada", "/none", None));
            let was = across.hand("ada", "room-b", mail, Some(&outcome(last)), busy);
            assert_eq!(was, Some(false));
        };
        let own = |across: &mut Across, mail: &str| across.turn("ada", "room-b", mail).unwrap().own;
        let mut across = Across::started(None, crate::agentctl::journal::system_clock());
        ask(&mut across, "one", 1, false);
        assert!(own(&mut across, "one"));
        assert!(across.turn("ada", "room-c", "one").is_none());
        assert!(across.hands_off("ada", "/home", Some(&outcome(1))));
        // Another chat of its, or another bot, speaks for itself.
        assert!(!across.hands_off("ada", "/other", Some(&outcome(1))));
        assert!(!across.hands_off("bo", "/home", Some(&outcome(1))));
        // Asked again meanwhile: the turn that runs is still the group's, and what it says answers the first.
        ask(&mut across, "two", 1, true);
        assert!(own(&mut across, "two"));
        let says = |across: &mut Across, last| {
            across.answers("ada", "room-b", "/home", Some(&outcome(last)))
        };
        assert_eq!(says(&mut across, 1).as_deref(), Some("one"));
        assert_eq!(says(&mut across, 1).as_deref(), Some("one"));
        // Its turn is over: the next answers the second, and after that the person's come again.
        assert_eq!(says(&mut across, 2).as_deref(), Some("two"));
        assert!(!own(&mut across, "one") && !own(&mut across, "two"));
        assert_eq!(says(&mut across, 3), None);
        assert!(!across.hands_off("ada", "/home", Some(&outcome(3))));
        // Asked while a turn of the person's ran: that one is never the question's own, and the next may answer too.
        across.asked.clear();
        ask(&mut across, "one", 1, true);
        assert!(!own(&mut across, "one"));
        assert!(across.hands_off("ada", "/home", Some(&outcome(2))));
        assert!(!across.hands_off("ada", "/home", Some(&outcome(3))));
    }

    #[test]
    fn a_question_is_over_with_the_turn_that_read_it() {
        let outcome = |id| RunOutcome {
            id: Some(id),
            stop_reason: "stop".into(),
            error_message: None,
            reply: None,
        };
        let turn = |turns| AskedTurn {
            turns,
            sent: true,
            ..AskedTurn::default()
        };
        // Asked while the chat was idle: with the next outcome, whatever runs then.
        let mut idle = turn(1);
        assert_eq!(idle.fate(None, false, 0.0), Fate::Open);
        assert_eq!(idle.fate(Some(&outcome(1)), false, 1.0), Fate::Over);
        // Asked during a turn: with the one after it, or once none came.
        let mut during = turn(2);
        assert_eq!(during.fate(Some(&outcome(1)), true, 0.0), Fate::Open);
        assert_eq!(during.fate(Some(&outcome(1)), false, 9e3), Fate::Open);
        assert_eq!(during.fate(Some(&outcome(1)), true, 10e3), Fate::Open);
        assert_eq!(during.fate(Some(&outcome(1)), true, 13e3), Fate::Over);
        // One that posted is over with the turn it posted in, not before.
        let mut posted = turn(2);
        posted.posted = true;
        assert_eq!(posted.fate(None, false, 0.0), Fate::Open);
        assert_eq!(posted.fate(Some(&outcome(1)), false, 1.0), Fate::Over);
        // A chat that never ran it lost it.
        let mut lost = turn(1);
        assert_eq!(lost.fate(None, true, 0.0), Fate::Open);
        assert_eq!(lost.fate(None, true, 60e3), Fate::Lost);
    }

    #[test]
    fn paired_copies_keep_unified_workers_and_backwards_compatible_worker_links() {
        let mut share = Share::new("epoch".into());
        let mut host = state(&[("bot", "Courier")], &[]);
        host["bots"][0]["workers"] = json!([
            {"session": "/child.jsonl", "openedBySession": "/parent.jsonl", "title": "local", "cwd": "/repo", "branch": "momo/agent/a", "since": "2026-12-01T00:00:00Z", "state": "working", "tabId": "t-1"},
            {"session": "closed-before-save", "openedBySession": "/parent.jsonl", "title": "old", "cwd": "/repo", "branch": null, "since": "2026-12-01T00:00:00Z", "state": "closed"},
            {"session": "/legacy.jsonl", "title": "legacy", "cwd": "/repo", "branch": null, "since": "2026-12-01T00:00:00Z", "state": "idle"}
        ]);
        share.take(&host);
        let mut copies = Copies::default();
        assert!(copies.apply("host", "Studio", true, Some(&share.whole())));
        let row = &copies.json()[0]["bots"][0];
        assert_eq!(row["workers"], host["bots"][0]["workers"]);
        assert_eq!(
            row["workerLinks"],
            json!([{"session": "/child.jsonl", "openedBySession": "/parent.jsonl", "tabId": "t-1"}])
        );
        host["bots"][0]["workers"] = json!([]);
        assert!(copies.apply("host", "Studio", true, share.take(&host).as_ref()));
        assert_eq!(copies.json()[0]["bots"][0]["workers"], json!([]));
        assert_eq!(copies.json()[0]["bots"][0]["workerLinks"], json!([]));
    }

    #[test]
    fn paired_copies_keep_live_and_saved_non_omp_workers_and_worker_links_with_tab_ids() {
        let mut share = Share::new("epoch".into());
        let mut host = state(&[("momo", "모모")], &[]);
        host["bots"][0]["workers"] = json!([
            {
                "session": "agy-worker-1",
                "openedBySession": "agy-home-1",
                "tabId": "tab-w1",
                "state": "working",
                "title": "Fix #90",
                "cwd": "/Users/owner/momo/workspaces/momo/agent-40db850a"
            },
            {
                "session": "tab-w2",
                "openedBySession": "agy-home-1",
                "tabId": "tab-w2",
                "state": "working",
                "title": "Unsaved worker",
                "cwd": "/Users/owner/momo/workspaces/momo/agent-99aa22bb"
            },
            {
                "session": "direct:550e8400-e29b-41d4-a716-446655440000",
                "openedBySession": "agy-home-1",
                "state": "closed"
            },
            {
                "session": "closed-before-save",
                "openedBySession": "agy-home-1",
                "state": "closed"
            }
        ]);
        share.take(&host);
        let mut copies = Copies::default();
        assert!(copies.apply("mini", "맥미니", true, Some(&share.whole())));
        let row = &copies.json()[0]["bots"][0];
        assert_eq!(row["workers"], host["bots"][0]["workers"]);
        assert_eq!(
            row["workerLinks"],
            json!([
                {"session": "agy-worker-1", "openedBySession": "agy-home-1", "tabId": "tab-w1"},
                {"session": "tab-w2", "openedBySession": "agy-home-1", "tabId": "tab-w2"},
                {"session": "direct:550e8400-e29b-41d4-a716-446655440000", "openedBySession": "agy-home-1"}
            ])
        );
    }

    #[test]
    fn a_change_crosses_as_the_rows_it_touched_and_rebuilds_the_hosts_copy() {
        let mut share = Share::new("e1".into());
        let first = state(
            &[("bot-a", "Ada"), ("bot-b", "Bo")],
            &[("item-1", "planned")],
        );
        assert_eq!(share.take(&first), None);
        let whole = share.whole();
        assert_eq!(whole["version"], "e1.1");
        assert_eq!(whole["state"]["rooms"], Value::Null);
        assert_eq!(share.take(&first), None);
        let mut copies = Copies::default();
        assert!(copies.apply("dev-a", "Mini", true, Some(&whole)));

        let next = state(
            &[("bot-a", "Ada"), ("bot-b", "Bob")],
            &[("item-2", "needs_you")],
        );
        let change = share.take(&next).unwrap();
        assert_eq!(change["base"], "e1.1");
        assert_eq!(change["version"], "e1.2");
        assert_eq!(
            change["set"]["bots"],
            json!([{ "id": "bot-b", "name": "Bob" }])
        );
        assert_eq!(change["remove"]["items"], json!(["item-1"]));
        assert!(copies.apply("dev-a", "Mini", true, Some(&change)));
        let held = copies.json();
        assert_eq!(held[0]["bots"], next["bots"]);
        assert_eq!(held[0]["items"], next["items"]);
        assert_eq!(held[0]["name"], "Mini");
        assert_eq!(
            copies.owner(Kind::Items, "item-2").as_deref(),
            Some("dev-a")
        );
        assert!(copies.owner(Kind::Items, "item-1").is_none());
        // The same change again is on a version the copy left: the whole copy is read again.
        assert!(!copies.apply("dev-a", "Mini", true, Some(&change)));
    }

    #[test]
    fn a_read_behind_the_copy_keeps_it_and_another_runs_copy_replaces_it() {
        let mut share = Share::new("e1".into());
        share.take(&state(&[("bot-a", "Ada")], &[]));
        let old = share.whole();
        let change = share.take(&state(&[("bot-a", "Ada!")], &[])).unwrap();
        let mut copies = Copies::default();
        copies.apply("dev-a", "Mini", true, Some(&old));
        copies.apply("dev-a", "Mini", true, Some(&change));
        copies.apply("dev-a", "Mini", false, Some(&old));
        assert_eq!(copies.json()[0]["bots"][0]["name"], "Ada!");
        assert_eq!(copies.json()[0]["online"], false);
        let mut restarted = Share::new("e2".into());
        restarted.take(&state(&[("bot-c", "Cy")], &[]));
        copies.apply("dev-a", "Mini", true, Some(&restarted.whole()));
        assert_eq!(copies.json()[0]["bots"][0]["name"], "Cy");
        // A change with no copy behind it is never applied.
        assert!(!Copies::default().apply("dev-b", "Air", true, Some(&change)));
        assert!(copies.forget("dev-a"));
        assert!(copies.json().is_empty());
    }

    #[test]
    fn compact_changes_keep_histories_and_recover_the_last_summary_after_a_crash() {
        let dir = crate::fs::disk::make_temp_dir("momo-bots-mirror-").unwrap();
        let file = dir.join("bots-remote.json");
        let mut copies = Copies::load(Some(file.clone()));
        let legacy = json!({"version":"old.1","state":{"bots":[], "items":[{"id":"it","events":[{"id":1}]}]}});
        copies.apply("d", "Desk", true, Some(&legacy));
        let seed = json!({"kind":"seed","version":"new.1","bots":[{"id":"b","picture":"secret"}],
            "open":[{"id":"it","title":"old"}],"counts":{}});
        assert!(copies.feed("d", "Desk", true, &seed));
        let saved = std::fs::read(&file).unwrap();
        let delta = json!({"kind":"delta","base":"new.1","version":"new.2",
            "set":[{"id":"new","title":"now"}],"remove":["it"],"counts":{}});
        assert!(copies.feed("d", "Desk", true, &delta));
        assert!(!copies.feed("d", "Desk", true, &delta));
        assert_eq!(std::fs::read(&file).unwrap(), saved);
        assert_eq!(copies.owner(Kind::Items, "new").as_deref(), Some("d"));
        assert_eq!(copies.json()[0]["items"], legacy["state"]["items"]);
        assert!(copies.json()[0]["bots"][0].get("picture").is_none());
        let loaded = Copies::load(Some(file.clone()));
        assert_eq!(
            loaded.cached("d", false).unwrap()["feed"]["open"],
            delta["set"]
        );
        assert_eq!(
            loaded.cached("d", true).unwrap()["legacy"]["state"]["items"],
            legacy["state"]["items"]
        );
        assert_eq!(
            loaded.sources(),
            vec![json!({"device":"d","name":"Desk","online":false})]
        );
        std::fs::write(file.with_extension("feed-deltas"), b"cut line").unwrap();
        let corrupt = Copies::load(Some(file));
        assert!(corrupt.cached("d", false).unwrap().get("feed").is_none());
        assert_eq!(corrupt.json()[0]["items"], legacy["state"]["items"]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_link_going_down_keeps_the_last_copy() {
        let mut share = Share::new("e1".into());
        share.take(&state(&[("bot-a", "Ada")], &[("item-1", "needs_you")]));
        let mut copies = Copies::default();
        copies.apply("dev-a", "Mini", true, Some(&share.whole()));
        assert!(copies.apply("dev-a", "Mini", false, None));
        let held = copies.json();
        assert_eq!(held[0]["online"], false);
        assert_eq!(held[0]["items"][0]["id"], "item-1");
        // A host never heard of gets no copy from its link alone.
        assert!(copies.apply("dev-z", "Z", false, None));
        assert_eq!(copies.json().len(), 1);
    }

    #[test]
    fn a_relaunch_keeps_each_hosts_last_copy_with_its_link_down() {
        let dir = crate::fs::disk::make_temp_dir("momo-bots-remote-").unwrap();
        let file = dir.join("bots-remote.json");
        let mut share = Share::new("e1".into());
        share.take(&state(&[("bot-a", "Ada")], &[("item-1", "needs_you")]));
        let mut copies = Copies::load(Some(file.clone()));
        copies.apply("dev-a", "Mini", true, Some(&share.whole()));
        let change = share
            .take(&state(&[("bot-a", "Ada")], &[("item-1", "working")]))
            .unwrap();
        copies.apply("dev-a", "Mini", true, Some(&change));
        let mut old = read_array(&file);
        old[0]["state"]["bots"][0]["picture"] = json!("data:image/png;base64,AAAA");
        std::fs::write(&file, serde_json::to_vec(&old).unwrap()).unwrap();
        let again = Copies::load(Some(file.clone()));
        assert!(again.json()[0]["bots"][0].get("picture").is_none());
        assert!(
            read_array(&file)[0]["state"]["bots"][0]
                .get("picture")
                .is_none()
        );
        let held = again.json();
        assert_eq!(held[0]["online"], false);
        assert_eq!(held[0]["name"], "Mini");
        assert_eq!(held[0]["items"][0]["status"], "working");
        // Its next change applies on the version the copy kept.
        let mut again = again;
        let next = share
            .take(&state(&[("bot-a", "Ada")], &[("item-1", "done")]))
            .unwrap();
        assert!(again.apply("dev-a", "Mini", true, Some(&next)));
        assert!(again.forget("dev-a"));
        assert!(Copies::load(Some(file)).json().is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
