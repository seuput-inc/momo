//! Extract from a bounded snapshot of the already confined regular file.
//! A document read never authorizes overwriting the binary with its text.
use rusqlite::{Connection, OpenFlags};
use std::io::{Read, Seek, Write};
use std::{fs::File, path::Path};
mod pdf;

const MAX_BYTES: usize = 8 * 1024 * 1024;

pub(super) fn read(mut file: &File, path: &Path) -> Result<Option<String>, String> {
    let mut magic = [0u8; 16];

    let mut n = 0;
    while n < magic.len() {
        let got = file.read(&mut magic[n..]).map_err(|e| e.to_string())?;
        if got == 0 {
            break;
        }
        n += got;
    }
    file.rewind().map_err(|e| e.to_string())?;
    let ext = path
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    let sqlite = &magic == b"SQLite format 3\0";
    let pdf = magic.starts_with(b"%PDF-");
    let office =
        magic.starts_with(b"PK\x03\x04") && matches!(ext.as_str(), "docx" | "pptx" | "xlsx");
    if !sqlite && !office && !pdf {
        return Ok(None);
    }
    if file.metadata().map_err(|e| e.to_string())?.len() > MAX_BYTES as u64 {
        return Err("Document exceeds 8 MiB input limit".into());
    }
    let mut bytes = Vec::new();
    file.take(MAX_BYTES as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| e.to_string())?;
    if bytes.len() > MAX_BYTES {
        return Err("Document exceeds 8 MiB input limit".into());
    }
    if pdf {
        return pdf::extract(&bytes).map(Some);
    }
    // Never let SQLite discover live journals, WAL or SHM sidecars.
    let mut tmp = tempfile::Builder::new()
        .suffix(if sqlite {
            ".sqlite"
        } else {
            match ext.as_str() {
                "docx" => ".docx",
                "xlsx" => ".xlsx",
                _ => ".pptx",
            }
        })
        .tempfile()
        .map_err(|e| e.to_string())?;
    tmp.write_all(&bytes).map_err(|e| e.to_string())?;
    if sqlite {
        return schema(tmp.path())
            .map(Some)
            .map_err(|e| format!("Cannot read SQLite schema: {e}"));
    }
    office_text(tmp.path()).map(Some)
}

fn schema(path: &Path) -> rusqlite::Result<String> {
    let db = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    db.execute_batch("PRAGMA trusted_schema=OFF; PRAGMA query_only=ON; PRAGMA cache_size=-1024;")?;
    // Only fixed catalog queries. No user-defined SQL, views or virtual tables.
    let mut stmt =
        db.prepare("SELECT substr(sql,1,4096) FROM sqlite_schema WHERE sql IS NOT NULL LIMIT 129")?;
    let mut text = String::from("SQLite schema (main file snapshot, excludes WAL)\n");
    for (i, row) in stmt
        .query_map([], |row| row.get::<_, String>(0))?
        .enumerate()
    {
        if i == 128 {
            text.push_str("[more objects omitted]\n");
            break;
        }
        let sql = row?;
        text.push_str(&sql);
        if sql.chars().count() == 4096 {
            text.push('…');
        }
        text.push('\n');
    }
    Ok(text)
}

fn office_text(path: &Path) -> Result<String, String> {
    let preview =
        crate::fs::preview::file_preview(path.to_str().ok_or("Invalid document path")?, None)
            .map_err(|e| e.message.to_string())?;
    let mut paragraphs: Vec<_> = preview.title.into_iter().chain(preview.lines).collect();
    paragraphs.extend(preview.table_rows.into_iter().map(|row| row.join("\t")));
    if paragraphs.is_empty() {
        return Err("No supported Office text".into());
    }
    paragraphs
        .push("[Office preview: initial paragraphs, first slide or first worksheet only]".into());
    Ok(paragraphs.join("\n"))
}
