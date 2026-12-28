//! Turn verified inbox proposals into one set of optimistic Markdown edits.
//! The service owns the files, graph preflight, journal and publication.
mod assist;
mod markdown;
#[cfg(test)]
mod tests;

use std::{collections::BTreeMap, sync::Arc};

pub(super) use assist::advise;
pub(super) use markdown::contains_solution;

use momo_base::{git::parse::slugify_name, sha256_hex};
use momo_services::{
    care::curate::{CuratePage, NEAR_IDENTICAL, candidate_pairs, code_verdict, overlap, terms_of},
    home_repo::{
        Authority, Channel, Error, HomeRepo, Result,
        curator::{DocumentEdit, Kind, Proposal, Submission, project_scope},
    },
    upkeep::{
        distill::{DistillKind, KnownPage, proposal_path},
        rules_file::content_terms,
        supersede::page_to_replace,
    },
};
use serde_json::{Value, json};

pub(super) const INDEX: &str = "index.md";

/// Called by CuratorPort on the service's blocking worker. Authority is
/// pinned to the elected head and binding. Losing it leaves the queue intact.
pub(super) fn prepare(
    home: &Arc<HomeRepo>,
    access: Authority,
    proposals: &[Submission],
) -> Result<Vec<DocumentEdit>> {
    plan(reader(home, access)?, proposals)
}

fn reader(home: &Arc<HomeRepo>, access: Authority) -> Result<impl Fn(Value) -> Result<Value> + '_> {
    let binding = home.active_binding().ok_or(Error::CuratorBusy)?;
    Ok(move |mut request: Value| {
        if !access() || !home.verified() {
            return Err(Error::CuratorBusy);
        }
        request["binding"] = json!(binding);
        let response = tokio::runtime::Handle::current().block_on(home.request(
            Channel::Read,
            request,
            access.clone(),
            None,
        ));
        if !access() || !home.verified() {
            return Err(Error::CuratorBusy);
        }
        response
    })
}

fn project(applies_to: &[String]) -> Result<&str> {
    project_scope(applies_to).ok_or(Error::Forbidden)
}

fn sorted(values: &mut Vec<String>) {
    values.sort();
    values.dedup();
}

fn decisions(proposal: &Proposal) -> impl Iterator<Item = &String> {
    proposal
        .suggested_links
        .iter()
        .filter(|path| path.starts_with("decisions/"))
}

fn global_skill(p: &Proposal) -> bool {
    p.kind == Kind::Skill && p.applies_to.is_empty()
}

fn skill_source(path: &str) -> bool {
    path.starts_with("lessons/") || path.starts_with("playbooks/")
}

// Agent Skills use portable lowercase names. Keep existing canonical names
// intact and distinguish titles that would otherwise lose whole scripts.
pub(super) fn skill_name(title: &str) -> String {
    let slug = slugify_name(title);
    if title.is_ascii() && super::super::work::skills::valid_name(&slug) {
        return slug;
    }
    let prefix = if slug.is_empty() {
        "skill"
    } else {
        &slug[..slug.len().min(50)]
    };
    let hash = sha256_hex(title.as_bytes());
    format!(
        "{}-{}-{}",
        prefix.trim_end_matches('-'),
        &hash[..8],
        &hash[8..12]
    )
}

fn normalized(mut p: Proposal) -> Proposal {
    sorted(&mut p.applies_to);
    sorted(&mut p.suggested_links);
    sorted(&mut p.evidence);
    if p.kind == Kind::Correction && decisions(&p).next().is_none() {
        p.kind = Kind::Lesson;
    }
    p.title = markdown::one_line(&p.title);
    p.problem = markdown::one_line(&p.problem);
    if global_skill(&p) {
        p.resolution = p
            .resolution
            .trim_end_matches(['\n', '\r'])
            .replace("\r\n", "\n");
        return p;
    }
    p.resolution = if matches!(p.kind, Kind::Playbook | Kind::Skill) {
        p.resolution
            .lines()
            .map(markdown::one_line)
            .filter(|line| !line.is_empty())
            .collect::<Vec<_>>()
            .join("\n")
    } else {
        markdown::one_line(&p.resolution)
    };
    p
}

