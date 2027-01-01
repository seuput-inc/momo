//! Read-side indexes share the writer's lifetime. They can be rebuilt from current rows and their
//! bounded tails; archived events and the original JSON are never rewritten for these queries.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};
use std::io;
use std::ops::Bound::{Excluded, Included, Unbounded};

use rusqlite::OptionalExtension;
use serde_json::{Map, Value, json};

use super::storage::sql;
use super::{ItemLink, ItemRecord, Items, lists_conversation, parse_iso, same_local_worker};

/// The computers that have a session or tab of a name; `None` is this one.
pub type Holders<'a> = HashMap<&'a str, HashSet<Option<&'a str>>>;
/// For each computer, what each of its sessions is linked to: `(item.id, item.number, item.title)`.
pub type SessionItems = HashMap<Option<String>, HashMap<String, (String, u32, String)>>;

const PAGE: usize = 50;
const CHANGE_WINDOW: usize = 512;

fn millis(iso: &str) -> Option<i64> {
    // Legacy timestamps are strings, not validated Dates. Bound the civil-year arithmetic too.
    if iso.trim().split_once('-')?.0.len() > 6 {
        return None;
    }
    parse_iso(iso)
        .filter(|at| at.abs() <= 8_640_000_000_000_000.0)
        .map(|at| at as i64)
}

fn others_last(item: &ItemRecord) -> u64 {
    item.events
        .iter()
        .filter(|e| e.actor != "owner")
        .map(|e| e.id)
        .max()
        .unwrap_or(0)
}

/// `after_number`: the number of the item it waits for (`ItemRecord::after`), read from the same board.
fn summary(item: &ItemRecord, after_number: Option<u32>) -> Value {
    let asked_at = item.question.as_ref().and_then(|q| {
        let ask = item
            .events
            .iter()
            .rfind(|e| e.kind == "asked" && (q.id == 0 || e.id == q.id))?;
        millis(&ask.at)
    });
    let mut row = json!({
        "id":item.id, "bot":item.bot, "number":item.number, "session":item.session,
        "title":item.title, "status":item.status, "version":item.version, "createdAt":item.created_at,
        "updatedAt":item.updated_at, "touched":item.touched, "askedAt":asked_at,
        "lastEvent":item.events.iter().map(|e| e.id).max().unwrap_or(0), "othersLast":others_last(item)
    });
    if let Some(stage) = item.stage {
        row["stage"] = json!(stage);
    }
    row["sessionLinks"] = Value::Array(
        item.links
            .iter()
            .filter(|link| link.kind == "session")
            .map(|link| Value::String(link.target.clone()))
            .collect(),
    );
    if let Some(q) = &item.question {
        let mut plain = q.clone();
        let images: Vec<_> = std::iter::once(&mut plain.images)
            .chain(plain.decisions.iter_mut().map(|one| &mut one.images))
            .map(std::mem::take)
            .collect();
        row["question"] = json!(plain);
        // Beside the question: a paired Momo up to 0.18.56 drops one with a field it does not know, and its group's
        // leader never gets it (`Ask::of_row`). Those of the words, then each decision's (`items-v2.ts`).
        if images.iter().any(|images| !images.is_empty()) {
            row["questionImages"] = json!(images);
        }
        // A paired group tells a new question from one its leader had by these (`work/room_reviews.rs`).
        let (answered, decided) = item.questions_closed();
        row["answeredLast"] = json!(answered);
        row["decidedLast"] = json!(decided);
    }
    if let Some(wait) = &item.wait {
        row["wait"] = json!(wait);
    }
    if let Some(until) = &item.snoozed_until {
        row["snoozedUntil"] = json!(until);
    }
    if let Some(after) = &item.after {
        row["after"] = json!(after);
        if let Some(number) = after_number {
            row["afterNumber"] = json!(number);
        }
    }
    if let Some(at) = &item.closed_at {
        row["closedAt"] = json!(at);
    }
    if let Some(closed) = item.closed {
        row["closed"] = json!(closed);
    }
    row
}

type Order = (i64, u32);

struct Archived {
    id: String,
    at: i64,
    wake: Option<i64>,
    others: u64,
}

#[derive(Default)]
struct BotIndex {
    open: HashSet<String>,
    latest_event: u64,
    by_session: HashMap<String, HashSet<String>>,
    journal_refs: HashSet<String>,
    archive_revision: u64,
    closed: HashMap<u32, Archived>,
    done_count: usize,
    by_time: BTreeSet<Order>,
    by_wake: BTreeSet<Order>,
    by_unread: BTreeSet<(u64, u32)>,
}

