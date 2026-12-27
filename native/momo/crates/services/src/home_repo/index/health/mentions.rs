use super::super::terms::stem;
use super::*;
use pulldown_cmark::{Event, Options, Parser, Tag, TagEnd};
use rusqlite::params;

// Only match a complete, unique name in ordinary prose. In particular an
// example in a code block or an existing link label is not a request to link.
fn mention(
    body: &str,
    targets: &HashMap<String, &Page>,
    starts: &HashSet<&str>,
    mut accept: impl FnMut(&Page) -> Result<bool>,
) -> Result<()> {
    let mut skipped = 0;
    let mut html = 0usize;
    let options = Options::ENABLE_WIKILINKS
        | Options::ENABLE_TABLES
        | Options::ENABLE_STRIKETHROUGH
        | Options::ENABLE_MATH;
    for event in Parser::new_ext(body, options) {
        match event {
            Event::Start(
                Tag::CodeBlock(_) | Tag::Link { .. } | Tag::Image { .. } | Tag::Heading { .. },
            ) => skipped += 1,
            Event::End(TagEnd::CodeBlock | TagEnd::Link | TagEnd::Image | TagEnd::Heading(_)) => {
                skipped -= 1
            }
            Event::InlineHtml(tag) => {
                if tag.starts_with("</") {
                    html = html.saturating_sub(1);
                } else if !tag.ends_with("/>") {
                    html += 1;
                }
            }
            Event::End(TagEnd::Paragraph) => html = 0,
            Event::Text(text) if skipped == 0 && html == 0 => {
                let plain = normalized(&text);
                let words = plain
                    .split_whitespace()
                    // Keep the prefixes on tags, paths and addresses.
                    .map(|w| {
                        w.trim_matches([
                            '.', ',', '!', '?', ':', ';', '(', ')', '"', '\'', '“', '”', '‘', '’',
                            '。',
                        ])
                    })
                    .collect::<Vec<_>>();
                for start in 0..words.len() {
                    if !starts.contains(words[start])
                        && !stem(words[start]).is_some_and(|s| starts.contains(s))
                    {
                        continue;
                    }
                    let mut key = String::new();
                    let mut longest = None;
                    for word in words[start..].iter().take(8) {
                        if word.is_empty() || key.len() + word.len() > 160 {
                            break;
                        }
                        if !key.is_empty() {
                            key.push(' ');
                        }
                        key.push_str(word);
                        // Prefer an exact name. A Korean postposition is
                        // attached to the last word of the title in prose.
                        let candidate = targets.get(&key).or_else(|| {
                            let last = stem(word)?;
                            targets.get(&key[..key.len() - word.len() + last.len()])
                        });
                        if let Some(&target) = candidate {
                            longest = Some(target);
                        }
                    }
                    if let Some(target) = longest
                        && accept(target)?
                    {
                        return Ok(());
                    }
                }
            }
            _ => (),
        }
    }
    Ok(())
}

impl Index {
    pub(super) fn mentions(
        &self,
        pages: &[Page],
        by_id: &HashMap<i64, &Page>,
        batch: &mut Batch,
    ) -> Result<()> {
        let mut stmt = self.db.prepare(
            "SELECT substr(alias,6),min(document_id) FROM aliases WHERE alias GLOB 'name:*'
             GROUP BY alias HAVING count(*)=1",
        )?;
        let mut rows = stmt.query([])?;
        let mut targets = HashMap::new();
        while let Some(row) = rows.next()? {
            let alias: String = row.get(0)?;
            if (8..=160).contains(&alias.len())
                && let Some(&doc) = by_id.get(&row.get::<_, i64>(1)?)
                && doc.writable
                && !doc.stale
                && batch.available(doc)
            {
                targets.insert(alias, doc);
            }
        }
        if targets.is_empty() {
            return Ok(());
        }
        let starts = targets
            .keys()
            .filter_map(|name| name.split_whitespace().next())
            .collect();

        let mut sections = self
            .db
            .prepare("SELECT body FROM sections WHERE document_id=? ORDER BY ordinal")?;
        let mut exists = self.db.prepare(
            "SELECT EXISTS(SELECT 1 FROM edges WHERE target_document=? AND source_document=?)",
        )?;
        for source in pages {
            if batch.full() {
                break;
            }
            if !source.independent() || !batch.available(source) {
                continue;
            }
            let mut rows = sections.query([source.id])?;
            while let Some(row) = rows.next()? {
                mention(&row.get::<_, String>(0)?, &targets, &starts, |target| {
                    if source.compatible(target)
                        && batch.available(target)
                        && !exists
                            .query_row(params![target.id, source.id], |r| r.get::<_, bool>(0))?
                    {
                        batch.add(source, target, RepairKind::Link);
                        return Ok(!batch.available(source));
                    }
                    Ok(false)
                })?;
                if !batch.available(source) {
                    break;
                }
            }
        }
        Ok(())
    }
}
