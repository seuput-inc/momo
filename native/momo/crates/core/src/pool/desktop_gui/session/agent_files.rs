//! The current spawn supplies both roots and validates every definition before the native writer runs.
use super::{Fault, R, Session, Value, json, probe};
use crate::pool::desktop_launch;
use std::path::Path;

fn entry(dirs: &Value, file: &Value) -> R<Value> {
    let path = file
        .as_str()
        .map(Path::new)
        .filter(|p| p.is_absolute())
        .ok_or_else(|| Fault::new("path_outside", "Invalid definition path"))?;
    Ok(json!({"file":file,"parent":path.parent(),"project":dirs["project"],"user":dirs["user"]}))
}

async fn write(
    s: &Session<'_>,
    dir: &Path,
    name: &str,
    content: &str,
    previous: Option<Value>,
    install: bool,
) -> R<Value> {
    let name = name.trim();
    if name.is_empty()
        || name.len() > 64
        || !name.as_bytes()[0].is_ascii_alphanumeric()
        || !name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_.-".contains(&b))
        || matches!(name.to_ascii_lowercase().as_str(), "main" | "sub")
    {
        return Err(Fault::new("invalid_name", "Invalid agent name"));
    }
    if content.len() > 512 * 1024 {
        return Err(Fault::new("invalid_content", "Definition too large"));
    }
    let file = format!("{name}.md");
    let source = dir.join(&file);
    let parsed = s
        .ask(
            "validate_agent_definition",
            json!({"content":content,"source":source}),
        )
        .await
        .map_err(|e| Fault::new("invalid_content", e.message))?;
    if parsed["fields"]["name"] != name {
        return Err(Fault::new(
            "invalid_content",
            "The frontmatter name does not match the file name",
        ));
    }
    desktop_launch::request(
        "fs.agentFile",
        json!({"op":if install{"install"}else{"write"},"dir":dir,"name":file,"previous":previous}),
        Some(content.as_bytes().to_vec()),
    )
    .await?;
    Ok(json!({"filePath":source}))
}

/// `read_agent_file`: the text with stock's reading of it, or why stock refuses it. A definition stock refuses still
/// opens, so the person can repair it.
fn read_answer(mut file: Value, parsed: R<Value>) -> Value {
    match parsed {
        Ok(parsed) => file["parsed"] = parsed,
        Err(refused) => file["parseError"] = json!(refused.message),
    }
    file
}

pub(super) async fn dispatch(s: &Session<'_>, kind: &str, c: &Value) -> R<Value> {
    let info = s.ask("get_agent_authoring", json!({})).await?;
    let dirs = &info["dirs"];
    if matches!(kind, "read_agent_file" | "delete_agent_file") {
        let mut p = entry(dirs, &c["filePath"])?;
        let read = kind == "read_agent_file";
        p["op"] = json!(if read { "locate" } else { "delete" });
        let at = probe("fs.agentFile", p).await?;
        if !read {
            return Ok(json!({"deleted":c["filePath"]}));
        }
        let file = at["file"]
            .as_str()
            .ok_or_else(|| Fault::internal("Missing file"))?;
        if !tokio::fs::symlink_metadata(file)
            .await
            .map_err(Fault::io)?
            .is_file()
        {
            return Err(Fault::new(
                "invalid_content",
                "Not a regular definition file",
            ));
        }
        let content = tokio::fs::read_to_string(file).await.map_err(Fault::io)?;
        let parsed = s
            .ask(
                "validate_agent_definition",
                json!({"content":content,"source":file}),
            )
            .await;
        return Ok(read_answer(
            json!({"filePath":file,"scope":at["scope"],"content":content}),
            parsed,
        ));
    }
    let scope = c["scope"]
        .as_str()
        .filter(|v| matches!(*v, "project" | "user"))
        .ok_or_else(|| Fault::new("invalid_scope", "Expected user or project"))?;
    let dir = dirs[scope]
        .as_str()
        .map(Path::new)
        .filter(|p| p.is_absolute())
        .ok_or_else(|| Fault::new("path_outside", "No agent directory"))?;
    if kind == "write_agent_file" {
        let previous = c
            .get("replacePath")
            .filter(|v| !v.is_null())
            .map(|v| entry(dirs, v))
            .transpose()?;
        return write(
            s,
            dir,
            c["name"].as_str().unwrap_or_default(),
            c["content"]
                .as_str()
                .ok_or_else(|| Fault::new("invalid_content", "Missing definition"))?,
            previous,
            false,
        )
        .await;
    }
    let templates: Vec<Value> = serde_json::from_str(include_str!(
        "../../../../../../../../src/shared/native-agent-templates.json"
    ))
    .map_err(Fault::internal)?;
    probe("fs.agentFile", json!({"op":"prepare","dir":dir})).await?;
    let mut installed = Vec::new();
    let mut skipped = Vec::new();
    for row in &templates {
        if c["names"]
            .as_array()
            .is_some_and(|v| !v.contains(&row["name"]))
        {
            continue;
        }
        let name = row["name"].as_str().unwrap_or_default();
        match write(
            s,
            dir,
            name,
            row["content"].as_str().unwrap_or_default(),
            None,
            true,
        )
        .await
        {
            Ok(_) => installed.push(name),
            Err(e) if e.code == "exists" => skipped.push(name),
            Err(e) => return Err(e),
        }
    }
    Ok(json!({"dir":dir,"installed":installed,"skipped":skipped}))
}

#[cfg(test)]
#[test]
fn a_read_definition_carries_stocks_reading_or_its_refusal() {
    let file = json!({"filePath":"/a/reviewer.md","scope":"user","content":"---"});
    let parsed = json!({"fields":{"name":"reviewer"},"body":"Review."});
    assert_eq!(
        read_answer(file.clone(), Ok(parsed.clone())),
        json!({"filePath":"/a/reviewer.md","scope":"user","content":"---","parsed":parsed})
    );
    assert_eq!(
        read_answer(file, Err(Fault::new("invalid", "No description"))),
        json!({"filePath":"/a/reviewer.md","scope":"user","content":"---","parseError":"No description"})
    );
}
