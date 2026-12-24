//! Momo's two display fields, read against the stock listing's size and original mtime.

use crate::relock::Relock;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde::{Deserialize, Serialize};

use super::activity::last_activity;
use super::search::open_journal;
use super::title::{TitleScan, read_title};
use super::{INDEXES, PARALLEL_FROM, READERS, blocking};
use crate::server::{Call, Fault, Reply};
use crate::stock::request_in_process;

#[derive(Deserialize)]
pub(super) struct Params {
    index: String,
    host: String,
    root: PathBuf,
    full: bool,
    rows: Vec<Row>,
}

#[derive(Deserialize)]
struct Row {
    path: PathBuf,
    id: String,
    modified: String,
    size: u64,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Patch<'a> {
    row: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    at: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    auto_title: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    bot_chat_id: Option<&'a str>,
}

struct Known {
    id: String,
    modified: String,
    size: u64,
    at: Option<i64>,
    title: Option<TitleScan>,
    complete: bool,
    listed: bool,
}

#[derive(Default)]
pub(super) struct Cache {
    root: PathBuf,
    rows: HashMap<PathBuf, Known>,
}

struct Unparsed {
    row: usize,
    dates: Vec<String>,
    cacheable: bool,
}

/// A changed row's file, with what was known of it.
struct Stale {
    row: usize,
    previous: Option<Known>,
}

/// What `row`'s file says now, and the times in it only Bun can read.
fn read(root: &Path, row: &Row, previous: Option<Known>) -> Option<(Known, Vec<String>)> {
    let (mut file, _) = open_journal(root, &row.path)?;
    let previous = previous
        .filter(|before| before.id == row.id)
        .and_then(|before| before.title);
    let title = read_title(&mut file, row.size, previous);
    let mut dates = Vec::new();
    let at = last_activity(&mut file, row.size, &mut dates);
    if at.is_err() {
        dates.clear();
    }
    let known = Known {
        id: row.id.clone(),
        modified: row.modified.clone(),
        size: row.size,
        complete: title.is_ok() && at.is_ok(),
        at: at.ok().flatten(),
        title: title.ok().flatten(),
        listed: true,
    };
    Some((known, dates))
}

/// [`read`] of every stale row. A first list has thousands, and a start waited seconds for one reader.
fn read_all(root: &Path, rows: &[Row], stale: Vec<Stale>) -> Vec<(usize, Known, Vec<String>)> {
    let one = |stale: Stale| {
        let (known, dates) = read(root, &rows[stale.row], stale.previous)?;
        Some((stale.row, known, dates))
    };
    if stale.len() < PARALLEL_FROM {
        return stale.into_iter().filter_map(one).collect();
    }
    // One at a time from a shared list: one long journal must not hold up a whole share of the others.
    let queue = Mutex::new(stale);
    let mut read: Vec<_> = std::thread::scope(|scope| {
        let readers: Vec<_> = (0..READERS)
            .map(|_| {
                scope.spawn(|| {
                    let mut read = Vec::new();
                    loop {
                        let next = queue.relock().pop();
                        let Some(next) = next else { return read };
                        read.extend(one(next));
                    }
                })
            })
            .collect();
        readers
            .into_iter()
            .flat_map(|reader| reader.join().unwrap_or_default())
            .collect()
    });
    read.sort_unstable_by_key(|(row, ..)| *row);
    read
}

impl Cache {
    fn stale(&mut self, rows: &[Row]) -> Vec<Stale> {
        let mut stale = Vec::new();
        for (position, row) in rows.iter().enumerate() {
            if let Some(before) = self.rows.get_mut(&row.path)
                && before.complete
                && before.size == row.size
                && before.modified == row.modified
                && before.id == row.id
            {
                before.listed = true;
                continue;
            }
            stale.push(Stale {
                row: position,
                previous: self.rows.remove(&row.path),
            });
        }
        stale
    }

    fn scan(&mut self, params: &Params) -> Vec<Unparsed> {
        let mut unparsed = Vec::new();
        if params.full {
            for known in self.rows.values_mut() {
                known.listed = false;
            }
        }
        if params.root.is_absolute()
            && let Ok(root) = params.root.canonicalize()
        {
            if self.root != root {
                self.root.clone_from(&root);
                self.rows.clear();
            }
            let stale = self.stale(&params.rows);
            for (position, mut known, dates) in read_all(&root, &params.rows, stale) {
                if !dates.is_empty() {
                    unparsed.push(Unparsed {
                        row: position,
                        dates,
                        cacheable: std::mem::take(&mut known.complete),
                    });
                }
                self.rows.insert(params.rows[position].path.clone(), known);
            }
        } else {
            self.rows.clear();
        }
        if params.full {
            self.rows.retain(|_, known| known.listed);
        }
        unparsed
    }
}

pub(super) async fn listed(call: Call) -> Result<Reply, Fault> {
    patches(&call.events, call.params()?).await
}

