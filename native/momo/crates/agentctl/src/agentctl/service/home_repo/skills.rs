//! Read the validated index and compare every body with its indexed blob.
//! Neither tool callers nor Settings supply a filesystem root.
use super::{AgentControl, Authority, Channel, HomeAccess, HomeRepo, eligible};
use serde_json::json;
use std::sync::Arc;

type Documents = Vec<(String, String)>;

impl AgentControl {
    /// Settings inventory on the owning desktop. Agent calls always use
    /// HomeAccess below, including its project and live lane restrictions.
    pub(crate) async fn home_skill_documents(&self) -> Documents {
        let Some(connection) = self.home.connection.get() else {
            return Vec::new();
        };
        let home = &connection.home;
        let Ok((binding, _, access)) = home.agent_binding() else {
            return Vec::new();
        };
        documents(home, &binding, &access, None)
            .await
            .unwrap_or_default()
    }
}

impl HomeAccess {
    pub(crate) async fn home_skill_documents(&self) -> Documents {
        documents(&self.home, &self.binding, &self.access, Some(&self.project))
            .await
            .unwrap_or_default()
    }
}

async fn documents(
    home: &Arc<HomeRepo>,
    binding: &str,
    access: &Authority,
    project: Option<&str>,
) -> Option<Documents> {
    let read = |request| home.request(Channel::Read, request, access.clone(), None);
    let status = read(json!({"op":"status","binding":binding})).await.ok()?;
    let snapshot = &status["snapshot"];
    if !matches!(snapshot["sync"].as_str(), Some("clean" | "pending")) {
        return None;
    }
    let generation = home.agent_revision(binding)?;
    let mut docs = Vec::new();
    let mut offset = 0;
    loop {
        let tree = read(json!({"op":"tree","binding":binding,"prefix":"skills/","offset":offset}))
            .await
            .ok()?;
        let nodes = tree["documents"].as_array()?;
        for node in nodes {
            let Some(name) = node["path"]
                .as_str()?
                .strip_prefix("skills/")
                .and_then(|p| p.strip_suffix("/SKILL.md"))
                .filter(|n| !n.is_empty() && !n.contains('/'))
            else {
                continue;
            };
            if node["status"] != "active"
                || !node["indexError"].is_null()
                || project.is_some_and(|p| !eligible(node, p))
            {
                continue;
            }
            let Ok(doc) =
                read(json!({"op":"document","binding":binding,"path":node["path"]})).await
            else {
                continue;
            };
            if doc["blob"] == node["blob"] && doc["indexError"].is_null() {
                docs.push((name.to_owned(), doc["markdown"].as_str()?.to_owned()));
            }
        }
        if tree["truncated"] != true || nodes.is_empty() {
            break;
        }
        offset += nodes.len();
    }
    (access() && home.agent_revision(binding) == Some(generation)).then_some(docs)
}