impl ItemRecord {
    /// The bot chat (self.session) creates many items. Only workers and explicit links are exclusive.
    fn session_names(&self) -> impl Iterator<Item = (Option<&str>, &String)> {
        let links = self
            .links
            .iter()
            .filter(|link| link.kind == "session")
            .map(move |link| (self.link_device(link), &link.target));
        let bindings = self.work.iter().flat_map(|work| {
            let current = (&work.device, [&work.accepted_tab, &work.session]);
            let earlier = work
                .revoked_workers
                .iter()
                .map(|old| (&old.device, [&old.tab, &old.session]));
            std::iter::once(current)
                .chain(earlier)
                .flat_map(|(device, names)| {
                    names
                        .into_iter()
                        .flatten()
                        .map(move |name| (device.as_deref(), name))
                })
        });
        links.chain(bindings)
    }

    /// Legacy links have no device. A managed worker's receipt supplies it.
    pub(crate) fn link_device<'a>(&'a self, link: &'a ItemLink) -> Option<&'a str> {
        link.device.as_deref().or_else(|| {
            self.work
                .as_ref()
                .filter(|w| w.names(&link.target))?
                .device
                .as_deref()
        })
    }
}

impl BotIndex {
    // The same basename is a necessary condition for same_local_worker. Only
    // those candidates need a filesystem identity check on an alternate path.
    fn key(name: &str) -> &str {
        if name.ends_with(".jsonl") {
            name.rsplit(['/', '\\']).next().unwrap_or(name)
        } else {
            name
        }
    }

    fn update_links(&mut self, old: Option<&ItemRecord>, new: Option<&ItemRecord>) {
        if old.map(|i| (&i.links, &i.work)) == new.map(|i| (&i.links, &i.work)) {
            return;
        }
        if let Some(item) = old {
            for (_, name) in item.session_names() {
                let name = Self::key(name);
                if let Some(rows) = self.by_session.get_mut(name) {
                    rows.remove(&item.id);
                    if rows.is_empty() {
                        self.by_session.remove(name);
                        self.journal_refs.remove(name);
                    }
                }
            }
        }
        if let Some(item) = new {
            for (_, name) in item.session_names() {
                if name.starts_with("momo-journal:") {
                    self.journal_refs.insert(name.clone());
                }
                let rows = self
                    .by_session
                    .entry(Self::key(name).to_owned())
                    .or_default();
                if !rows.contains(&item.id) {
                    rows.insert(item.id.clone());
                }
            }
        }
    }

    fn insert(&mut self, item: &ItemRecord) -> Option<i64> {
        if item.is_open() {
            self.open.insert(item.id.clone());
            return None;
        }
        let n = item.number;
        let at = millis(&item.updated_at).unwrap_or(0);
        let wake = item
            .snoozed_until
            .as_deref()
            .and_then(millis)
            .filter(|w| *w > at);
        let others = others_last(item);
        self.by_time.insert((at, n));
        if let Some(w) = wake {
            self.by_wake.insert((w, n));
        }
        self.by_unread.insert((others, n));
        self.done_count += usize::from(item.status == "done");
        self.closed.insert(
            n,
            Archived {
                id: item.id.clone(),
                at,
                wake,
                others,
            },
        );
        wake
    }

    fn remove(&mut self, item: &ItemRecord) -> Option<i64> {
        if item.is_open() {
            self.open.remove(&item.id);
            None
        } else {
            let n = item.number;
            let entry = self.closed.remove(&n).expect("indexed closed item");
            self.done_count -= usize::from(item.status == "done");
            self.by_time.remove(&(entry.at, n));
            if let Some(w) = entry.wake {
                self.by_wake.remove(&(w, n));
            }
            self.by_unread.remove(&(entry.others, n));
            entry.wake
        }
    }

    fn counts(&self, moved: usize) -> Value {
        json!({"openCount":self.open.len()+moved, "closedTotal":self.closed.len()-moved, "archiveRevision":self.archive_revision})
    }
}

struct Change {
    id: Option<String>,
    counts_for: Option<String>,
}

#[derive(Default)]
pub(super) struct Feed {
    bots: HashMap<String, BotIndex>,
    revision: u64,
    changes: VecDeque<Change>,
    // Current writers clear snoozes on close; an imported row can still move as time passes.
    wakes: BTreeMap<i64, HashMap<String, String>>,
    clock: Option<i64>,
}

impl Feed {
    pub(super) fn load(items: &[ItemRecord]) -> Self {
        let mut feed = Self::default();
        for item in items {
            let index = feed.bots.entry(item.bot.clone()).or_default();
            index.update_links(None, Some(item));
            if let Some(last) = item.events.iter().map(|e| e.id).max() {
                index.latest_event = index.latest_event.max(last);
            }
            if let Some(wake) = index.insert(item) {
                feed.wakes
                    .entry(wake)
                    .or_default()
                    .insert(item.id.clone(), item.bot.clone());
            }
        }
        feed
    }

