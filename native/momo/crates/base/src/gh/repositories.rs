//! Account-bound GitHub repository operations independent of an active tab.
//! The Center supplies the same GitHub host, quota guard, runner and error
//! scrubbing as the repository picker. Keep its general visibility choices
//! separate from the private-only consumer.
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::center::{Center, github_repo, github_repo_name};
use super::{Tools, auth};
use crate::server::{Fault, Scope};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Repository {
    pub id: String,
    pub repository: String,
    pub branch: String,
    pub private: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Identity {
    pub account: String,
    #[serde(flatten)]
    pub repo: Repository,
}

pub fn valid_name(full: &str) -> bool {
    github_repo(full)
        && full.split_once('/').is_some_and(|(_, name)| {
            !matches!(name, "." | "..")
                && !name.starts_with('-')
                && !name.to_ascii_lowercase().ends_with(".git")
        })
}

fn denied() -> Fault {
    Fault::new(
        "forbidden",
        "A writable private GitHub repository is required",
    )
}

fn id(value: &Value) -> Result<String, Fault> {
    value["id"]
        .as_u64()
        .filter(|id| *id != 0)
        .map(|id| id.to_string())
        .ok_or_else(denied)
}

/// Do not infer privacy from the URL, the request that created a repository,
/// or membership in an organization. Internal repositories are shared too.
fn writable_private(value: &Value) -> Result<Repository, Fault> {
    let full = value["full_name"]
        .as_str()
        .filter(|s| valid_name(s))
        .ok_or_else(denied)?;
    if value["private"] != true
        || value["visibility"] != "private"
        || value["permissions"]["push"] != true
        || value["archived"] != false
        || value["disabled"] != false
    {
        return Err(denied());
    }
    Ok(Repository {
        id: id(value)?,
        repository: full.to_owned(),
        branch: value["default_branch"]
            .as_str()
            .filter(|s| !s.is_empty())
            .ok_or_else(denied)?
            .to_owned(),
        private: true,
    })
}

async fn get(center: &Center<'_>, endpoint: &str) -> Result<Value, Fault> {
    let data = center.api(&[endpoint]).await?;
    serde_json::from_str(&data).map_err(|_| denied())
}

async fn inspect(center: &Center<'_>, name: &str, create: bool) -> Result<Identity, Fault> {
    let user = get(center, "user").await?;
    let account = id(&user)?;
    let full = if create && github_repo_name(name) {
        format!("{}/{}", user["login"].as_str().ok_or_else(denied)?, name)
    } else {
        name.to_owned()
    };
    if !valid_name(&full) {
        return Err(denied());
    }
    if create {
        center.create(&full, "private", "").await?;
    }
    let repo = writable_private(&get(center, &format!("repos/{full}")).await?)?;
    if !repo.repository.eq_ignore_ascii_case(&full) {
        return Err(denied());
    }
    Ok(Identity { account, repo })
}

/// Fresh account and stable numeric ID on every call, including after create.
/// No GitHub token or clone URL passes through the renderer.
pub async fn private(
    name: &str,
    create: bool,
    background: bool,
    scope: Scope,
) -> Result<Identity, Fault> {
    let tools = Tools::desktop(scope, background).await;
    tools.gh.require()?;
    let home = auth::natives::home();
    let query = Center::github(&tools, &home);
    tools.gh.answer(inspect(&query, name, create).await)
}

pub async fn list(page: u32, scope: Scope) -> Result<(Vec<Repository>, bool), Fault> {
    if page == 0 {
        return Err(denied());
    }
    let tools = Tools::desktop(scope, false).await;
    tools.gh.require()?;
    let home = auth::natives::home();
    let query = Center::github(&tools, &home);
    let url = format!("user/repos?visibility=private&sort=updated&per_page=100&page={page}");
    let values = tools.gh.answer(get(&query, &url).await)?;
    let rows = values.as_array().ok_or_else(denied)?;
    Ok((
        rows.iter()
            .filter_map(|v| writable_private(v).ok())
            .collect(),
        rows.len() == 100,
    ))
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[cfg(unix)]
    #[tokio::test]
    async fn create_forces_private_then_checks_the_actual_server_response() {
        use crate::gh::Runners;
        let dir = tempfile::tempdir().unwrap();
        let cwd = dir.path().to_str().unwrap();
        crate::test_script::write_script(
            dir.path(),
            "gh",
            r#"#!/bin/sh
set -eu
[ "$GH_HOST" = github.com ]
echo "$*" >> calls
case "$*" in
  'api --hostname github.com user')
    echo '{"login":"sample","id":7}' ;;
  'repo create sample/home --private')
    echo 'https://github.com/sample/home' ;;
  'api --hostname github.com repos/sample/home')
    if [ -e public ]; then
      echo '{"id":42,"full_name":"sample/home","private":false,"visibility":"public","permissions":{"push":true},"default_branch":"main","archived":false,"disabled":false}'
    else
      echo '{"id":42,"full_name":"sample/home","private":true,"visibility":"private","permissions":{"push":true},"default_branch":"main","archived":false,"disabled":false}'
    fi ;;
  *) exit 1 ;;
