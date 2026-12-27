//! Turn verified inbox proposals into one set of optimistic Markdown edits.
//! The service owns the files, graph preflight, journal and publication.
mod assist;
mod markdown;
#[cfg(test)]
mod tests;

use std::{collections::BTreeMap, sync::Arc};

pub(super) use assist::advise;
pub(super) use markdown::contains_solution;

use momo_base::sha256_hex;
use momo_services::{
    care::curate::{CuratePage, candidate_pairs, code_verdict, terms_of},
    home_repo::{
        Authority, Channel, Error, HomeRepo, Result,
        curator::{DocumentEdit, Kind, Proposal, Submission},
    },
    upkeep::{
        distill::{DistillKind, KnownPage, proposal_path},
        supersede::page_to_replace,
    },
};
use serde_json::{Value, json};

const INDEX: &str = "index.md";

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
    let mut projects = applies_to.iter().filter(|scope| {
        scope
            .get(..8)
            .is_some_and(|prefix| prefix.eq_ignore_ascii_case("project/"))
    });
    let name = projects
        .next()
        .and_then(|scope| scope.strip_prefix("project/"))
        .filter(|s| !s.is_empty() && s.trim() == *s)
        .ok_or(Error::Forbidden)?;
    if projects.next().is_some() {
        return Err(Error::Forbidden);
    }
    Ok(name)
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

fn normalized(mut p: Proposal) -> Proposal {
    sorted(&mut p.applies_to);
    sorted(&mut p.suggested_links);
    sorted(&mut p.evidence);
    if p.kind == Kind::Correction && decisions(&p).next().is_none() {
        p.kind = Kind::Lesson;
    }
    p.title = markdown::one_line(&p.title);
    p.problem = markdown::one_line(&p.problem);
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

/// Similarity finds candidates, never permission to change a decision. Two
/// fixes must also agree on the full solution, scope and replacement target.
fn merge(submissions: &[Submission]) -> Result<Vec<Proposal>> {
    let mut proposals = Vec::new();
    let mut pages = Vec::new();
    for submission in submissions {
        submission.key()?;
        let p = normalized(submission.proposal.clone());
        pages.push(CuratePage {
            project: project(&p.applies_to)?.into(),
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
                && p.resolution == other.resolution
                && p.applies_to == other.applies_to
                && (!matches!(p.kind, Kind::Decision | Kind::Correction)
                    || decisions(&p).eq(decisions(other)))
                && (p.problem == other.problem
                    || candidates.iter().any(|pair| {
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

/// No model-provided file name. The suffix keeps two projects, solutions
/// or generations with the same title distinct, while new citations merge.
fn destination(p: &Proposal, replaces: Option<&str>) -> Result<String> {
    let folder = match p.kind {
        Kind::Correction if replaces.is_some() => "decisions",
        Kind::Correction | Kind::Lesson => "lessons",
        Kind::Decision => "decisions",
        Kind::Playbook => "playbooks",
        Kind::Skill => "skills",
        Kind::Reference => "references",
    };
    // Stable even if another attempt gives the same failure a new title.
    let name = proposal_path(DistillKind::Decision, &p.problem);
    let slug = name
        .trim_start_matches("decisions/")
        .trim_end_matches(".md");
    let canonical = serde_json::to_vec(&(&p.applies_to, &p.problem, &p.resolution, replaces))
        .map_err(|_| Error::Forbidden)?;
    let digest = sha256_hex(&canonical);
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
}

impl<F: Fn(Value) -> Result<Value>> Catalog<F> {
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
        if project(&scopes)? != scope {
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
            return self.page(&node, project(&p.applies_to)?);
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
        merge(proposals)?
            .into_iter()
            .map(|proposal| {
                Ok(Draft {
                    previous: self.predecessor(&proposal, project(&proposal.applies_to)?)?,
                    proposal,
                    extend: None,
                    overview: String::new(),
                    variants: Vec::new(),
                })
            })
            .collect()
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
    for Draft {
        proposal: p,
        previous: mut old,
        extend,
        overview,
        variants,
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
        markdown::enrich(&mut doc, &p)?;
        for variant in variants {
            markdown::append_case(&mut doc, &variant, "");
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
    if let Some(index) = index {
        edits.insert(INDEX.into(), index);
    }
    Ok(edits.into_values().collect())
}
