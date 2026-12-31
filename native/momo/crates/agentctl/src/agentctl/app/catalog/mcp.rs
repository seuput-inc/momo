//! Settings and approved app actions resolve the same bundled presets on the host.
//! Only a person may enter a token. An agent can request the host's GITHUB_TOKEN reference.
use super::*;
use std::sync::LazyLock;

static PRESETS: LazyLock<Vec<Value>> =
    LazyLock::new(|| serde_json::from_str(include_str!("mcp.json")).expect("bundled MCP presets"));

fn preset(id: &str) -> Option<&'static Value> {
    PRESETS.iter().find(|entry| entry["id"] == id)
}

pub fn resolve(id: &str, input: Option<&str>) -> Result<Value, Fault> {
    let entry = preset(id).ok_or_else(|| refusal("Unknown MCP preset."))?;
    let mut config = if entry["url"].is_string() {
        json!({"transport":"http","url":entry["url"]})
    } else {
        json!({"transport":"stdio","command":entry["command"],"args":entry["args"]})
    };
    match entry["input"].as_str() {
        Some("directory") => {
            let path = input
                .filter(|s| {
                    std::path::Path::new(s).is_absolute() && !s.contains(['\0', '\r', '\n'])
                })
                .ok_or_else(|| refusal("Filesystem requires an absolute folder path."))?;
            config["args"].as_array_mut().unwrap().push(json!(path));
        }
        Some("token") => {
            let token = input.unwrap_or("${GITHUB_TOKEN}");
            if token.is_empty() || token.chars().any(char::is_whitespace) {
                return Err(refusal("Invalid access token."));
            }
            config["headers"] = json!({"Authorization":format!("Bearer {token}")});
        }
        _ => {}
    }
    Ok(config)
}

pub(super) fn catalog<P: AppPorts>() -> Action<P> {
    action(
        "extensions.mcp_catalog",
        "extensions",
        "Search MCP presets by name or category (dev, docs, team, data, web).",
        json!({"type":"object","properties":{"query":{"type":"string","maxLength":100},"category":{"type":"string","enum":["dev","docs","team","data","web"]}},"additionalProperties":false}),
        Tier::Read,
        |_, args| {
            Box::pin(async move {
                let query = str_arg(&args, "query").unwrap_or("").trim().to_lowercase();
                let category = str_arg(&args, "category");
                let rows: Vec<_> = PRESETS
                    .iter()
                    .filter(|p| {
                        category.is_none_or(|cat| p["category"] == cat)
                            && ["title", "id", "category"]
                                .iter()
                                .any(|k| p[k].as_str().unwrap().to_lowercase().contains(&query))
                    })
                    .collect();
                Ok(ActionResult::text(json!(rows).to_string()))
            })
        },
    )
}

fn agent_preset(args: &Args) -> Result<Value, Fault> {
    let id = arg(args, "id");
    let directory = str_arg(args, "directory").filter(|_| id == "filesystem");
    resolve(&id, directory)
}

// Never serialize the configuration or credential headers into a tool result.
pub(super) fn target(name: &str, scope: &str, transport: &Value) -> Value {
    json!({"kind":"mcp","name":name,"scope":scope,"transport":transport})
}

pub(super) fn oauth(name: &str) -> Value {
    json!({"kind":"oauth","name":name})
}

pub(in crate::agentctl::app) fn approval(
    action: &str,
    args: &Args,
) -> Result<Option<Value>, Fault> {
    Ok(Some(match action {
        "extensions.install_mcp" => target(
            &arg(args, "name"),
            str_arg(args, "scope").unwrap_or("user"),
            &args["transport"],
        ),
        "extensions.mcp_install_preset" => {
            target(&arg(args, "id"), "user", &agent_preset(args)?["transport"])
        }
        "extensions.mcp_sign_in" => oauth(&arg(args, "name")),
        _ => return Ok(None),
    }))
}

pub(super) fn receipt(mut card: Value, status: &str) -> Value {
    card["status"] = json!(status);
    json!({"momoInstall":card})
}