esac
"#,
        );
        let mut gh = crate::git::run::test_support::runner();
        gh.bin = dir.path().join("gh").display().to_string();
        gh.args.clear();
        gh.env.clear();
        gh.env.insert("HOME".into(), cwd.into());
        let tools = Tools::new(
            Runners {
                gh: Some(gh),
                git: None,
                glab: None,
                background: false,
            },
            Scope::detached(),
        )
        .await;
        let center = Center::github(&tools, cwd);
        let identity = inspect(&center, "home", true).await.unwrap();
        assert_eq!(identity.account, "7");
        assert_eq!(identity.repo.id, "42");
        assert_eq!(
            std::fs::read_to_string(dir.path().join("calls")).unwrap(),
            "api --hostname github.com user\nrepo create sample/home --private\napi --hostname github.com repos/sample/home\n"
        );
        std::fs::write(dir.path().join("public"), []).unwrap();
        for create in [false, true] {
            assert_eq!(
                inspect(&center, "sample/home", create)
                    .await
                    .unwrap_err()
                    .code,
                "forbidden"
            );
        }
    }

    #[test]
    fn only_an_explicitly_private_active_writable_repository_is_accepted() {
        let row = json!({"full_name":"sample/notes", "private":true, "visibility":"private",
            "archived":false,"disabled":false,
            "default_branch":"main","permissions":{"push":true},"id":42});
        assert_eq!(writable_private(&row).unwrap().id, "42");
        for (key, value) in [
            ("private", json!(false)),
            ("private", json!("true")),
            ("visibility", json!("internal")),
            ("visibility", json!("public")),
            ("permissions", json!({"pull":true})),
            ("permissions", json!({"push":"true"})),
            ("id", Value::Null),
            ("archived", json!(true)),
            ("disabled", json!(true)),
            ("archived", json!("false")),
            ("disabled", json!("false")),
        ] {
            let mut bad = row.clone();
            bad[key] = value;
            assert_eq!(writable_private(&bad).unwrap_err().code, "forbidden");
        }
        for key in ["archived", "disabled"] {
            let mut missing = row.clone();
            missing.as_object_mut().unwrap().remove(key);
            assert_eq!(writable_private(&missing).unwrap_err().code, "forbidden");
        }
    }

    #[test]
    fn only_explicit_names_can_reach_github() {
        for bad in [
            "--public",
            "host/user/foo",
            "owner/..",
            "/other",
            "org/-f",
            "owner/repo?query",
            "owner/test.git",
            "org/.",
            "git@host:a/b",
        ] {
            assert!(!valid_name(bad), "{bad}");
        }
        assert!(valid_name("o-1/Hello_world.v2"));
    }
}