/// Capture the verified code version even if the lesson waits in the
/// queue for hours. Only the catalog can resolve decision replacements.
pub(super) fn learned_path(p: &Proposal) -> Option<String> {
    if matches!(p.kind, Kind::Decision | Kind::Correction) && decisions(p).next().is_some() {
        return None;
    }
    destination(&normalized(p.clone()), None).ok()
}

/// A repeated attestation strengthens retrieval only for the exact active
/// case. A grouped case may live under a different proposal's file name.
pub(super) fn verified_target(
    home: &Arc<HomeRepo>,
    access: Authority,
    proposal: &Proposal,
) -> Option<(String, String)> {
    let catalog = Catalog(reader(home, access).ok()?);
    let p = normalized(proposal.clone());
    let scope = project(&p.applies_to).ok()?;
    let target = |path: &str| {
        let page = catalog.page(&catalog.metadata(path).ok()??, scope).ok()?;
        (page.scopes == p.applies_to && markdown::same_solution(&page.doc, &p))
            .then_some((page.doc.path, page.doc.expected_blob?))
    };
    if let Some(path) = learned_path(&p)
        && let Some(found) = target(&path)
    {
        return Some(found);
    }
    let query = &p.problem[..p.problem.floor_char_boundary(2048)];
    let hits = (catalog.0)(json!({"op":"search", "project":scope, "automatic":true,
        "query":query, "limit":6}))
    .ok()?;
    let mut matches = hits["hits"].as_array()?.iter().filter_map(|hit| {
        let found = target(hit["path"].as_str()?)?;
        (hit["revision"] == found.1).then_some(found)
    });
    let found = matches.next()?;
    matches.all(|other| other == found).then_some(found)
}

/// Similarity finds candidates, never permission to change a decision. Two
/// fixes must also agree on the full solution, scope and replacement target.
fn merge(submissions: &[Submission]) -> Result<Vec<Proposal>> {
    let mut proposals = Vec::new();
    let mut pages = Vec::new();
    for submission in submissions {
        submission.key()?;
        let p = normalized(submission.proposal.clone());
        pages.push(CuratePage {
            project: if global_skill(&p) {
                String::new()
            } else {
                project(&p.applies_to)?.into()
            },
            title: p.title.clone(),
            markdown: p.problem.clone(),
            terms: terms_of(&p.title, &p.problem),
            path: p.title.clone(),
            workspace: String::new(),
            pinned: false,
            global: false,
            kind: None,
            updated_at: None,
            id: String::new(),
        });
        proposals.push(p);
    }
    let candidates = candidate_pairs(&pages, "en");
    let mut kept: Vec<(usize, Proposal)> = Vec::new();
    for (index, p) in proposals.into_iter().enumerate() {
        let duplicate = kept.iter_mut().find(|(i, other)| {
            p.kind == other.kind
                && p.observation() == other.observation()
                && (p.kind != Kind::Skill || skill_name(&p.title) == skill_name(&other.title))
                && p.resolution == other.resolution
                && p.applies_to == other.applies_to
                && (!matches!(p.kind, Kind::Decision | Kind::Correction)
                    || decisions(&p).eq(decisions(other)))
                && (p.problem == other.problem
                    || !p.observation()
                        && candidates.iter().any(|pair| {
                            ((pair.a == *i && pair.b == index) || (pair.a == index && pair.b == *i))
                                && code_verdict(&pages, pair).is_some()
                        }))
        });
        if let Some((_, other)) = duplicate {
            combine_references(other, &p);
        } else {
            kept.push((index, p));
        }
    }
    Ok(kept.into_iter().map(|(_, proposal)| proposal).collect())
}

fn combine_references(other: &mut Proposal, p: &Proposal) {
    other.evidence.extend(p.evidence.iter().cloned());
    other
        .suggested_links
        .extend(p.suggested_links.iter().cloned());
    sorted(&mut other.evidence);
    sorted(&mut other.suggested_links);
}

// Keep both original cases. A shared topic alone does not justify grouping
// different decisions or procedures, even in the same project.
fn similar_observations(a: &Proposal, b: &Proposal) -> bool {
    let similar = |x: &str, y: &str| {
        x == y || overlap(&content_terms(x), &content_terms(y)) >= NEAR_IDENTICAL
    };
    a.observation()
        && b.observation()
        && a.kind == b.kind
        && a.applies_to == b.applies_to
        && a.suggested_links.is_empty()
        && b.suggested_links.is_empty()
        && similar(&a.problem, &b.problem)
        && similar(&a.resolution, &b.resolution)
}

