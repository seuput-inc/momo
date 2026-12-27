use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, SyncSender, sync_channel};
use std::thread;
use std::time::Duration;

use rusqlite::{Connection, Row, Rows, params, types::ValueRef};
use serde_json::{Map, Value, json};

use super::{Error, Index, Result, firewall, limit, select, validate_document};

#[cfg(test)]
mod tests;

struct Check {
    root: PathBuf,
    path: String,
    reply: SyncSender<Result<String>>,
}

struct Worker {
    queue: SyncSender<Check>,
    thread: thread::JoinHandle<()>,
}

// SQLite stays on the binding thread. Only the two-hop view has enough
// work to overlap with reading the file. Reuse one reader while browsing,
// drop it when idle and never keep the file or its contents between calls.
#[derive(Default)]
pub(super) struct Verifier(RefCell<Option<Worker>>);

impl Verifier {
    fn start(&self, root: &Path, path: &str) -> Option<Receiver<Result<String>>> {
        let mut worker = self.0.borrow_mut();
        if worker.as_ref().is_none_or(|w| w.thread.is_finished()) {
            let (queue, checks) = sync_channel::<Check>(1);
            let thread = thread::Builder::new()
                .name("home-graph-read".into())
                .spawn(move || {
                    while let Ok(job) = checks.recv_timeout(Duration::from_secs(30)) {
                        let result = firewall::read(&job.root, &job.path)
                            .and_then(|text| text.ok_or(Error::InvalidPath))
                            .map(|text| firewall::blob(text.as_bytes()));
                        let _ = job.reply.send(result);
                    }
                })
                .ok()?;
            *worker = Some(Worker { queue, thread });
        }
        // Each check has its own reply, even if the previous caller exited
        // early. A worker exiting at the idle boundary falls back to current().
        let (reply, result) = sync_channel(1);
        worker
            .as_ref()?
            .queue
            .send(Check {
                root: root.into(),
                path: path.into(),
                reply,
            })
            .ok()?;
        Some(result)
    }
}

impl Drop for Verifier {
    fn drop(&mut self) {
        if let Some(worker) = self.0.get_mut().take() {
            drop(worker.queue);
            let _ = worker.thread.join();
        }
    }
}

const NODE: &str = "
    SELECT d.path, d.title, d.blob_oid, d.status, d.confidence, d.index_error, d.pinned,
           CASE WHEN EXISTS(SELECT 1 FROM tags) THEN (SELECT json_group_array(tag) FROM tags WHERE document_id=d.id) END,
           CASE WHEN EXISTS(SELECT 1 FROM scopes) THEN (SELECT json_group_array(applies_to) FROM scopes WHERE document_id=d.id) END, d.id
    FROM documents d";

const EDGE: &str = "
    SELECT src.path, dst.path, e.raw_target, e.kind, s.heading, e.target_heading,
           CASE WHEN ?3 THEN e.excerpt END
    FROM edges e
    JOIN documents src ON e.source_document=src.id
    JOIN sections s ON e.source_section=s.id
    LEFT JOIN documents dst ON e.target_document=dst.id";

// Deduplicate the frontier before descending. Multiple links to the same
// page, cycles and self references must not expand the graph exponentially.
pub(super) const NEIGHBORHOOD: &str = "
    WITH RECURSIVE neighborhood(id, depth) AS (
        SELECT id, 0 FROM documents WHERE path=?1
        UNION
        SELECT e.target_document, n.depth+1 FROM neighborhood n
        JOIN edges e ON e.source_document=n.id
        WHERE n.depth < ?2 AND e.target_document IS NOT NULL
        UNION
        SELECT e.source_document, n.depth+1 FROM neighborhood n
        JOIN edges e ON e.target_document=n.id WHERE n.depth < ?2
    )";

// SQLite orders these paths by UTF-8 bytes. Carry past a trailing maximum
// scalar and let the char iterator skip the surrogate range.
fn prefix_end(prefix: &str) -> Option<String> {
    prefix.char_indices().rev().find_map(|(i, c)| {
        let next = (c..=char::MAX).nth(1)?;
        Some(format!("{}{next}", &prefix[..i]))
    })
}

struct Item {
    fields: Map<String, Value>,
    max_bytes: usize,
}

impl Item {
    fn insert(&mut self, key: &str, value: Value, bytes: usize) {
        // Keys are ASCII literals. Include quotes, colon and comma.
        self.max_bytes += key.len() + 4 + bytes;
        self.fields.insert(key.to_owned(), value);
    }