    pub(super) fn change(&mut self, old: Option<&ItemRecord>, new: Option<&ItemRecord>) {
        let row = new.or(old).expect("an item change has a row");
        self.revision += 1;
        let was = old.map(ItemRecord::is_open);
        let is = new.map(ItemRecord::is_open);
        let index = if old.is_some() {
            self.bots.get_mut(&row.bot).expect("indexed item bot")
        } else {
            self.bots.entry(row.bot.clone()).or_default()
        };
        index.update_links(old, new);
        if let Some(last) = new.and_then(|i| i.events.last()) {
            index.latest_event = index.latest_event.max(last.id);
        }
        let counts_for = if was != is || is == Some(false) {
            if let Some(wake) = old.and_then(|item| index.remove(item)) {
                let entries = self.wakes.get_mut(&wake).expect("indexed archive wake");
                entries.remove(&row.id);
                if entries.is_empty() {
                    self.wakes.remove(&wake);
                }
            }
            if let Some(wake) = new.and_then(|item| index.insert(item)) {
                self.wakes
                    .entry(wake)
                    .or_default()
                    .insert(row.id.clone(), row.bot.clone());
            }
            if was == Some(false) || is == Some(false) {
                index.archive_revision = self.revision;
            }
            if index.open.is_empty() && index.closed.is_empty() {
                self.bots.remove(&row.bot);
            }
            Some(row.bot.clone())
        } else {
            None
        };
        self.push_change(Some(row.id.clone()), counts_for);
        // A legacy shared session can move to a different visible item without a
        // write to that item. Include it in the same delta, even across boards.
        if old
            .zip(new)
            .is_none_or(|(a, b)| a.status != b.status || a.work != b.work || a.links != b.links)
        {
            let mut affected = BTreeSet::new();
            for (_, name) in old
                .into_iter()
                .chain(new)
                .flat_map(ItemRecord::session_names)
            {
                for (bot, index) in &self.bots {
                    if let Some(ids) = index.by_session.get(BotIndex::key(name)) {
                        for id in ids.iter().filter(|id| **id != row.id) {
                            affected.insert((bot.clone(), id.clone()));
                        }
                    }
                }
            }
            for (bot, id) in affected {
                self.revision += 1;
                let index = self.bots.get_mut(&bot).expect("indexed session");
                if index.open.contains(&id) {
                    self.push_change(Some(id), None);
                } else {
                    index.archive_revision = self.revision;
                    self.push_change(None, Some(bot));
                }
            }
        }
    }

    fn push_change(&mut self, id: Option<String>, counts_for: Option<String>) {
        if self.changes.len() == CHANGE_WINDOW {
            self.changes.pop_front();
        }
        self.changes.push_back(Change { id, counts_for });
    }
}