/// No model-provided file name. The suffix keeps two projects, solutions
/// or generations with the same title distinct, while new citations merge.
fn destination(p: &Proposal, replaces: Option<&str>) -> Result<String> {
    let folder = match p.kind {
        Kind::Correction if replaces.is_some() => "decisions",
        Kind::Correction | Kind::Lesson => "lessons",
        Kind::Decision => "decisions",
        Kind::Playbook => "playbooks",
        Kind::Skill => return Ok(format!("skills/{}/SKILL.md", skill_name(&p.title))),
        Kind::Reference => "references",
    };
    // Stable even if another attempt gives the same failure a new title.
    let name = proposal_path(DistillKind::Decision, &p.problem);
    let slug = name
        .trim_start_matches("decisions/")
        .trim_end_matches(".md");
    let canonical = serde_json::to_vec(&(&p.applies_to, &p.problem, &p.resolution, replaces))
        .map_err(|_| Error::Forbidden)?;
    // A later verification must never inherit an observation's low
    // confidence or lend its authority to an unverified page.
    let digest = if p.observation() {
        sha256_hex(&[b"observation\0".as_slice(), canonical.as_slice()].concat())
    } else {
        sha256_hex(&canonical)
    };
    Ok(format!(
        "{folder}/{slug}-{}.md",
        super::digest_label(&digest[..12])
    ))
}

struct Catalog<F>(F);

struct Page {
    title: String,
    scopes: Vec<String>,
    doc: DocumentEdit,
}

/// The planner owns destinations, revisions and every frontmatter field.
/// A refinement can group verified cases, never replace their original text.
struct Draft {
    proposal: Proposal,
    previous: Option<Page>,
    extend: Option<Page>,
    overview: String,
    variants: Vec<Proposal>,
    skill_sources: Vec<String>,
}

impl<F: Fn(Value) -> Result<Value>> Catalog<F> {
    /// Use recent local receipts to identify generated pages. Callers must
    /// still check the current scope, confidence and original solution.
    fn published(&self, observations: bool) -> Result<BTreeMap<String, Proposal>> {
        let history = (self.0)(json!({"op":"learning","limit":100}))?;
        let mut known = BTreeMap::new();
        for receipt in history["receipts"].as_array().into_iter().flatten() {
            if receipt["state"] == "published"
                && (receipt["evidenceKind"] == "observation") == observations
                && let Ok(p) = serde_json::from_value::<Proposal>(receipt["proposal"].clone())
                && p.observation() == observations
                && let Some(path) = learned_path(&p)
            {
                known.insert(path, normalized(p));
            }
        }
        Ok(known)
    }

    fn observation_page(
        &self,
        p: &Proposal,
        known: &BTreeMap<String, Proposal>,
    ) -> Result<Option<Page>> {
        for (path, prior) in known {
            if !similar_observations(p, prior) {
                continue;
            }
            let Some(node) = self.metadata(path)? else {
                continue;
            };
            if node["pinned"] != false
                || node["confidence"] != "low"
                || node["status"] != "active"
                || !node["indexError"].is_null()
                || node["appliesTo"] != json!(p.applies_to)
            {
                continue;
            }
            let page = self.page(&node, project(&p.applies_to)?)?;
            // Leave room for every case in the batch and the owner's notes.
            if page.doc.markdown.len() < 64 * 1024 && markdown::same_solution(&page.doc, prior) {
                return Ok(Some(page));
            }
        }
        Ok(None)
    }

    fn metadata(&self, path: &str) -> Result<Option<Value>> {
        let tree = (self.0)(json!({"op":"tree", "prefix":path, "limit":1}))?;
        let item = &tree["documents"][0];
        Ok((item["path"] == path).then(|| item.clone()))
    }

    fn document(&self, node: &Value) -> Result<DocumentEdit> {
        if node["pinned"] != false || !node["indexError"].is_null() {
            return Err(Error::Forbidden);
        }
        let path = node["path"].as_str().ok_or(Error::RevisionConflict)?;
        let blob = node["blob"].as_str().ok_or(Error::RevisionConflict)?;
        let data = (self.0)(json!({"op":"document", "path":path}))?;
        if data["blob"] != blob || !data["indexError"].is_null() {
            return Err(Error::RevisionConflict);
        }
        Ok(DocumentEdit {
            path: path.into(),
            expected_blob: Some(blob.into()),
            markdown: data["markdown"]
                .as_str()
                .ok_or(Error::RevisionConflict)?
                .into(),
        })
    }

