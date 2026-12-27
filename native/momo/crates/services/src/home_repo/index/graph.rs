use rusqlite::{Connection, Row, params};
use serde_json::{Value, json};

use super::{Error, Index, Result, limit, path};

const NODE: &str = "
    SELECT d.id, d.path, d.title, d.blob_oid, d.status, d.pinned, d.confidence, d.index_error,
           (SELECT json_group_array(tag) FROM tags WHERE document_id=d.id),
           (SELECT json_group_array(applies_to) FROM scopes WHERE document_id=d.id)
    FROM documents d";

const EDGE: &str = "
    SELECT src.path, dst.path, e.raw_target, s.heading, e.target_heading, e.kind, e.excerpt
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

fn optional(row: &Row<'_>, index: usize, object: &mut Value, key: &str) -> rusqlite::Result<()> {
    if let Some(value) = row.get::<_, Option<String>>(index)? {
        object[key] = Value::String(value);
    }
    Ok(())
}

fn node(row: &Row<'_>) -> rusqlite::Result<(i64, Value)> {
    let list = |index| -> rusqlite::Result<Value> {
        let text = row.get::<_, String>(index)?;
        Ok(serde_json::from_str(&text).unwrap_or_else(|_| json!([])))
    };
    let mut value = json!({
        "path": row.get::<_, String>(1)?,
        "title": row.get::<_, String>(2)?,
        "blob": row.get::<_, String>(3)?,
        "status": row.get::<_, String>(4)?,
        "pinned": row.get::<_, bool>(5)?,
        "tags": list(8)?,
        "appliesTo": list(9)?,
    });
    optional(row, 6, &mut value, "confidence")?;
    optional(row, 7, &mut value, "indexError")?;
    Ok((row.get(0)?, value))
}

// A single title or heading can be as long as the document. Row limits
// alone cannot bound the allocation or fit both lists in a paired reply.
fn page<T>(
    rows: impl Iterator<Item = rusqlite::Result<T>>,
    value: impl Fn(&T) -> &Value,
    limit: usize,
) -> Result<(Vec<T>, bool)> {
    let mut remaining = (momo_remote::remote::codec::MAX_FRAME_BYTES - 1024) / 2;
    let mut items = Vec::new();
    for row in rows {
        let row = row?;
        let size = serde_json::to_vec(value(&row))
            .map_err(|_| Error::TooLarge)?
            .len()
            + 1;
        if size > remaining || items.len() == limit {
            return Ok((items, true));
        }
        items.push(row);
        remaining -= size;
    }
    Ok((items, false))
}

fn edges(
    db: &Connection,
    filter: &str,
    value: &str,
    limit: usize,
    context: bool,
) -> Result<(Vec<Value>, bool)> {
    let sql = format!("{EDGE} WHERE {filter} ORDER BY e.id LIMIT ?2");
    let mut stmt = db.prepare(&sql)?;
    let rows = stmt.query_map(params![value, limit as i64 + 1], |row| {
        let mut edge = json!({
            "source":row.get::<_, String>(0)?,
            "target":row.get::<_, Option<String>>(1)?,
            "rawTarget":row.get::<_, String>(2)?,
            "kind":row.get::<_, String>(5)?,
        });
        optional(row, 3, &mut edge, "heading")?;
        optional(row, 4, &mut edge, "targetHeading")?;
        if context {
            optional(row, 6, &mut edge, "excerpt")?;
        }
        Ok(edge)
    })?;
    page(rows, |v| v, limit)
}

impl Index {
    pub(super) fn tree(&self, request: &Value) -> Result<Value> {
        let prefix = request["prefix"].as_str().unwrap_or_default();
        let offset = request["offset"].as_i64().unwrap_or_default().max(0);
        let limit = limit(request, 500, 10_000);
        let mut stmt = self.db.prepare(&format!(
            "{NODE} WHERE substr(d.path,1,length(?1))=?1 ORDER BY d.path LIMIT ?2 OFFSET ?3"
        ))?;
        let rows = stmt.query_map(params![prefix, limit as i64 + 1, offset], |r| {
            node(r).map(|(_, v)| v)
        })?;
        let (docs, truncated) = page(rows, |v| v, limit)?;
        Ok(json!({"op":"tree","documents":docs,"truncated":truncated}))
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
        Ok(json!({"op":"links","links":links,"backlinks":backlinks,"truncated":more || more_back}))
    }

    pub(super) fn graph(&self, request: &Value) -> Result<Value> {
        let center = request.get("path").map(|_| path(request)).transpose()?;
        let hops = match request.get("hops").map(Value::as_u64) {
            None => 1,
            Some(Some(n @ 1..=2)) => n,
            _ => return Err(Error::InvalidPath),
        };
        let limit = limit(request, 1_000, 10_000);
        let (from, order) = if let Some(path) = center {
            self.current(path)?;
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
        let mut stmt = self.db.prepare(&format!(
            "{from}
             WHERE (?3 IS NULL OR d.status=?3)
               AND (?4 IS NULL OR EXISTS (
                   SELECT 1 FROM tags WHERE document_id=d.id AND tag=?4
               ))
               AND (?5 IS NULL OR EXISTS (
                   SELECT 1 FROM scopes WHERE document_id=d.id AND applies_to IN (?5,'project/' || ?5)
               ))
             ORDER BY {order} LIMIT ?6"
        ))?;
        let args = params![
            center,
            hops as i64,
            request["status"].as_str(),
            request["tag"].as_str(),
            request["project"].as_str(),
            limit as i64 + 1,
        ];
        let (nodes, truncated) = page(stmt.query_map(args, node)?, |(_, v)| v, limit)?;
        let (ids, nodes): (Vec<_>, Vec<_>) = nodes.into_iter().unzip();
        let (edges, more) = edges(
            &self.db,
            "e.source_document IN (SELECT value FROM json_each(?1))
             AND (e.target_document IS NULL OR e.target_document IN (SELECT value FROM json_each(?1)))",
            &json!(ids).to_string(), 50_000, center.is_some(),
        )?;
        Ok(json!({"op":"graph","nodes":nodes,"edges":edges,"truncated":truncated || more}))
    }
}