impl Items {
    /// Keep insertion order across boards without scanning any of the archived rows.
    fn open_in_order<'a>(
        &'a self,
        indexes: impl Iterator<Item = &'a BotIndex>,
    ) -> impl Iterator<Item = &'a ItemRecord> {
        let mut positions: Vec<_> = indexes
            .flat_map(|idx| idx.open.iter().map(|id| self.by_id[id]))
            .collect();
        positions.sort_unstable();
        positions.into_iter().map(|at| &self.items[at])
    }

    /// Bot prompts list only this bot's open rows, in their original insertion order.
    pub fn bot_open(&self, bot: &str) -> impl Iterator<Item = &ItemRecord> {
        self.open_in_order(
            self.feed
                .bots
                .get(bot)
                .filter(|_| !self.access().blocked(bot))
                .into_iter(),
        )
    }

    /// Every currently open item across all bots, read from the feed's open index without a full table scan.
    pub fn all_open(&self) -> impl Iterator<Item = &ItemRecord> {
        let access = self.access();
        self.feed
            .bots
            .iter()
            .filter_map(move |(bot, index)| (!access.blocked(bot)).then_some(index))
            .flat_map(|idx| idx.open.iter().map(|id| &self.items[self.by_id[id]]))
    }

    /// Every item that is neither done nor canceled, also of a bot whose board is being moved or cannot be read now:
    /// a deletion asks what is unfinished, not what this computer may show.
    pub fn unfinished(&self) -> impl Iterator<Item = &ItemRecord> {
        let open = self.feed.bots.values().flat_map(|index| &index.open);
        open.map(|id| &self.items[self.by_id[id]])
    }

    pub fn latest_event(&self, bot: &str) -> u64 {
        if self.access().blocked(bot) {
            return 0;
        }
        self.feed.bots.get(bot).map_or(0, |idx| idx.latest_event)
    }

    fn linked_rows<'a>(
        &self,
        indexes: impl Iterator<Item = &'a BotIndex> + Clone,
        targets: impl IntoIterator<Item = impl AsRef<str>>,
    ) -> BTreeSet<usize> {
        let mut rows = BTreeSet::new();
        for target in targets {
            for index in indexes.clone() {
                if let Some(ids) = index.by_session.get(BotIndex::key(target.as_ref())) {
                    rows.extend(ids.iter().map(|id| self.by_id[id]));
                }
            }
        }
        rows
    }

    fn session_rows<'a>(
        &'a self,
        device: Option<&str>,
        name: &str,
    ) -> impl Iterator<Item = &'a ItemRecord> {
        self.feed
            .bots
            .values()
            .filter_map(move |index| index.by_session.get(BotIndex::key(name)))
            .flatten()
            .map(move |id| &self.items[self.by_id[id]])
            .filter(move |item| {
                item.session_names().any(|(on, key)| {
                    on == device
                        && if device.is_none() {
                            same_local_worker(key, name)
                        } else {
                            key == name
                        }
                })
            })
    }

    /// Reconcile older duplicates on read. Preserve every receipt and link for lifecycle checks,
    /// including folder protection. Never let a newer manual link displace a running assignment.
    pub(crate) fn session_owner(&self, device: Option<&str>, name: &str) -> Option<&ItemRecord> {
        self.session_rows(device, name).max_by_key(|item| {
            let held = item.work.as_ref().is_some_and(|work| {
                work.authorized() && work.device.as_deref() == device && work.names(name)
            });
            (
                held,
                item.status == "working",
                item.is_open(),
                item.number,
                self.by_id[&item.id],
            )
        })
    }

    /// A legacy link can be the last live user of a worker. In a batch, rows
    /// already closed by the same transaction no longer count as live.
    pub(crate) fn other_worker_user(&self, item: &ItemRecord, closing: &[String]) -> bool {
        item.work.as_ref().is_some_and(|work| {
            [&work.session, &work.accepted_tab]
                .into_iter()
                .flatten()
                .any(|name| {
                    self.session_rows(work.device.as_deref(), name)
                        .any(|other| {
                            other.id != item.id && other.is_open() && !closing.contains(&other.id)
                        })
                })
        })
    }

    pub(crate) fn session_in_use(&self, device: Option<&str>, name: &str) -> bool {
        self.session_rows(device, name).any(ItemRecord::is_open)
    }

    pub(crate) fn session_shared(&self, device: Option<&str>, name: &str) -> bool {
        self.session_rows(device, name).nth(1).is_some()
    }

    /// Called under the same journal lock as the write. Archived rows reserve their sessions too.
    pub(crate) fn check_session(
        &self,
        id: &str,
        device: Option<&str>,
        name: &str,
    ) -> Result<(), String> {
        let taken = |key: &str| {
            self.session_owner(device, key)
                .is_some_and(|owner| owner.id != id)
        };
        if taken(name)
            || (device.is_none()
                && self.feed.bots.values().any(|index| {
                    if name.starts_with("momo-journal:") {
                        index
                            .by_session
                            .keys()
                            .any(|key| lists_conversation(name, key) && taken(key))
                    } else {
                        index
                            .journal_refs
                            .iter()
                            .any(|key| lists_conversation(key, name) && taken(key))
                    }
                }))
        {
            return Err("This session is already linked to another item. Please open a new session for this item.".into());
        }
        Ok(())
    }

    /// The v1 runtime settles links and records worker reports only on retained rows.
    pub fn linking(
        &self,
        targets: impl IntoIterator<Item = impl AsRef<str>>,
        now: f64,
    ) -> Vec<String> {
        let access = self.access();
        let targets: Vec<_> = targets.into_iter().collect();
        let wanted: HashSet<&str> = targets.iter().map(AsRef::as_ref).collect();
        self.linked_rows(self.feed.bots.values(), &wanted)
            .into_iter()
            .map(|at| &self.items[at])
            .filter(|item| item.visible_at(now) && !access.blocked(&item.bot))
            .filter(|item| {
                item.links
                    .iter()
                    .any(|link| link.kind == "session" && wanted.contains(link.target.as_str()))
            })
            .map(|item| item.id.clone())
            .collect()
    }

    pub fn items_linked(&self, bot: &str, sessions: &[&str]) -> Value {
        let Some(index) = self
            .feed
            .bots
            .get(bot)
            .filter(|_| !self.access().blocked(bot))
        else {
            return json!({"links":[]});
        };
        let wanted: HashSet<_> = sessions.iter().copied().collect();
        let rows = self.linked_rows(std::iter::once(index), &wanted);
        let mut links = Vec::new();
        let mut seen = HashSet::new();
        for at in rows {
            let item = &self.items[at];
            for link in &item.links {
                if link.kind == "session"
                    && wanted.contains(link.target.as_str())
                    && self
                        .session_owner(item.link_device(link), &link.target)
                        .is_some_and(|owner| owner.id == item.id)
                    && seen.insert((item.link_device(link), &link.target))
                {
                    let mut row =
                        json!({"session":link.target,"number":item.number,"title":item.title});
                    if item.status == "done" {
                        row["doneId"] = json!(item.id);
                    }
                    links.push(row);
                }
            }
        }
        let mut reply = json!({});
        reply["links"] = Value::Array(links);
        reply
    }

    /// For each session name in `holders`, the current item of `bot` linked to it, on the computer the
    /// link means. Matches `linkedItemTitle` on the renderer, and also falls back to active `item.work` bindings so a
    /// worker whose native session id promoted ahead of `item.links` stays paired to its item.
    ///
    /// A legacy link carries no computer, and one path can be a session on two of them. The item's own worker is on the one its
    /// reservation says; any other name is this computer's when it has one, else the only computer's that has. Two
    /// others' name nobody (`linkedWorkerIndex` in `src/shared/bots.ts` reads a link the same way).
    pub fn bot_session_items(&self, bot: &str, holders: &Holders<'_>) -> SessionItems {
        let mut map = SessionItems::new();
        let Some(index) = self
            .feed
            .bots
            .get(bot)
            .filter(|_| !self.access().blocked(bot))
        else {
            return map;
        };
        let mut record = |device: Option<&str>, key: &str, item: &ItemRecord| {
            if self
                .session_owner(device, key)
                .is_some_and(|owner| owner.id != item.id)
            {
                return;
            }
            map.entry(device.map(str::to_owned)).or_default().insert(
                key.to_owned(),
                (item.id.clone(), item.number, item.title.clone()),
            );
        };
        let wanted: HashSet<_> = holders.keys().copied().collect();
        for at in self.linked_rows(std::iter::once(index), &wanted) {
            let item = &self.items[at];
            for link in &item.links {
                let Some(on) = holders
                    .get(link.target.as_str())
                    .filter(|_| link.kind == "session")
                else {
                    continue;
                };
                let linked_on = item.link_device(link);
                if self
                    .session_owner(linked_on, &link.target)
                    .is_none_or(|owner| owner.id != item.id)
                {
                    continue;
                }
                let device = if on.contains(&linked_on) {
                    Some(linked_on)
                } else if linked_on.is_none()
                    && on.len() == 1
                    && !item.work.as_ref().is_some_and(|w| w.names(&link.target))
                {
                    on.iter().next().copied()
                } else {
                    None
                };
                if let Some(device) = device {
                    record(device, &link.target, item);
                }
            }
            let Some(work) = item
                .work
                .as_ref()
                .filter(|work| item.is_open() && !work.released)
            else {
                continue;
            };
            for candidate in [work.session.as_deref(), work.accepted_tab.as_deref()]
                .into_iter()
                .flatten()
            {
                let device = work.device.as_deref();
                if holders
                    .get(candidate)
                    .is_some_and(|on| on.contains(&device))
                {
                    record(device, candidate, item);
                }
            }
        }
        map
    }

    pub fn feed_revision(&self) -> u64 {
        let access = self.access();
        self.feed.revision
            + self.moves.offset(
                self.feed
                    .bots
                    .keys()
                    .filter(|bot| access.blocked(bot))
                    .cloned()
                    .collect(),
            )
    }

    pub fn refresh_archive_clock(&mut self, now: f64) -> bool {
        let now = now.floor() as i64;
        let feed = &mut self.feed;
        let Some(previous) = feed.clock.replace(now) else {
            return false;
        };
        if now == previous || feed.wakes.is_empty() {
            return false;
        }
        let crossed = (Excluded(now.min(previous)), Included(now.max(previous)));
        let mut affected = HashSet::new();
        for (_, entries) in feed.wakes.range(crossed) {
            for bot in entries.values() {
                if !affected.contains(bot) {
                    affected.insert(bot.clone());
                }
            }
        }
        let changed = !affected.is_empty();
        for bot in affected {
            feed.revision += 1;
            feed.bots
                .get_mut(&bot)
                .expect("indexed archive bot")
                .archive_revision = feed.revision;
            feed.push_change(None, Some(bot));
        }
        changed
    }

    #[cfg(test)]
    pub fn feed_rows(&self, since: Option<u64>) -> Value {
        self.board_rows(since, &BTreeSet::new())
    }

    /// Keep display-only rows out of the indexes used for dispatch and retirement.
    pub(crate) fn board_rows(&self, since: Option<u64>, pending: &BTreeSet<String>) -> Value {
        let mut moved = HashMap::<&str, usize>::new();
        let mut extra = Vec::new();
        for id in pending {
            if let Some(item) = self.get(id).filter(|item| item.status == "done") {
                *moved.entry(&item.bot).or_default() += 1;
                extra.push(item);
            }
        }
        let counts_for =
            |bot: &str, index: &BotIndex| index.counts(moved.get(bot).copied().unwrap_or(0));
        let project = |item: &ItemRecord| {
            let mut row = summary(item, self.after_number(item));
            if item.status == "done" && pending.contains(&item.id) {
                row["status"] = json!("working");
                row["stage"] = json!("merge");
                if let Some(fields) = row.as_object_mut() {
                    fields.remove("closedAt");
                    fields.remove("closed");
                }
            }
            row
        };
        let access = self.access();
        let feed = &self.feed;
        let revision = self.feed_revision();
        let changes = since
            .and_then(|base| revision.checked_sub(base))
            .filter(|n| *n <= feed.changes.len() as u64);
        let Some(n) = changes else {
            let open: Vec<_> = self
                .open_in_order(
                    feed.bots
                        .iter()
                        .filter_map(|(bot, idx)| (!access.blocked(bot)).then_some(idx)),
                )
                .chain(extra)
                .map(project)
                .collect();
            let counts: Map<_, _> = feed
                .bots
                .iter()
                .filter(|(b, _)| !access.blocked(b))
                .map(|(b, idx)| (b.clone(), counts_for(b, idx)))
                .collect();
            let mut seed = json!({});
            seed["open"] = Value::Array(open);
            seed["counts"] = Value::Object(counts);
            return seed;
        };
        let mut ids = HashSet::new();
        let mut counts = Map::new();
        let mut set = Vec::new();
        let mut remove = Vec::new();
        for (offset, change) in feed.changes.iter().rev().take(n as usize).enumerate() {
            if let Some(b) = &change.counts_for
                && !access.blocked(b)
                && !counts.contains_key(b)
            {
                let absolute = feed.bots.get(b).map_or_else(
                    || json!({"openCount":0,"closedTotal":0,"archiveRevision":feed.revision - offset as u64}),
                    |index| counts_for(b, index),
                );
                counts.insert(b.clone(), absolute);
            }
            if let Some(id) = &change.id
                && ids.insert(id)
            {
                match self.by_id.get(id) {
                    Some(&at) if access.blocked(&self.items[at].bot) => continue,
                    Some(&at)
                        if self.items[at].is_open()
                            || (self.items[at].status == "done" && pending.contains(id)) =>
                    {
                        set.push(at)
                    }
                    _ => remove.push(Value::String(id.clone())),
                }
            }
        }
        set.sort_unstable();
        let mut delta = json!({});
        delta["set"] = Value::Array(set.into_iter().map(|i| project(&self.items[i])).collect());
        delta["remove"] = Value::Array(remove);
        delta["counts"] = Value::Object(counts);
        delta
    }

    /// Git can change the board's archive without touching a single journal row.
    pub(crate) fn board_archive_changed(&mut self, bot: &str) {
        let feed = &mut self.feed;
        if let Some(index) = feed.bots.get_mut(bot) {
            feed.revision += 1;
            index.archive_revision = feed.revision;
            feed.push_change(None, Some(bot.to_owned()));
        }
    }

    pub fn items_page(
        &self,
        bot: &str,
        before: Option<(f64, u32)>,
        unread_since: Option<u64>,
        now: f64,
    ) -> Value {
        self.board_page(bot, before, unread_since, now, &BTreeSet::new())
    }

    pub(crate) fn board_page(
        &self,
        bot: &str,
        before: Option<(f64, u32)>,
        unread_since: Option<u64>,
        now: f64,
        pending: &BTreeSet<String>,
    ) -> Value {
        let mut page = json!({"closed":[],"closedTotal":0,"doneTotal":0,"next":null});
        if unread_since.is_some() {
            page["unreadTotal"] = json!(0);
        }
        let Some(index) = self
            .feed
            .bots
            .get(bot)
            .filter(|_| !self.access().blocked(bot))
        else {
            return page;
        };
        let moved = pending
            .iter()
            .filter(|id| {
                self.get(id)
                    .is_some_and(|item| item.bot == bot && item.status == "done")
            })
            .count();
        let archived = |n: &u32| !pending.contains(&index.closed[n].id);
        page["closedTotal"] = json!(index.closed.len() - moved);
        page["doneTotal"] = json!(index.done_count - moved);
        let now = now.floor() as i64;
        let upper = before.map_or(Unbounded, |(at, n)| Excluded((at as i64, n)));
        let mut rows = BTreeSet::new();
        if let Some(since) = unread_since {
            let mut unread = 0;
            for &(_, n) in index
                .by_unread
                .range((Excluded((since, u32::MAX)), Unbounded))
            {
                if !archived(&n) {
                    continue;
                }
                unread += 1;
                let entry = &index.closed[&n];
                let key = (entry.wake.filter(|w| *w <= now).unwrap_or(entry.at), n);
                if matches!(upper, Excluded(end) if key >= end) {
                    continue;
                }
                rows.insert(key);
                if rows.len() > PAGE + 1 {
                    rows.pop_first();
                }
            }
            page["unreadTotal"] = json!(unread);
        } else {
            rows.extend(
                index
                    .by_time
                    .range((Unbounded, upper))
                    .rev()
                    .filter(|(_, n)| index.closed[n].wake.is_none_or(|w| w > now))
                    .filter(|(_, n)| archived(n))
                    .take(PAGE + 1)
                    .copied(),
            );
            let wake_end = match upper {
                Excluded(k) if k <= (now, u32::MAX) => Excluded(k),
                _ => std::ops::Bound::Included((now, u32::MAX)),
            };
            rows.extend(
                index
                    .by_wake
                    .range((Unbounded, wake_end))
                    .rev()
                    .filter(|(_, n)| archived(n))
                    .take(PAGE + 1)
                    .copied(),
            );
        }
        let more = rows.len() > PAGE;
        let closed: Vec<_> = rows
            .into_iter()
            .rev()
            .take(PAGE)
            .enumerate()
            .map(|(i, (at, n))| {
                if i + 1 == PAGE && more {
                    page["next"] = json!({"at":at,"number":n});
                }
                let item = &self.items[self.by_id[&index.closed[&n].id]];
                summary(item, self.after_number(item))
            })
            .collect();
        page["closed"] = Value::Array(closed);
        page
    }

    fn numbered(&self, bot: &str, number: u32) -> io::Result<Option<&ItemRecord>> {
        let mut stmt = self
            .db
            .prepare("SELECT id FROM item WHERE bot=?1 AND number=?2")
            .map_err(sql)?;
        let mut rows = stmt.query((bot, number)).map_err(sql)?;
        let Some(row) = rows.next().map_err(sql)? else {
            return Ok(None);
        };
        let id = row
            .get_ref(0)
            .map_err(sql)?
            .as_str()
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
        self.get(id)
            .map(Some)
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "missing current item"))
    }

    /// The number of the item `item` waits for, when that item is on its board.
    fn after_number(&self, item: &ItemRecord) -> Option<u32> {
        self.get(item.after.as_deref()?).map(|first| first.number)
    }

    /// Bot tools resolve a number (`3`, `#3`) first and then a literal item id.
    pub fn find(&self, bot: &str, key: &str) -> io::Result<Option<&ItemRecord>> {
        if self.access().blocked(bot) {
            return Ok(None);
        }
        let key = key.trim();
        if let Ok(number) = key.trim_start_matches('#').parse::<u32>()
            && let Some(item) = self.numbered(bot, number)?
        {
            return Ok(Some(item));
        }
        Ok(self.get(key).filter(|item| item.bot == bot))
    }

    fn scoped_item(&self, bot: &str, key: &Value) -> io::Result<&ItemRecord> {
        self.writable(bot)?;
        let row = if let Some(id) = key.as_str() {
            self.get(id).filter(|i| i.bot == bot)
        } else if let Some(number) = key.as_u64().and_then(|n| u32::try_from(n).ok()) {
            self.numbered(bot, number)?
        } else {
            None
        };
        row.ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "item not found for this bot"))
    }

    pub fn item_detail(
        &self,
        bot: &str,
        key: &Value,
        before: Option<u64>,
        after: Option<u64>,
    ) -> io::Result<Value> {
        let item = self.scoped_item(bot, key)?;
        let bad_cursor =
            || io::Error::new(io::ErrorKind::InvalidInput, "invalid item event cursor");
        if before.is_some() && after.is_some() {
            return Err(bad_cursor());
        }
        let pos: i64 = match before.or(after) {
            None => i64::MAX,
            Some(0) if after.is_some() => -1,
            Some(id) => self
                .db
                .query_row(
                    "SELECT position FROM item_event WHERE item=?1 AND id=?2",
                    (&item.id, i64::try_from(id).map_err(|_| bad_cursor())?),
                    |r| r.get(0),
                )
                .optional()
                .map_err(sql)?
                .ok_or_else(bad_cursor)?,
        };
        let query = if after.is_some() {
            "SELECT event_json,position FROM item_event WHERE item=?1 AND position>?2 ORDER BY position LIMIT ?3"
        } else if before.is_some() {
            "SELECT event_json,position FROM item_event WHERE item=?1 AND position<?2 ORDER BY position DESC LIMIT ?3"
        } else {
            "SELECT event_json,position FROM item_event WHERE item=?1 AND position<=?2 ORDER BY position DESC LIMIT ?3"
        };
        let mut stmt = self.db.prepare(query).map_err(sql)?;
        let mut rows = stmt.query((&item.id, pos, PAGE as i64)).map_err(sql)?;
        let mut events = Vec::<Value>::new();
        let mut positions = (None, None);
        while let Some(row) = rows.next().map_err(sql)? {
            let text: String = row.get(0).map_err(sql)?;
            let position: i64 = row.get(1).map_err(sql)?;
            positions.0.get_or_insert(position);
            positions.1 = Some(position);
            events.push(serde_json::from_str(&text)?);
        }
        if after.is_none() {
            events.reverse();
            positions = (positions.1, positions.0);
        }
        let (older,newer): (bool,bool) = self.db.query_row(
            "SELECT EXISTS(SELECT 1 FROM item_event WHERE item=?1 AND position<?2), EXISTS(SELECT 1 FROM item_event WHERE item=?1 AND position>?3)",
            (&item.id,positions.0,positions.1), |r| Ok((r.get(0)?,r.get(1)?)),
        ).map_err(sql)?;
        let mut known: HashSet<u64> = events.iter().filter_map(|e| e["id"].as_u64()).collect();
        let mut asks = Vec::<Value>::new();
        for id in events.iter().filter_map(|e| e["question"].as_u64()) {
            if !known.insert(id) {
                continue;
            }
            let Ok(id) = i64::try_from(id) else {
                continue;
            };
            let text: Option<String> = self.db.query_row(
                "SELECT event_json FROM item_event WHERE item=?1 AND id=?2 AND json_extract(event_json,'$.kind')='asked'",
                (&item.id, id), |r| r.get(0),
            ).optional().map_err(sql)?;
            if let Some(text) = text {
                asks.push(serde_json::from_str(&text)?);
            }
        }
        let text: String = self
            .db
            .query_row(
                "SELECT json_remove(current_json,'$.events','$.work','$.mail') FROM item WHERE id=?1",
                [&item.id],
                |r| r.get(0),
            )
            .map_err(sql)?;
        let metadata: Value = serde_json::from_str(&text)?;
        let before = events.first().filter(|_| older).map(|e| &e["id"]);
        let after = events.last().filter(|_| newer).map(|e| &e["id"]);
        let mut detail = json!({"beforeEvent":before,"afterEvent":after});
        detail["item"] = metadata;
        detail["events"] = Value::Array(events);
        detail["asks"] = Value::Array(asks);
        Ok(detail)
    }

    pub fn item_receipt(
        &self,
        bot: &str,
        key: &Value,
        request: &str,
        question: Option<u64>,
    ) -> io::Result<Value> {
        let item = self.scoped_item(bot, key)?;
        // Older binaries wrote just the request on the event. This is the (item,request) index,
        // not a scan of history. An answer for a different question is never a successful retry.
        let mut stmt = self.db.prepare(
            "SELECT json_extract(event_json,'$.kind'),json_extract(event_json,'$.question')
             FROM item_event INDEXED BY item_legacy_request
             WHERE item=?1 AND request=?2 AND json_extract(event_json,'$.actor')='owner' ORDER BY position",
        ).map_err(sql)?;
        let mut rows = stmt.query((&item.id, request)).map_err(sql)?;
        while let Some(row) = rows.next().map_err(sql)? {
            let kind: String = row.get(0).map_err(sql)?;
            let asked: Option<u64> = row
                .get::<_, Option<i64>>(1)
                .map_err(sql)?
                .and_then(|n| u64::try_from(n).ok());
            match kind.as_str() {
                "answered" if question.is_none() || asked == question => {
                    return Ok(json!({"outcome":"answered"}));
                }
                "answered" => return Ok(json!({"outcome":"unknown"})),
                "commented" if question.is_none() || asked == question => {
                    return Ok(json!({"outcome":"commented"}));
                }
                _ => {}
            }
        }
        let question_id = match question {
            Some(q) => match i64::try_from(q) {
                Ok(n) => Some(n),
                Err(_) => return Ok(json!({"outcome":"unknown"})),
            },
            None => None,
        };
        let outcome: String = self.db.query_row(
            "SELECT CASE WHEN EXISTS (SELECT 1 FROM json_each(result_json,'$.refusedItems')
                WHERE value->>0=?2 AND value->>1=?3 AND (?4 IS NULL OR value->>2 IS ?4)) THEN 'question_changed'
              WHEN ?4 IS NULL AND EXISTS (SELECT 1 FROM json_each(result_json,'$.changed')
                WHERE value->>'bot'=?2 AND value->>'id'=?3) THEN 'changed'
              ELSE 'unknown' END FROM item_request WHERE id=?1",
            (request, bot, &item.id, question_id), |r| r.get(0),
        ).optional().map_err(sql)?.unwrap_or_else(|| "unknown".into());
        Ok(json!({"outcome":outcome}))
    }
}
