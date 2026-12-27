use super::*;
use crate::care::curate::{NEAR_IDENTICAL, overlap};
use crate::home_repo::curator::RefactorPair;
use crate::upkeep::rules_file::{Terms, content_terms};
use std::cell::OnceCell;
use std::collections::{BTreeMap, VecDeque};
use std::rc::Rc;

#[derive(Default)]
pub(super) struct Pairs {
    pub total: u64,
    pub samples: Vec<[String; 2]>,
}

impl Pairs {
    fn report(&mut self, a: &Page, b: &Page) {
        if self.samples.len() < SAMPLES {
            self.samples
                .push([a, b].map(|p| firewall::display_path(&p.path).to_owned()));
        }
    }
}

// A repeated title alone ("Setup", "Notes") is weak evidence. Compare
// keywords only within a matching title or slug, using the same overlap
// threshold as the local curator. Never make this a rules-only merge.
struct Topic<'a> {
    page: &'a Page,
    body: String,
    words: OnceCell<Terms>,
}

impl Topic<'_> {
    fn words(&self) -> &Terms {
        self.words.get_or_init(|| content_terms(&self.body))
    }
}

fn priority(page: &Page) -> (bool, std::cmp::Reverse<i64>, &str) {
    (page.stale, std::cmp::Reverse(page.verified), &page.path)
}

impl Index {
    pub(super) fn duplicates(
        &self,
        pages: &[Page],
        plan: Option<(&mut Batch, bool)>,
    ) -> Result<Pairs> {
        let mut pairs = Pairs::default();
        let mut groups = BTreeMap::<(String, Option<String>), Vec<&Page>>::new();
        let mut similar = Vec::new();
        let mut names = HashMap::<String, VecDeque<Rc<Topic>>>::new();
        let mut stmt = self.db.prepare(
            "SELECT d.title,group_concat(s.body,'' ORDER BY s.ordinal),
                    min(s.start_byte)>0 OR max(s.level=1)
             FROM documents d JOIN sections s ON d.id=s.document_id WHERE d.id=?",
        )?;
        for page in pages {
            let (title, body, named): (String, String, bool) =
                stmt.query_row([page.id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
            if !body.chars().any(char::is_alphanumeric) {
                continue;
            }
            // Identical placeholders and headings are useful to flag, but
            // not enough to retire a page. Require substantive body text.
            if plan.is_some()
                && !body.lines().map(str::trim).any(|line| {
                    !line.starts_with('#')
                        && line.len() >= 8
                        && line.chars().any(char::is_alphanumeric)
                })
            {
                continue;
            }
            // documents.body_hash includes YAML. Section text is the actual
            // body, even when the two pages have different owner metadata.
            // If a header or H1 can supply a title, preserve distinct titles
            // in the plan. Plain text without either uses a path-derived name.
            let title_key = (plan.is_some() && named).then(|| sha256_hex(title.as_bytes()));
            let copies = groups
                .entry((sha256_hex(body.as_bytes()), title_key))
                .or_default();
            pairs.total += copies.len() as u64;
            for other in copies.iter().take(SAMPLES - pairs.samples.len()) {
                pairs.report(other, page);
            }
            copies.push(page);
            // Never judge a possible contradiction from a truncated prefix.
            // The adviser must be able to read both pages completely.
            if matches!(plan, Some((_, false)))
                || title.len() > RefactorPair::MAX_TITLE
                || body.len() > RefactorPair::MAX_EXCERPT
            {
                continue;
            }
            // Compare only the nearest few candidates for repeated names.
            // Exact groups already counted every pair without enumerating it.
            let topic = Rc::new(Topic {
                page,
                body,
                words: OnceCell::new(),
            });
            let mut checked = HashSet::new();
            for name in [title.as_str(), markdown::stem(&page.path)] {
                let key: String = normalized(name)
                    .chars()
                    .filter(|ch| ch.is_alphanumeric())
                    .collect();
                if key.chars().count() < 3 {
                    continue;
                }
                let bucket = names.entry(key).or_default();
                if bucket.back().is_some_and(|last| last.page.id == page.id) {
                    continue;
                }
                for prior in bucket.iter() {
                    if !checked.insert(prior.page.id)
                        || prior.body == topic.body
                        || topic.words().len() < 3
                        || prior.words().len() < 3
                        || overlap(topic.words(), prior.words()) < NEAR_IDENTICAL
                    {
                        continue;
                    }
                    pairs.total += 1;
                    let other = prior.page;
                    pairs.report(other, page);
                    if plan.is_some()
                        && other.independent()
                        && page.independent()
                        && other.compatible(page)
                    {
                        similar.push(if priority(other) < priority(page) {
                            (page, other)
                        } else {
                            (other, page)
                        });
                    }
                }
                if bucket.len() == 8 {
                    bucket.pop_front();
                }
                bucket.push_back(Rc::clone(&topic));
            }
        }
        if let Some((batch, _)) = plan {
            // Prefer a fresh, recently verified canonical page, then a stable
            // path. Never retire an existing participant in a replacement.
            let mut winners = HashMap::new();
            for copies in groups.values_mut().filter(|group| group.len() > 1) {
                copies.sort_by_key(|p| priority(p));
                for &page in copies.iter().filter(|p| p.independent()) {
                    let key = (page.folder(), &page.scope);
                    if let Some(&winner) = winners.get(&key) {
                        batch.add(page, winner, RepairKind::Duplicate);
                    } else {
                        winners.insert(key, page);
                    }
                }
                winners.clear();
            }
            for (source, target) in similar {
                batch.add(source, target, RepairKind::Similar);
            }
        }
        Ok(pairs)
    }
}