    fn strings(row: &Row<'_>, names: &[&str], capacity: usize) -> Result<Self> {
        let mut item = Self {
            fields: Map::with_capacity(capacity),
            max_bytes: 2,
        };
        for (index, &key) in names.iter().enumerate() {
            match row.get_ref(index)? {
                ValueRef::Text(bytes) => {
                    let text = std::str::from_utf8(bytes).map_err(|_| Error::IndexRebuilding)?;
                    // Each byte can require at most six bytes as a JSON escape.
                    let bytes = text.len() * 6 + 2;
                    item.insert(key, Value::String(text.to_owned()), bytes);
                }
                ValueRef::Null if key == "target" => item.insert(key, Value::Null, 4),
                ValueRef::Null => {}
                _ => return Err(Error::IndexRebuilding),
            }
        }
        Ok(item)
    }
}

fn node(row: &Row<'_>) -> Result<Item> {
    let mut item = Item::strings(
        row,
        &[
            "path",
            "title",
            "blob",
            "status",
            "confidence",
            "indexError",
        ],
        9,
    )?;
    item.insert("pinned", Value::Bool(row.get(6)?), 5);
    for (index, key) in [(7, "tags"), (8, "appliesTo")] {
        match row.get_ref(index)? {
            ValueRef::Null | ValueRef::Text(b"[]") => item.insert(key, Value::Array(Vec::new()), 2),
            ValueRef::Text(bytes) => {
                let text = std::str::from_utf8(bytes).map_err(|_| Error::IndexRebuilding)?;
                let list = text.parse().map_err(|_| Error::IndexRebuilding)?;
                item.insert(key, list, text.len() * 6);
            }
            _ => return Err(Error::IndexRebuilding),
        }
    }
    Ok(item)
}

fn edge(row: &Row<'_>) -> Result<Item> {
    Item::strings(
        row,
        &[
            "source",
            "target",
            "rawTarget",
            "kind",
            "heading",
            "targetHeading",
            "excerpt",
        ],
        7,
    )
}

