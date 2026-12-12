//! Keep only assignments for selected models and requested roles. Research replies
//! can include an echoed template, prose or code fences around the actual plan.
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};

use super::request::Request;
use crate::fs::order::js_trim;
use crate::json::{utf16_prefix, whole_surrogates};

/// Offset past the balanced object starting here, including braces in quoted strings.
fn object_end(text: &str) -> Option<usize> {
    let mut bytes = text.bytes().enumerate();
    let mut quoted = false;
    let mut depth = 0;
    while let Some((at, byte)) = bytes.next() {
        match byte {
            b'\\' if quoted => {
                bytes.next();
            }
            b'"' => quoted = !quoted,
            b'{' if !quoted => depth += 1,
            b'}' if !quoted => {
                depth -= 1;
                if depth == 0 {
                    return Some(at + 1);
                }
            }
            _ => {}
        }
    }
    None
}

fn candidates(mut text: &str) -> Vec<Value> {
    let mut found = Vec::new();
    while let Some((_, rest)) = text.split_once('{') {
        let start = &text[text.len() - rest.len() - 1..];
        let Some(end) = object_end(start) else {
            break;
        };
        if let Ok(plan) = serde_json::from_str::<Value>(&whole_surrogates(&start[..end]))
            && plan["assignments"].is_array()
        {
            found.push(plan);
            text = &start[end..];
        } else {
            text = rest;
        }
    }
    found
}

struct Selection<'a> {
    roles: HashMap<String, &'a str>,
    models: Vec<(&'a str, String)>,
}

impl Selection<'_> {
    /// Exact, case-folded, without a thinking suffix, or by unambiguous model id.
    fn repair(&self, name: &str) -> Option<&str> {
        let wanted = js_trim(name);
        if let Some((selector, _)) = self.models.iter().find(|(id, _)| *id == wanted) {
            return Some(selector);
        }
        let folded = wanted.to_lowercase();
        let base = folded
            .rsplit_once(':')
            .filter(|(_, level)| !level.is_empty() && level.bytes().all(|c| c.is_ascii_lowercase()))
            .map_or(folded.as_str(), |(base, _)| base);
        if let Some((selector, _)) = self
            .models
            .iter()
            .find(|(_, id)| id == &folded || id == base)
        {
            return Some(selector);
        }
        let id = base.split_once('/').map_or(base, |(_, id)| id);
        let mut hits = self
            .models
            .iter()
            .filter(|(_, name)| name.split_once('/').is_some_and(|(_, part)| part == id));
        let hit = hits.next()?;
        hits.next().is_none().then_some(hit.0)
    }

    fn assignment(&self, entry: &Value, seen: &mut HashSet<String>) -> Result<Value, String> {
        let (Some(role), Some(model), Some(reason)) = (
            entry["role"].as_str(),
            entry["model"].as_str(),
            reason(entry),
        ) else {
            return Err(format!("malformed assignment {entry}"));
        };
        let role = self
            .roles
            .get(&js_trim(role).to_lowercase())
            .ok_or_else(|| format!("unknown role \"{role}\""))?;
        let model = self
            .repair(model)
            .ok_or_else(|| format!("{role}: \"{model}\" is not one of the selected models"))?;
        if !seen.insert((*role).to_owned()) {
            return Err(format!("{role}: duplicate assignment"));
        }
        Ok(json!({"role":role,"model":model,"reason":reason}))
    }

    fn evaluate(&self, raw: &Value) -> Result<Value, Vec<String>> {
        let mut seen = HashSet::new();
        let mut assignments = Vec::new();
        let mut dropped = Vec::new();
        for entry in raw["assignments"].as_array().expect("candidate") {
            match self.assignment(entry, &mut seen) {
                Ok(entry) => assignments.push(entry),
                Err(error) => dropped.push(error),
            }
        }
        let advisor = &raw["advisor"];
        let advisor = match (advisor["enable"].as_bool(), reason(advisor)) {
            (Some(enable), Some(reason)) => json!({"enable":enable,"reason":reason}),
            _ => {
                dropped.push("advisor decision missing or malformed".into());
                json!({"enable":seen.contains("advisor"),"reason":""})
            }
        };
        if assignments.is_empty() {
            return Err(dropped);
        }
        let sources: Vec<_> = raw["sources"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(source)
            .collect();
        let mut plan = json!({"assignments":assignments,"advisor":advisor,"sources":sources});
        if let Some(notes) = raw["notes"].as_str().map(js_trim).filter(|s| !s.is_empty()) {
            plan["notes"] = json!(notes);
        }
        Ok(json!({"success":true,"plan":plan,"dropped":dropped}))
    }
}

fn reason(entry: &Value) -> Option<&str> {
    entry
        .get("reason")
        .map_or(Some(""), |r| r.as_str().map(js_trim))
}

fn source(entry: &Value) -> Option<Value> {
    let title = js_trim(entry["title"].as_str()?);
    let url = entry["url"].as_str()?;
    let (scheme, _) = url.split_once("://")?;
    if !scheme.eq_ignore_ascii_case("http") && !scheme.eq_ignore_ascii_case("https") {
        return None;
    }
    url::Url::parse(url).ok()?;
    Some(json!({"title":if title.is_empty() {url} else {title},"url":url}))
}

pub(super) fn finish(request: &Request, reply: &str) -> Value {
    let selection = Selection {
        roles: request
            .roles
            .iter()
            .map(|r| (r.id.to_lowercase(), r.id.as_str()))
            .collect(),
        models: request
            .models
            .iter()
            .map(|m| (m.selector.as_str(), m.selector.to_lowercase()))
            .collect(),
    };
    let mut last = None;
    for raw in candidates(reply).iter().rev() {
        match selection.evaluate(raw) {
            Ok(result) => return result,
            Err(reasons) => {
                last.get_or_insert(reasons);
            }
        }
    }
    let error = match last {
        Some(reasons) => {
            let mut text = "The research reply proposed no valid assignment".to_owned();
            if !reasons.is_empty() {
                text.push_str(&format!(": {}", reasons.join("; ")));
            }
            text
        }
        None => "The research reply contained no plan JSON object".to_owned(),
    };
    json!({"success":false,"code":"model_setup_no_plan","error":format!("[model_setup_no_plan] {error}"),"reply":utf16_prefix(reply,4000)})
}