pub(super) fn install<P: AppPorts>() -> Action<P> {
    let schema = json!({
        "type":"object",
        "properties":{
            "id":{"type":"string","minLength":1,"maxLength":80},
            "directory":{"type":"string","minLength":1,"maxLength":1000}
        },
        "required":["id"],"additionalProperties":false
    });
    action(
        "extensions.mcp_install_preset",
        "extensions",
        "Install an extensions.mcp_catalog preset for all projects. Filesystem requires directory. GitHub uses the host GITHUB_TOKEN variable. Never supply secrets.",
        schema,
        Tier::Sensitive,
        |ctx, args| Box::pin(async move {
            install_mcp(ctx, arg(&args, "id"), agent_preset(&args)?, "user").await
        }),
    )
    .manage(Manage::Always {
        reason: "a preset starts a program or contacts a service",
        when: None,
    })
    .describe(|args| {
        let id = arg(args, "id");
        match agent_preset(args) {
            Ok(mut config) => {
                config["name"] = json!(id);
                let mut description = describe_extensions_install_mcp(config.as_object().unwrap());
                if config["headers"]["Authorization"].is_string() {
                    description.push_str(" using this computer's GITHUB_TOKEN");
                }
                description
            }
            Err(_) => format!("Invalid MCP preset {id}"),
        }
    })
}

pub(super) fn manage<P: AppPorts>() -> Action<P> {
    let schema = json!({
        "type":"object",
        "properties":{
            "name":{"type":"string","minLength":1,"maxLength":100},
            "action":{"type":"string","enum":["test","enable","disable","remove"]},
            "scope":{"type":"string","enum":["user","project"]}
        },
        "required":["name","action"],"additionalProperties":false
    });
    action(
        "extensions.mcp_manage",
        "extensions",
        "Test, enable, disable or remove an installed MCP server. Removal requires its scope.",
        schema,
        Tier::Sensitive,
        |ctx, args| Box::pin(run(ctx, args)),
    )
    .manage(Manage::Always {
        reason: "testing may start a program and changes affect other sessions",
        when: None,
    })
    .describe(|args| {
        let action = arg(args, "action");
        let name = arg(args, "name");
        let scope = str_arg(args, "scope").unwrap_or("");
        format!("{action} MCP server {name} {scope}")
            .trim_end()
            .to_owned()
    })
}

async fn run<P: AppPorts>(ctx: Ctx<P>, args: Args) -> Done {
    let name = arg(&args, "name");
    let action = arg(&args, "action");
    if action == "test" {
        let result = ctx
            .rpc(json!({"type":"mcp_test","name":name}), None)
            .await?;
        if result["ok"] != true {
            return Err(refusal("Connection failed. Check the server in Settings."));
        }
        return Ok(ActionResult::text(format!(
            "{name} connected. Tools: {}",
            result["toolNames"]
        )));
    }
    let mut command = json!({"type":"mcp_action","name":name,"action":action});
    if action == "remove" {
        command["scope"] = json!(
            str_arg(&args, "scope").ok_or_else(|| refusal("Specify user or project scope."))?
        );
    }
    ctx.rpc(command, None).await?;
    Ok(ActionResult::changed(
        format!("MCP {action} succeeded for {name}. {MCP_LIVE_NOTE}"),
        "MCP server",
        "MCP 서버",
        name,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn mcp_presets_resolve_only_known_targets_and_keep_secrets_out_of_agent_inputs() {
        let mut names = HashSet::new();
        for p in PRESETS.iter() {
            let id = p["id"].as_str().unwrap();
            assert!(names.insert(id));
            let folder = std::env::current_dir().unwrap();
            let config = resolve(id, folder.to_str().filter(|_| id == "filesystem")).unwrap();
            assert!(config["command"].is_string() ^ config["url"].is_string());
        }
        assert!((12..=16).contains(&names.len()));
        assert_eq!(
            resolve("github", None).unwrap()["headers"]["Authorization"],
            "Bearer ${GITHUB_TOKEN}"
        );
        assert!(resolve("github", Some("bad\nvalue")).is_err());
        assert!(resolve("filesystem", Some("--help")).is_err());
        assert!(resolve("unknown", None).is_err());
    }
}