pub(super) async fn patches(
    events: &crate::server::Events,
    mut params: Params,
) -> Result<Reply, Fault> {
    let cache = Arc::clone(
        &INDEXES
            .relock()
            .entry(std::mem::take(&mut params.index))
            .or_default()
            .enrichment,
    );
    let mut cache = cache.lock_owned().await;
    let (mut cache, params, mut pending) = blocking(move || {
        let pending = cache.scan(&params);
        Ok((cache, params, pending))
    })
    .await?;

    // Only exceptional timestamps cross to Bun, never file paths, entries or message bodies.
    // Leave the row retryable until the worker has answered; warm lists keep only milliseconds.
    if !pending.is_empty() {
        let groups = serde_json::Value::Array(
            pending
                .iter_mut()
                .map(|row| serde_json::Value::from(std::mem::take(&mut row.dates)))
                .collect(),
        );
        let answer = request_in_process(
            events,
            &params.host,
            "sessions.parseDates",
            &groups,
            Duration::from_secs(30),
        )
        .await?;
        let times: Vec<Option<i64>> = serde_json::from_value(answer)
            .map_err(|_| Fault::new("stock_answer", "Invalid parsed session dates"))?;
        if times.len() != pending.len() {
            return Err(Fault::new("stock_answer", "Missing parsed session dates"));
        }
        for (entry, time) in pending.into_iter().zip(times) {
            if let Some(known) = cache.rows.get_mut(&params.rows[entry.row].path) {
                known.at = time.or(known.at);
                known.complete = entry.cacheable;
            }
        }
    }
    let patches: Vec<_> = params
        .rows
        .iter()
        .enumerate()
        .filter_map(|(row, input)| {
            let known = cache.rows.get(&input.path)?;
            let auto_title = known.title.as_ref().and_then(TitleScan::shown);
            let bot_chat_id = known.title.as_ref().and_then(|scan| scan.bot_id.as_deref());
            (known.at.is_some() || auto_title.is_some() || bot_chat_id.is_some()).then_some(Patch {
                bot_chat_id,
                row,
                at: known.at,
                auto_title,
            })
        })
        .collect();
    Reply::json(&patches)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const AUTO: &str = "momo.auto-title";

    /// A first list is read by several threads, later ones row by row: both must say the same of every session.
    #[test]
    fn a_first_list_read_by_many_threads_says_what_one_reader_says() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let rows: Vec<Row> = (0..3 * PARALLEL_FROM)
            .map(|at| {
                let path = root.join(format!("{at}.jsonl"));
                let title = json!({"type":"title","v":1,"title":"mine","source":"user"});
                let typed = json!({"type":"title_change","title":"mine"});
                let suggested = json!({"type":"custom","customType":AUTO,"data":{"title":format!("suggested {at}")}});
                let time = if at % 5 == 0 { "2 Jan 2026" } else { "2026-01-02T03:04:05.678Z" };
                let said = json!({"type":"message","timestamp":time,"message":{"role":"user","content":"x".repeat(at * 50)}});
                let text = [title, typed, suggested, said].map(|line| format!("{line}\n")).concat();
                // One is gone by the time it is read.
                if at != 70 {
                    std::fs::write(&path, &text).unwrap();
                }
                Row { path, id: at.to_string(), modified: "now".into(), size: text.len() as u64 }
            })
            .collect();
        let stale = |rows: &[Row]| Cache::default().stale(rows);
        let many = read_all(&root, &rows, stale(&rows));
        let one: Vec<_> = stale(&rows)
            .into_iter()
            .flat_map(|stale| read_all(&root, &rows, vec![stale]))
            .collect();
        let said = |read: &[(usize, Known, Vec<String>)]| {
            read.iter()
                .map(|(row, known, dates)| {
                    let title = known
                        .title
                        .as_ref()
                        .and_then(TitleScan::shown)
                        .map(str::to_owned);
                    (*row, known.id.clone(), known.at, title, dates.clone())
                })
                .collect::<Vec<_>>()
        };
        assert_eq!(said(&many), said(&one));
        assert_eq!(many.len(), rows.len() - 1);
        assert_eq!(
            many[1].1.title.as_ref().unwrap().shown(),
            Some("suggested 1")
        );
        assert_eq!(many[5].2, [r#""2 Jan 2026""#]);

        let params = Params {
            index: String::new(),
            host: String::new(),
            root,
            full: true,
            rows,
        };
        let mut cache = Cache::default();
        let pending = |cache: &mut Cache| {
            cache
                .scan(&params)
                .iter()
                .map(|row| row.row)
                .collect::<Vec<_>>()
        };
        let odd: Vec<_> = (0..params.rows.len())
            .step_by(5)
            .filter(|at| *at != 70)
            .collect();
        assert_eq!(pending(&mut cache), odd);
        // Until Bun has read their times, the odd ones are asked for again and the others are not.
        assert_eq!(cache.stale(&params.rows).len(), odd.len() + 1);
    }
}
