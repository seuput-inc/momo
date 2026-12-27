//! A numbered catalog and the version of its remote source. Admitting a host delta, replacing its rows and publishing
//! the local version are one hub job. Main joins the asynchronous scans and mirrors these publications for held().

use super::{Kind, Out, Outcome, params, session_rows};
use crate::remote::devices::notices::older_version;
use crate::server::{Events, Fault};
use crate::sessions::ipc::{Completion, Edition, Publication, Revision};
use serde::{Deserialize, Serialize};
use serde_json::value::RawValue;
use serde_json::{Value, json};
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

pub(super) const KIND: Kind = Kind {
    name: "sessionList",
    open,
    call,
    close: |id| LISTS.with_borrow_mut(|lists| drop(lists.remove(&id))),
};

thread_local! {
    static LISTS: RefCell<HashMap<u64, List>> = RefCell::default();
}

#[derive(Default, Deserialize)]
struct Catalog {
    sessions: Vec<Value>,
    sources: Option<Value>,
}

impl Catalog {
    fn numbered(self, epoch: &str, serial: u64) -> Arc<Edition> {
        Arc::new(Edition::new(
            format!("{epoch}.{serial}"),
            self.sessions,
            self.sources,
        ))
    }
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
struct Checkpoint {
    generation: i64,
    fresh: i64,
    serial: u64,
    host_version: Option<String>,
    announced: Option<String>,
    invalidated: bool,
}

impl Default for Checkpoint {
    fn default() -> Self {
        Self {
            generation: 0,
            fresh: -1,
            serial: 0,
            host_version: None,
            announced: None,
            invalidated: false,
        }
    }
}

enum Target {
    Hub(Out),
    Desktop(Events),
}

struct List {
    out: Target,
    page: Option<String>,
    epoch: String,
    state: Checkpoint,
    /// The generation at which a paired host's list is being read.
    reading: Option<i64>,
    copy: Arc<Edition>,
    // V8's Date.parse of the host's modified strings. A legacy host may use a non-ISO spelling.
    dates: HashMap<String, i64>,
}

#[derive(Deserialize)]
struct Open {
    epoch: String,
    page: Option<String>,
    checkpoint: Option<Checkpoint>,
    copy: Option<Catalog>,
    dates: Option<Vec<i64>>,
}

fn open(id: u64, raw: &RawValue, out: Out) -> Result<(), Fault> {
    let args: Open = params(raw)?;
    let copy = args.copy.unwrap_or_default();
    let dates = date_map(&copy.sessions, args.dates);
    let state = args.checkpoint.unwrap_or_default();
    let list = List {
        out: Target::Hub(out),
        copy: copy.numbered(&args.epoch, state.serial),
        page: args.page,
        epoch: args.epoch,
        state,
        reading: None,
        dates,
    };
    LISTS.with_borrow_mut(|lists| lists.insert(id, list));
    Ok(())
}

/// Bind the same publication controller to the native event pump. A different
/// link gets a new instance, so even a read in flight across reconnect cannot
/// publish into its successor. Private IDs never intersect the JS-safe range.
pub(super) fn attach(key: String, events: Events) {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(u64::MAX);
    let id = NEXT.fetch_sub(1, std::sync::atomic::Ordering::Relaxed);
    detach(&key);
    LISTS.with_borrow_mut(|lists| {
        lists.insert(
            id,
            List {
                page: Some(key),
                epoch: crate::web::uploads::uuid(),
                out: Target::Desktop(events),
                state: Checkpoint::default(),
                reading: None,
                copy: Arc::default(),
                dates: HashMap::new(),
            },
        )
    });
}

pub(super) fn detach(key: &str) {
    LISTS.with_borrow_mut(|lists| {
        lists.retain(|_, l| !matches!(l.out, Target::Desktop(_)) || l.page.as_deref() != Some(key))
    });
}

fn desktop(key: &str, action: impl FnOnce(&mut List)) {
    LISTS.with_borrow_mut(|lists| {
        if let Some(list) = lists
            .values_mut()
            .find(|l| matches!(l.out, Target::Desktop(_)) && l.page.as_deref() == Some(key))
        {
            action(list);
        }
    });
}

pub(super) fn invalidate(key: &str, notify: bool) {
    desktop(key, |list| list.stale(notify));
}

/// Validate only the fields used to apply and order host rows. Foreign owner
/// rows must be filtered just as they are on a complete paged read.
pub(super) fn remote_change(device: &str, data: Value) {
    let mut delta = serde_json::from_value::<Delta>(data).ok().filter(|d| {
        d.set
            .iter()
            .all(|row| row["path"].is_string() && row["modified"].is_string())
            && d.sources.as_ref().is_none_or(|s| {
                ["stock", "live", "native"]
                    .iter()
                    .all(|key| s[*key].is_boolean())
            })
    });
    let dates = delta.as_mut().map(|d| {
        d.set
            .retain(|row| row["ownerDeviceId"].is_null() || row["ownerDeviceId"] == device);
        for row in &mut d.set {
            row["device"] = json!(device);
        }
        row_dates(&d.set)
    });
    // A gap invalidates the copy. The read under way still answers it: refusing that answer would leave the
    // device without a list for as long as the host keeps changing. `finish_read` asks once more if it came late.
    desktop(&format!("peer:{device}"), |list| {
        let reading = list.reading == Some(list.state.generation);
        list.host_changed(Change {
            delta,
            dates,
            reading,
        })
    });
}

fn row_dates(rows: &[Value]) -> Vec<i64> {
    rows.iter()
        .map(|row| {
            row["modified"]
                .as_str()
                .and_then(|s| {
                    crate::schedules::rules::date_parse(s, &crate::schedules::rules::Local)
                })
                .unwrap_or_default()
        })
        .collect()
}

/// A page and the peer service read one edition. A read that took a trip to
/// disk or over the link must still belong to that edition's instance when
/// it comes back. Both the ordinary hub and page paths use List::read for
/// admission and List::publish for numbering and change delivery.
pub(super) fn current(key: &str, write: Option<Completion>) -> Result<Option<Publication>, Fault> {
    LISTS.with_borrow_mut(|lists| {
        let newest = lists
            .iter_mut()
            .filter(|(_, list)| list.page.as_deref() == Some(key))
            .max_by_key(|(id, _)| **id);
        let Some((&id, list)) = newest else {
            return if write.is_some() {
                Err(changed())
            } else {
                Ok(None)
            };
        };
        let host = key.starts_with("peer:");
        if let Some(write) = write {
            list.accept(id, host, write)?;
        } else if host && list.state.fresh != list.state.generation {
            // The asker reads the host next (`read` in sessions/ipc/listing.rs).
            list.reading = Some(list.state.generation);
        }
        // Metadata and a shared handle only. Do not serialize every row on the hub for a
        // freshness check, a discarded refresh result, or one page of this version.
        Ok(Some(Publication {
            at: Revision {
                id,
                generation: list.state.generation,
            },
            fresh: list.state.fresh == list.state.generation,
            copy: (list.state.serial > 0).then(|| Arc::clone(&list.copy)),
        }))
    })
}

impl List {
    fn accept(&mut self, id: u64, host: bool, write: Completion) -> Result<(), Fault> {
        let generation = write.at.generation;
        if write.at.id != id || (host && generation != self.state.generation) {
            return Err(changed());
        }
        self.reading = None;
        let Some(data) = write.catalog else {
            if self.finish_read(generation) {
                self.stale(true);
            }
            return Ok(());
        };
        // A scan of this generation can also finish in the local watcher.
        if generation <= self.state.fresh {
            return Ok(());
        }
        let host_version = data["hostVersion"].as_str().map(str::to_owned);
        let catalog: Catalog = serde_json::from_value(data).map_err(Fault::internal)?;
        let dates = host.then(|| row_dates(&catalog.sessions));
        let stale = self.read(Publish {
            catalog,
            host,
            host_version,
            dates,
            generation: Some(generation),
        })?;
        if stale {
            self.stale(true);
        }
        Ok(())
    }
}

/// Test fixtures drive the hub using the original JSON snapshots, including pending and failed reads.
#[cfg(test)]
pub(super) fn publication(key: &str, write: Option<Value>) -> Result<Value, Fault> {
    let write = write.map(|mut data| Completion {
        at: Revision {
            id: data["id"].as_u64().unwrap(),
            generation: data["generation"].as_i64().unwrap(),
        },
        catalog: (data["failed"] != true).then(|| data["catalog"].take()),
    });
    let Some(snapshot) = current(key, write)? else {
        return Ok(Value::Null);
    };
    let mut result = json!({
        "id": snapshot.at.id, "generation": snapshot.at.generation, "fresh": snapshot.fresh,
    });
    if let Some(copy) = snapshot.copy {
        result["copy"] = copy.into_value();
    }
    Ok(result)
}

fn changed() -> Fault {
    Fault::new("connection_changed", "Session list connection changed")
}

fn date_map(rows: &[Value], dates: Option<Vec<i64>>) -> HashMap<String, i64> {
    rows.iter()
        .zip(dates.unwrap_or_default())
        .filter_map(|(row, date)| Some((row["modified"].as_str()?.to_owned(), date)))
        .collect()
}

fn sort(rows: &mut [Value], dates: &HashMap<String, i64>) {
    rows.sort_by(|a, b| {
        let modified = |row: &Value| {
            dates
                .get(row["modified"].as_str().unwrap_or(""))
                .copied()
                .unwrap_or(0)
        };
        modified(b)
            .cmp(&modified(a))
            .then_with(|| path(a).encode_utf16().cmp(path(b).encode_utf16()))
    });
}

fn path(row: &Value) -> &str {
    row["path"].as_str().unwrap_or("")
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Publish {
    #[serde(flatten)]
    catalog: Catalog,
    dates: Option<Vec<i64>>,
    host: bool,
    host_version: Option<String>,
    generation: Option<i64>,
}

#[derive(Deserialize)]
struct Delta {
    base: String,
    version: String,
    set: Vec<Value>,
    remove: Vec<String>,
    sources: Option<Value>,
}

#[derive(Deserialize)]
struct Change {
    delta: Option<Delta>,
    dates: Option<Vec<i64>>,
    reading: bool,
}

fn call(id: u64, method: &str, raw: &RawValue) -> Outcome {
    LISTS.with_borrow_mut(|lists| {
        let Some(list) = lists.get_mut(&id) else {
            return Outcome::fault("no_instance", "No session list");
        };
        Outcome::Now(list.step(method, raw))
    })
}

impl List {
    fn step(&mut self, method: &str, raw: &RawValue) -> Result<Value, Fault> {
        match method {
            "expose" => {
                self.page = params(raw)?;
                Ok(Value::Null)
            }
            "stale" => {
                #[derive(Deserialize)]
                struct Stale {
                    disconnected: bool,
                    notify: bool,
                }
                let args: Stale = params(raw)?;
                if args.disconnected {
                    self.state.host_version = None;
                    self.state.announced = None;
                    self.state.invalidated = false;
                }
                self.stale(args.notify);
                Ok(Value::Null)
            }
            "hostChanged" => {
                self.host_changed(params(raw)?);
                Ok(Value::Null)
            }
            "publish" => self.read(params(raw)?).map(Value::Bool),
            "readFailed" => {
                #[derive(Deserialize)]
                struct Failed {
                    generation: i64,
                }
                let stale = self.finish_read(params::<Failed>(raw)?.generation);
                self.tell(None);
                Ok(json!(stale))
            }
            _ => Err(Fault::new("no_method", method)),
        }
    }

    fn stale(&mut self, notify: bool) {
        self.state.generation += 1;
        match &self.out {
            Target::Hub(out) => {
                out.push(&json!({"k":"state","checkpoint": self.state, "gap": notify}))
            }
            Target::Desktop(events) if notify => {
                events.send("desktop.sessionList", &json!({"key":self.page}));
            }
            _ => {}
        }
    }

    fn tell(&self, publication: Option<Value>) {
        match &self.out {
            Target::Hub(out) => {
                out.push(&json!({"k":"state", "checkpoint":self.state, "publication":publication}))
            }
            Target::Desktop(events) => {
                let Some(key) = self.page.as_deref().filter(|p| !p.starts_with("index:")) else {
                    return;
                };
                let Some(change) = publication else { return };
                // The hub wire indexes unchanged rows. The renderer and the
                // network only need the new row bodies and removed paths.
                let mut notice = json!({"key":key});
                if change["base"].is_string() {
                    let rows: Vec<_> = change["set"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(|i| self.copy.sessions.get(i.as_u64()? as usize))
                        .collect();
                    let mut delta = json!({"base":change["base"],"version":change["version"],"set":rows,"remove":change["remove"]});
                    if let Some(sources) = &self.copy.sources {
                        delta["sources"] = sources.clone();
                    }
                    notice["delta"] = delta;
                }
                if let Some(device) = key.strip_prefix("peer:") {
                    let refs: Vec<_> = self
                        .copy
                        .sessions
                        .iter()
                        .filter(|row| row["ownerDeviceId"] == device)
                        .filter_map(|row| row["sessionRef"].as_str())
                        .collect();
                    crate::remote::devices::tabs::set_listed(
                        device,
                        refs.into_iter().map(str::to_owned),
                    );
                }
                // The initial answer is already headed to the reader.
                // A bare push here could invalidate it before it arrives.
                if notice.get("delta").is_some() {
                    events.send("desktop.sessionList", &notice);
                }
            }
        }
    }

    /// The paired read may have been overtaken by frames from the same drain. Keep an applied later version.
    fn read(&mut self, input: Publish) -> Result<bool, Fault> {
        let Publish {
            mut catalog,
            dates,
            host,
            host_version,
            generation,
        } = input;
        if host && generation.is_some_and(|generation| generation != self.state.generation) {
            return Err(Fault::new(
                "connection_changed",
                "Session list connection changed",
            ));
        }
        if let Some(generation) = generation {
            self.state.fresh = self.state.fresh.max(generation);
        }
        let late = host
            && host_version
                .as_ref()
                .zip(self.state.host_version.as_ref())
                .is_some_and(|(answer, held)| older_version(answer, held));
        let publication = if late {
            None
        } else {
            if host {
                self.state.host_version = host_version;
                self.dates = date_map(&catalog.sessions, dates);
                sort(&mut catalog.sessions, &self.dates);
            }
            self.publish(catalog)
        };
        let stale = host && generation.is_some_and(|generation| self.finish_read(generation));
        self.tell(publication);
        Ok(stale)
    }

    fn finish_read(&mut self, generation: i64) -> bool {
        let announced = self.state.announced.take();
        let invalidated = std::mem::take(&mut self.state.invalidated);
        generation == self.state.generation
            && (invalidated
                || announced.is_some_and(|announced| {
                    self.state
                        .host_version
                        .as_ref()
                        .is_none_or(|held| announced != *held && !older_version(&announced, held))
                }))
    }

    fn host_changed(&mut self, change: Change) {
        if let Some(delta) = change.delta {
            if self.state.serial > 0 && self.state.host_version.as_ref() == Some(&delta.base) {
                self.state.host_version = Some(delta.version);
                let mut by_path: HashMap<_, _> =
                    self.copy.sessions.iter().map(|r| (path(r), r)).collect();
                for removed in &delta.remove {
                    by_path.remove(removed.as_str());
                }
                self.dates.extend(date_map(&delta.set, change.dates));
                for row in &delta.set {
                    by_path.insert(path(row), row);
                }
                let mut sessions: Vec<_> = by_path.into_values().cloned().collect();
                sort(&mut sessions, &self.dates);
                let live_dates: HashSet<_> = sessions
                    .iter()
                    .filter_map(|r| r["modified"].as_str())
                    .collect();
                self.dates
                    .retain(|date, _| live_dates.contains(date.as_str()));
                let sources = delta.sources.or_else(|| self.copy.sources.clone());
                // An applied delta inherits the copy's freshness: a stale() still needs its scan (F4).
                let publication = self.publish(Catalog { sessions, sources });
                self.tell(publication);
                return;
            }
            if self.state.host_version.as_ref() == Some(&delta.version) {
                return;
            }
            if change.reading {
                self.state.announced = Some(delta.version);
            }
        } else if change.reading {
            self.state.invalidated = true;
        }
        if change.reading {
            self.tell(None);
        } else {
            self.stale(true);
        }
    }

    fn publish(&mut self, next: Catalog) -> Option<Value> {
        let before = &self.copy;
        let base = (self.state.serial > 0).then_some(&before.version);
        let mirror = matches!(self.out, Target::Hub(_));
        let delta = session_rows::diff(&before.sessions, &next.sessions, "path", mirror);
        if base.is_some() && delta.is_empty() && before.sources == next.sources {
            return None;
        }
        self.state.serial += 1;
        let next = next.numbered(&self.epoch, self.state.serial);
        let mut publication = json!({
            "base": base, "version": next.version, "set":delta.set, "remove":delta.remove,
        });
        // Only the mirror needs one entry per row to reuse unchanged objects.
        // The desktop reads changed bodies directly from the retained catalog.
        if mirror {
            let rows = next
                .sessions
                .iter()
                .zip(delta.prior)
                .map(|(row, prior)| prior.map_or_else(|| row.clone(), Value::from))
                .collect();
            publication["rows"] = Value::Array(rows);
            publication["sources"] = json!(next.sources);
        }
        self.copy = next;
        Some(publication)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn desktop_publications_skip_the_mirrors_full_row_array() {
        let (events, _frames, _rx) = Events::capture();
        let mut list = List {
            out: Target::Desktop(events),
            page: Some("owner".into()),
            epoch: "desktop".into(),
            state: Checkpoint::default(),
            reading: None,
            copy: Arc::default(),
            dates: HashMap::new(),
        };
        let catalog = |title: &str| Catalog {
            sessions: vec![json!({"path":"a"}), json!({"path":"b","title":title})],
            sources: None,
        };
        let first = list.publish(catalog("old")).unwrap();
        assert!(first.get("rows").is_none());
        let change = list.publish(catalog("new")).unwrap();
        assert!(change.get("rows").is_none());
        assert_eq!(change["set"], json!([1]));
        assert_eq!(change["base"], first["version"]);
        assert_eq!(list.copy.sessions[1]["title"], "new");
        assert!(list.publish(catalog("new")).is_none());

        list.out = Target::Hub(Out::of(1));
        let mirror = list.publish(catalog("again")).unwrap();
        assert_eq!(mirror["rows"], json!([0, {"path":"b","title":"again"}]));
    }

    #[test]
    fn queries_share_one_edition_across_refreshes_until_a_row_or_source_changes() {
        let (events, _frames, _rx) = Events::capture();
        let key = "test:editions";
        attach(key.into(), events);
        let query = || current(key, None).unwrap().unwrap();
        let publish = |name: &str, live: bool| {
            let at = query().at;
            let catalog = json!({"sessions":[{"path":"a","title":name}],"sources":{"live":live}});
            current(
                key,
                Some(Completion {
                    at,
                    catalog: Some(catalog),
                }),
            )
            .unwrap()
            .unwrap()
            .copy
            .unwrap()
        };
        let first = publish("one", true);
        assert!(Arc::ptr_eq(&first, &query().copy.unwrap()));
        invalidate(key, false);
        let stale = query();
        assert!(!stale.fresh);
        assert!(Arc::ptr_eq(&first, &stale.copy.unwrap()));
        assert!(Arc::ptr_eq(&first, &publish("one", true)));
        assert!(query().fresh);
        invalidate(key, false);
        let changed = publish("two", true);
        assert_ne!(changed.version, first.version);
        assert_eq!(first.sessions[0]["title"], "one");
        assert_eq!(changed.sessions[0]["title"], "two");
        invalidate(key, false);
        let partial = publish("two", false);
        assert_ne!(partial.version, changed.version);
        assert_eq!(partial.sources.as_ref().unwrap()["live"], false);
        let weak = Arc::downgrade(&partial);
        drop(partial);
        detach(key);
        assert!(weak.upgrade().is_none(), "no detached edition is cached");
    }

    #[test]
    fn native_peer_rejects_late_read_gaps_foreign_rows_and_previous_link_results() {
        let (events, _frames, _rx) = Events::capture();
        let key = "peer:sync-host";
        attach(key.into(), events.clone());
        let snapshot = || publication(key, None).unwrap();
        let answer = |at: &Value, version: &str, rows: Value| {
            publication(
                key,
                Some(json!({"id":at["id"],"generation":at["generation"],
                "catalog":{"hostVersion":version,"sessions":rows}})),
            )
        };
        let rows = json!([{"path":"deleted","modified":"2026-12-09","device":"sync-host"}]);
        let first = answer(&snapshot(), "host.1", rows.clone()).unwrap();
        assert_eq!(first["fresh"], true);
        invalidate(key, false);
        let pending = snapshot();
        remote_change(
            "sync-host",
            json!({"base":"host.1","version":"host.2","set":[
            {"path":"child","modified":"2026-12-10","openedBySession":"parent","ownerDeviceId":"sync-host"},
            {"path":"foreign","modified":"2026-12-09","ownerDeviceId":"other"}],"remove":["deleted"]}),
        );
        let after = snapshot();
        assert_eq!(
            after["fresh"], false,
            "a delta must not clear an outstanding invalidation"
        );
        assert_ne!(first["copy"]["version"], after["copy"]["version"]);
        let accepted = answer(&pending, "host.1", rows.clone()).unwrap();
        assert_eq!(accepted["fresh"], true);
        assert_eq!(
            accepted["copy"], after["copy"],
            "a late read cannot revive a deleted session"
        );
        let kept = &accepted["copy"]["sessions"];
        assert_eq!(kept.as_array().unwrap().len(), 1);
        assert_eq!(kept[0]["device"], "sync-host");
        assert_eq!(kept[0]["openedBySession"], "parent");
        remote_change(
            "sync-host",
            json!({"base":"host.3","version":"host.4","set":[],"remove":["child"]}),
        );
        let missed = snapshot();
        assert_eq!(missed["fresh"], false);
        assert_eq!(missed["copy"], accepted["copy"]);
        attach(key.into(), events);
        assert_eq!(
            answer(&missed, "host.4", rows).unwrap_err().code,
            "connection_changed"
        );
        let back = answer(&snapshot(), "new-epoch.1", json!([])).unwrap();
        assert_eq!(back["fresh"], true);
        assert_eq!(back["copy"]["sessions"], json!([]));
        remote_change("sync-host", Value::Null);
        assert_eq!(snapshot()["fresh"], false);
        detach(key);
    }

    /// A host at work announces changes faster than its list crosses the link. Refusing each read a change overtook
    /// left the device with no list at all (85 refused reads in one shell log, over ten in a row).
    #[test]
    fn a_busy_hosts_changes_never_refuse_the_read_they_overtake() {
        let (events, _frames, mut rx) = Events::capture();
        let key = "peer:busy-host";
        attach(key.into(), events);
        let snapshot = || publication(key, None).unwrap();
        let answer = |at: &Value, version: &str, title: &str| {
            let rows = json!([{"path":"a","modified":"2026-12-09","title":title}]);
            publication(
                key,
                Some(json!({"id":at["id"],"generation":at["generation"],
                "catalog":{"hostVersion":version,"sessions":rows}})),
            )
        };
        let change = |base: u32, title: &str| {
            remote_change(
                "busy-host",
                json!({"base":format!("host.{base}"),"version":format!("host.{}", base + 1),
                "set":[{"path":"a","modified":"2026-12-09","title":title}],"remove":[]}),
            );
        };
        let mut told = move || std::iter::from_fn(|| rx.try_recv().ok()).count();

        let first = snapshot();
        change(1, "two");
        change(2, "three");
        let shown = answer(&first, "host.1", "one").unwrap();
        assert_eq!(shown["copy"]["sessions"][0]["title"], "one");
        assert_eq!(shown["fresh"], false, "the host announced a later version");
        assert_eq!(told(), 1, "its windows read once more");

        // The change that made the answer's version can arrive before the answer. Nothing is left to read.
        let second = snapshot();
        change(3, "four");
        let caught_up = answer(&second, "host.4", "four").unwrap();
        assert_eq!(caught_up["fresh"], true);
        change(4, "five");
        assert_eq!(snapshot()["fresh"], true);
        assert_eq!(snapshot()["copy"]["sessions"][0]["title"], "five");

        // A bare event names no version, so the read it overtook is followed by one more.
        invalidate(key, false);
        let third = snapshot();
        remote_change("busy-host", Value::Null);
        assert_eq!(answer(&third, "host.6", "six").unwrap()["fresh"], false);
        let fourth = snapshot();
        assert_eq!(answer(&fourth, "host.6", "six").unwrap()["fresh"], true);

        // A read that failed answers nothing. The next gap must tell the windows at once.
        invalidate(key, false);
        let failed = snapshot();
        told();
        publication(
            key,
            Some(json!({"id":failed["id"],"generation":failed["generation"],"failed":true})),
        )
        .unwrap();
        change(8, "nine");
        assert_eq!(told(), 1);

        // A delete or rename through the link still refuses the read it overtook.
        let before = snapshot();
        invalidate(key, true);
        assert_eq!(
            answer(&before, "host.9", "deleted").unwrap_err().code,
            "connection_changed"
        );
        detach(key);
    }

    /// The other side of the rule above: the host blocked this device or the link was replaced (`link_event`), so what
    /// the old link still delivers is never listed, and nothing it left behind touches the next link's read.
    #[test]
    fn an_answer_from_a_link_that_is_gone_is_refused_even_after_a_change() {
        let (events, _frames, _rx) = Events::capture();
        let key = "peer:lost-host";
        let write = |at: &Value, field: &str, value: Value| {
            let mut write = json!({"id":at["id"],"generation":at["generation"]});
            write[field] = value;
            publication(key, Some(write))
        };
        let rows = |title: &str| {
            json!({"hostVersion":"host.1",
            "sessions":[{"path":"a","modified":"2026-12-09","title":title}]})
        };
        let code = |answer: Result<Value, Fault>| answer.unwrap_err().code;

        attach(key.into(), events.clone());
        let blocked = publication(key, None).unwrap();
        remote_change("lost-host", Value::Null);
        detach(key);
        assert_eq!(
            code(write(&blocked, "catalog", rows("old"))),
            "connection_changed"
        );
        assert!(publication(key, None).unwrap().is_null());

        attach(key.into(), events);
        let next = publication(key, None).unwrap();
        assert!(next["copy"].is_null(), "no row of the old link is kept");
        for (field, value) in [("catalog", rows("old")), ("failed", json!(true))] {
            assert_eq!(code(write(&blocked, field, value)), "connection_changed");
        }
        // The old link's late failure did not end the new link's read: a change is still only recorded.
        remote_change("lost-host", Value::Null);
        let shown = write(&next, "catalog", rows("new")).unwrap();
        assert_eq!(shown["copy"]["sessions"][0]["title"], "new");
        assert_eq!(shown["fresh"], false, "the change is read once more");
        let again = publication(key, None).unwrap();
        assert_eq!(
            write(&again, "catalog", rows("new")).unwrap()["fresh"],
            true
        );
        detach(key);
    }

    #[test]
    fn host_rows_use_the_pages_date_values_and_utf16_path_order() {
        let mut rows = vec![
            json!({"path":"\u{e000}","modified":"invalid"}),
            json!({"path":"😀","modified":"1970-01-01"}),
            json!({"path":"new","modified":"December 3, 2026"}),
        ];
        let dates = date_map(&rows, Some(vec![0, 0, 1_796_256_000_000]));
        sort(&mut rows, &dates);
        assert_eq!(
            rows.iter().map(path).collect::<Vec<_>>(),
            ["new", "😀", "\u{e000}"]
        );
    }
}