// A single title or heading can be as long as the document. Row limits
// alone cannot bound the allocation or fit both lists in a paired reply.
fn page(
    mut rows: Rows<'_>,
    item: fn(&Row<'_>) -> Result<Item>,
    mut ids: Option<&mut Vec<i64>>,
    limit: usize,
) -> Result<(Value, bool)> {
    const BUDGET: usize = (momo_remote::remote::codec::MAX_FRAME_BYTES - 1024) / 2;
    let mut remaining = BUDGET;
    let mut items = Vec::new();
    let mut encoded = Vec::new();
    let mut exact = false;
    let mut measure = |value: &Value| -> Result<usize> {
        encoded.clear();
        serde_json::to_writer(&mut encoded, value).map_err(|_| Error::TooLarge)?;
        Ok(encoded.len() + 1)
    };
    while let Some(row) = rows.next()? {
        if items.len() == limit {
            return Ok((Value::Array(items), true));
        }
        let item = item(row)?;
        let value = Value::Object(item.fields);
        // Serialize only when the worst-case bound reaches the frame budget.
        // Recount the prefix once, then use exact sizes for the remaining rows.
        if !exact && item.max_bytes >= remaining {
            remaining = BUDGET;
            for accepted in &items {
                remaining -= measure(accepted)?;
            }
            exact = true;
        }
        let size = if exact {
            measure(&value)?
        } else {
            item.max_bytes + 1
        };
        if size > remaining {
            return Ok((Value::Array(items), true));
        }
        items.push(value);
        if let Some(ids) = &mut ids {
            ids.push(row.get(9)?);
        }
        remaining -= size;
    }
    Ok((Value::Array(items), false))
}

// A bare LIMIT parameter makes SQLite recompile cached statements on every
// bind. Add the lookahead row in SQL so the query plan stays reusable.
fn edges(
    db: &Connection,
    filter: &str,
    value: &str,
    limit: usize,
    context: bool,
) -> Result<(Value, bool)> {
    let sql = format!("{EDGE} WHERE {filter} ORDER BY e.id LIMIT (?2 + 1)");
    let mut stmt = select(db, &sql)?;
    page(
        stmt.query(params![value, limit as i64, context])?,
        edge,
        None,
        limit,
    )
}

impl Index {
    pub(super) fn tree(&self, request: &Value) -> Result<Value> {
        let prefix = request["prefix"].as_str().unwrap_or_default();
        let offset = request["offset"].as_i64().unwrap_or_default().max(0);
        let limit = limit(request, 500, 10_000);
        // A BLOB sorts after every TEXT path when there is no upper bound.
        let mut stmt = select(
            &self.db,
            &format!(
                "{NODE} WHERE d.path >= ?1 AND d.path < coalesce(?2, x'')
             ORDER BY d.path LIMIT (?3 + 1) OFFSET ?4"
            ),
        )?;
        let rows = stmt.query(params![prefix, prefix_end(prefix), limit as i64, offset])?;
        let (docs, truncated) = page(rows, node, None, limit)?;
        let mut result = json!({"op":"tree","truncated":truncated});
        result["documents"] = docs;
        Ok(result)
    }

    pub(super) fn links(&self, path: &str) -> Result<Value> {
        self.current(path)?;
        let (links, more) = edges(
            &self.db,
            "e.source_document=(SELECT id FROM documents WHERE path=?1)",
            path,
            500,
            true,
        )?;
        let (backlinks, more_back) = edges(
            &self.db,
            "e.target_document=(SELECT id FROM documents WHERE path=?1)",
            path,
            500,
            true,
        )?;
        let mut result = json!({"op":"links","truncated":more || more_back});
        result["links"] = links;
        result["backlinks"] = backlinks;
        Ok(result)
    }

    pub(super) fn graph(&self, request: &Value) -> Result<Value> {
        let center = request
            .get("path")
            .map(|value| value.as_str().ok_or(Error::InvalidPath))
            .transpose()?;
        let hops = match request.get("hops").map(Value::as_u64) {
            None => 1,
            Some(Some(n @ 1..=2)) => n,
            _ => return Err(Error::InvalidPath),
        };
        if let Some(path) = center {
            if hops == 2 {
                validate_document(path)?;
                let root = self.root.as_deref().ok_or(Error::IndexRebuilding)?;
                if let Some(check) = self.graph_checks.start(root, path) {
                    let page = self.graph_page(request, center, hops);
                    // No page leaves the binding without a live blob check.
                    match check.recv() {
                        Ok(blob) => self.check_blob(path, &blob?)?,
                        Err(_) => {
                            self.current(path)?;
                        }
                    }
                    return page;
                }
            }
            self.current(path)?;
        }
        self.graph_page(request, center, hops)
    }

    fn graph_page(&self, request: &Value, center: Option<&str>, hops: u64) -> Result<Value> {
        let limit = limit(request, 1_000, 10_000);
        let (from, order) = if center.is_some() {
            (
                format!(
                    "{NEIGHBORHOOD} {NODE}
                 JOIN (SELECT id, min(depth) AS distance FROM neighborhood GROUP BY id) n
                 ON d.id=n.id"
                ),
                "n.distance, d.path",
            )
        } else {
            (NODE.to_owned(), "d.path")
        };
        let mut stmt = select(&self.db, &format!(
            "{from}
             WHERE (?3 IS NULL OR d.status=?3)
               AND (?4 IS NULL OR EXISTS (
                   SELECT 1 FROM tags WHERE document_id=d.id AND tag=?4
               ))
               AND (?5 IS NULL OR EXISTS (
                   SELECT 1 FROM scopes WHERE document_id=d.id AND applies_to IN (?5,'project/' || ?5)
               ))
             ORDER BY {order} LIMIT (?6 + 1)"
        ))?;
        let args = params![
            center,
            hops as i64,
            request["status"].as_str(),
            request["tag"].as_str(),
            request["project"].as_str(),
            limit as i64,
        ];
        let mut ids = Vec::new();
        let (nodes, truncated) = page(stmt.query(args)?, node, Some(&mut ids), limit)?;
        // Drive the query from selected sources. A top-level OR can make
        // SQLite scan every unresolved link in the repository.
        let (edges, more) = edges(
            &self.db,
            "e.source_document IN (SELECT value FROM json_each(?1))
             AND CASE WHEN e.target_document IS NULL THEN 1
                      ELSE e.target_document IN (SELECT value FROM json_each(?1)) END",
            &serde_json::to_string(&ids).map_err(|_| Error::TooLarge)?,
            50_000,
            center.is_some(),
        )?;
        let mut result = json!({"op":"graph","truncated":truncated || more});
        result["nodes"] = nodes;
        result["edges"] = edges;
        Ok(result)
    }
}
