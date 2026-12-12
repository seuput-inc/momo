//! Local page commands use the same store as the hub and the tombstone writer.
//! The renderer parses link previews with sessionLink in shared/session-links.ts.
use crate::agentctl::service::js;
use crate::prefs::session_links;
use crate::server::Fault;
use serde_json::{Value, json};
use std::path::Path;
use url::Url;

fn link(raw: &str) -> Option<Value> {
    let url = Url::parse(js::trim(raw)).ok()?;
    if url.scheme() != "https"
        || !url.has_host()
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return None;
    }
    let mut result = json!({"url":url.as_str(),"kind":"url"});
    let mut segments = url.path_segments()?;
    if let (Some(owner), Some(repo), Some(kind @ ("pull" | "issues")), Some(number)) = (
        segments.next(),
        segments.next(),
        segments.next(),
        segments.next(),
    ) && !owner.is_empty()
        && owner
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-')
        && !repo.is_empty()
        && repo
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
        && !number.is_empty()
        && number.bytes().all(|b| b.is_ascii_digit())
    {
        result["kind"] = json!(if kind == "pull" { "pr" } else { "issue" });
        result["repo"] = json!(format!("{owner}/{repo}"));
        result["number"] = json!(number.parse::<f64>().ok()?);
    }
    Some(result)
}

/// Command shape and maximum lengths are checked at the page boundary before routing.
pub(super) fn local(dir: &Path, command: &Value) -> Result<Value, Fault> {
    let file = dir.join("session-links.json");
    let file = file.to_string_lossy();
    let path = command["sessionPath"].as_str();
    if command["type"] == "session_links" {
        return session_links::list(&file, path);
    }
    let path = path.ok_or_else(|| Fault::new("invalid_params", "Missing session path"))?;
    let raw = command["url"].as_str().unwrap_or_default();
    let parsed = link(raw);
    if command["type"] == "session_link_add" {
        let link = parsed.ok_or_else(|| Fault::new("invalid_link", format!(
            "Not a link a session keeps: \"{}\". Give an https URL (a pull request, an issue or any page).",
            js::slice16(raw, 0, 200)
        )))?;
        session_links::add(&file, path, link)
    } else {
        let url = parsed
            .as_ref()
            .and_then(|v| v["url"].as_str())
            .unwrap_or_else(|| js::trim(raw));
        session_links::remove(&file, path, url)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shares_the_session_link_url_and_github_item_rules() {
        for refused in [
            "http://example.org",
            "javascript:void(0)",
            "https://user@example.org",
            "file:///a",
        ] {
            assert!(link(refused).is_none());
        }
        for (path, kind) in [("pull/23/files", "pr"), ("issues/023", "issue")] {
            let raw = format!("https://EXAMPLE.org:443/a-b/c.d_/{path}?q=yes#fragment");
            let parsed = link(&format!(" {raw} ")).unwrap();
            assert_eq!(parsed["url"], raw.replace("EXAMPLE.org:443", "example.org"));
            assert_eq!(parsed["kind"], kind);
            assert_eq!(parsed["repo"], "a-b/c.d_");
            assert_eq!(parsed["number"].as_f64(), Some(23.));
        }
        assert_eq!(
            link("https://example.org").unwrap(),
            json!({"url":"https://example.org/","kind":"url"})
        );
        assert_eq!(
            link("https://example.org/a_b/c/issues/4").unwrap()["kind"],
            "url"
        );
    }
}