    fn page(&self, node: &Value, scope: &str) -> Result<Page> {
        if node["status"] != "active" {
            return Err(Error::Forbidden);
        }
        let mut scopes: Vec<String> =
            serde_json::from_value(node["appliesTo"].clone()).map_err(|_| Error::Forbidden)?;
        sorted(&mut scopes);
        if !(scope.is_empty() && scopes.is_empty()) && project(&scopes)? != scope {
            return Err(Error::Forbidden);
        }
        Ok(Page {
            title: node["title"].as_str().ok_or(Error::Forbidden)?.to_owned(),
            scopes,
            doc: self.document(node)?,
        })
    }

    fn target(&self, p: &Proposal, replaces: Option<&str>, overview: &str) -> Result<Page> {
        let path = destination(p, replaces)?;
        if let Some(node) = self.metadata(&path)? {
            return self.page(
                &node,
                if global_skill(p) {
                    ""
                } else {
                    project(&p.applies_to)?
                },
            );
        }
        Ok(Page {
            title: p.title.clone(),
            scopes: p.applies_to.clone(),
            doc: DocumentEdit {
                markdown: markdown::new_document(&path, p, replaces, overview)?,
                path,
                expected_blob: None,
            },
        })
    }

    fn index(&self) -> Result<Option<DocumentEdit>> {
        match self.metadata(INDEX)? {
            Some(node) if node["pinned"] == true || !node["indexError"].is_null() => Ok(None),
            Some(node) => self.document(&node).map(Some),
            None => Ok(Some(DocumentEdit {
                path: INDEX.into(),
                expected_blob: None,
                markdown: "# Knowledge\n".into(),
            })),
        }
    }

    fn predecessor(&self, p: &Proposal, project: &str) -> Result<Option<Page>> {
        let mut predecessor = None;
        for path in &p.suggested_links {
            // A repeat can promote a queued procedure. Validate these
            // links against the whole batch in render().
            if p.kind == Kind::Skill && skill_source(path) {
                continue;
            }
            let node = self.metadata(path)?.ok_or(Error::Forbidden)?;
            if !super::eligible(&node, project) {
                return Err(Error::Forbidden);
            }
            let title = node["title"].as_str().ok_or(Error::Forbidden)?;
            if !path.starts_with("decisions/")
                || !(p.kind == Kind::Correction
                    || (p.kind == Kind::Decision && p.title.eq_ignore_ascii_case(title)))
            {
                continue;
            }
            if predecessor.is_some() {
                return Err(Error::Forbidden);
            }
            predecessor = Some(self.decision(&node, project)?);
        }
        Ok(predecessor)
    }

    /// Both planners use this gate. Only an active, unpinned decision in
    /// exactly one project may acquire a successor.
    fn decision(&self, node: &Value, scope: &str) -> Result<Page> {
        let path = node["path"]
            .as_str()
            .filter(|s| s.starts_with("decisions/"))
            .ok_or(Error::Forbidden)?;
        let known = KnownPage {
            path: path.to_owned(),
            pinned: node["pinned"] != false,
            ..Default::default()
        };
        page_to_replace(DistillKind::Decision, Some(path), &[known]).ok_or(Error::Forbidden)?;
        self.page(node, scope)
    }

    fn drafts(&self, proposals: &[Submission]) -> Result<Vec<Draft>> {
        let mut drafts: Vec<Draft> = Vec::new();
        let known = if proposals.iter().any(|s| s.proposal.observation()) {
            self.published(true)?
        } else {
            BTreeMap::new()
        };
        for proposal in merge(proposals)? {
            let previous = if global_skill(&proposal) {
                if !proposal.suggested_links.is_empty()
                    || skill_name(&proposal.title) != proposal.title
                {
                    return Err(Error::Forbidden);
                }
                None
            } else {
                self.predecessor(&proposal, project(&proposal.applies_to)?)?
            };
            let mut skill_sources = Vec::new();
            let mut extend = None;
            if proposal.observation() && proposal.suggested_links.is_empty() {
                if let Some(draft) = drafts.iter_mut().find(|d| {
                    let original = d
                        .extend
                        .as_ref()
                        .and_then(|page| known.get(&page.doc.path))
                        .unwrap_or(&d.proposal);
                    similar_observations(&proposal, original)
                }) {
                    draft.variants.push(proposal);
                    continue;
                }
                extend = self.observation_page(&proposal, &known)?;
            }
            if proposal.kind == Kind::Skill {
                skill_sources.extend(
                    proposal
                        .suggested_links
                        .iter()
                        .filter(|s| skill_source(s))
                        .cloned(),
                );
                if let Some(draft) = drafts.iter_mut().find(|d| {
                    d.proposal.kind == Kind::Skill
                        && skill_name(&d.proposal.title) == skill_name(&proposal.title)
                }) {
                    if draft.proposal.applies_to != proposal.applies_to {
                        return Err(Error::Forbidden);
                    }
                    draft.skill_sources.extend(skill_sources);
                    combine_references(&mut draft.proposal, &proposal);
                    draft.variants.push(proposal);
                    continue;
                }
            }
            drafts.push(Draft {
                proposal,
                previous,
                extend,
                overview: String::new(),
                variants: Vec::new(),
                skill_sources,
            });
        }
        Ok(drafts)
    }
}

fn plan(
    query: impl Fn(Value) -> Result<Value>,
    proposals: &[Submission],
) -> Result<Vec<DocumentEdit>> {
    let catalog = Catalog(query);
    render(&catalog, catalog.drafts(proposals)?)
}

fn render(
    catalog: &Catalog<impl Fn(Value) -> Result<Value>>,
    drafts: Vec<Draft>,
) -> Result<Vec<DocumentEdit>> {
    let mut edits = BTreeMap::new();
    let mut index = catalog.index()?;
    let mut source_projects = BTreeMap::new();
    let mut backlinks = Vec::new();
    for Draft {
        proposal: p,
        previous: mut old,
        extend,
        overview,
        variants,
        skill_sources,
    } in drafts
    {
        let Page {
            title,
            scopes,
            mut doc,
        } = if let Some(mut page) = extend {
            markdown::append_case(&mut page.doc, &p, &overview);
            page
        } else if let Some(confirmed) = old.take_if(|page| markdown::same_solution(&page.doc, &p)) {
            confirmed
        } else {
            catalog.target(
                &p,
                old.as_ref().map(|page| page.doc.path.as_str()),
                &overview,
            )?
        };
        if scopes != p.applies_to {
            return Err(Error::Forbidden);
        }
        let path = doc.path.clone();
        if skill_source(&path) {
            source_projects.insert(path.clone(), project(&scopes)?.to_owned());
        }
        for source in skill_sources {
            backlinks.push((source, project(&scopes)?.to_owned(), path.clone()));
        }
        if p.kind == Kind::Skill && doc.expected_blob.is_some() {
            markdown::extend_skill(&mut doc, &p, &overview)?;
        }
        markdown::enrich(&mut doc, &p)?;
        for variant in variants {
            if global_skill(&variant) {
                markdown::extend_skill(&mut doc, &variant, "")?;
            } else {
                markdown::append_case(&mut doc, &variant, "");
            }
        }
        if edits.insert(path.clone(), doc).is_some() {
            return Err(Error::Forbidden);
        }
        if let Some(index) = &mut index {
            markdown::add_entry(&mut index.markdown, &path, &title);
        }
        if let Some(Page {
            title,
            doc: mut prior,
            ..
        }) = old
        {
            markdown::supersede(&mut prior, &path)?;
            if let Some(index) = &mut index {
                markdown::archive_entry(&mut index.markdown, &prior.path, &title);
            }
            if edits.insert(prior.path.clone(), prior).is_some() {
                return Err(Error::Forbidden);
            }
        }
    }
    for (source, scope, skill) in backlinks {
        if !edits.contains_key(&source) {
            let node = catalog.metadata(&source)?.ok_or(Error::Forbidden)?;
            let page = catalog.page(&node, &scope)?;
            source_projects.insert(source.clone(), scope.clone());
            edits.insert(source.clone(), page.doc);
        }
        if source_projects.get(&source) != Some(&scope) {
            return Err(Error::Forbidden);
        }
        let doc = edits.get_mut(&source).ok_or(Error::Forbidden)?;
        markdown::related(&mut doc.markdown, [&skill[..]]);
    }
    if let Some(index) = index {
        edits.insert(INDEX.into(), index);
    }
    Ok(edits.into_values().collect())
}
