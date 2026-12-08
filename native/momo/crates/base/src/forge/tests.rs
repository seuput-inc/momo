use super::*;

const GITEA_TOKEN: &str = "gitea-secret-0123456789";
const BITBUCKET_TOKEN: &str = "bitbucket-secret-0123456789";
const AZURE_TOKEN: &str = "azure-secret-0123456789";
const GITHUB_TOKEN: &str = "ghp_github-secret-0123456789";

fn env() -> Env {
    Env::from_pairs(&[
        ("MOMO_GITEA_URL", "https://git.example.com:3000/"),
        ("MOMO_GITEA_TOKEN", GITEA_TOKEN),
        ("MOMO_BITBUCKET_TOKEN", BITBUCKET_TOKEN),
        ("MOMO_AZURE_DEVOPS_TOKEN", AZURE_TOKEN),
        ("GH_TOKEN", GITHUB_TOKEN),
        ("GITHUB_TOKEN", GITHUB_TOKEN),
    ])
}

fn known(url: &str, env: &Env) -> Remote {
    match classify(url, env) {
        Place::Known(remote) => remote,
        other => panic!("{url}: {other:?}"),
    }
}

#[test]
fn reads_each_host_from_its_remote_in_every_spelling() {
    let env = env();
    for url in [
        "https://github.com/o/r.git",
        "git@github.com:o/r.git",
        "ssh://git@ssh.github.com:443/o/r.git",
        "https://acme.ghe.com/o/r",
    ] {
        assert_eq!(classify(url, &env), Place::Github, "{url}");
    }
    let bitbucket = Remote::Bitbucket {
        workspace: "team".into(),
        slug: "app".into(),
    };
    for url in [
        "https://user@bitbucket.org/team/app.git",
        "git@bitbucket.org:team/app.git",
        "ssh://git@altssh.bitbucket.org:443/team/app",
    ] {
        assert_eq!(known(url, &env), bitbucket, "{url}");
    }
    let cloud = Remote::Azure {
        host: "dev.azure.com".into(),
        api: "https://dev.azure.com/org/My%20Project".into(),
        web: "https://dev.azure.com/org/My%20Project/_git/app".into(),
        project: "My Project".into(),
        repository: "app".into(),
        cloud: true,
    };
    assert_eq!(
        known("https://org@dev.azure.com/org/My%20Project/_git/app", &env),
        cloud
    );
    assert_eq!(
        known("git@ssh.dev.azure.com:v3/org/My%20Project/app", &env),
        cloud
    );
    match known(
        "https://acme.visualstudio.com/DefaultCollection/proj/_git/app",
        &env,
    ) {
        Remote::Azure {
            host, api, cloud, ..
        } => {
            assert_eq!(host, "acme.visualstudio.com");
            assert_eq!(api, "https://acme.visualstudio.com/DefaultCollection/proj");
            assert!(cloud);
        }
        other => panic!("{other:?}"),
    }
    match known("https://tfs.corp.example/tfs/Coll/proj/_git/app", &env) {
        Remote::Azure { cloud, api, .. } => {
            assert!(!cloud);
            assert_eq!(api, "https://tfs.corp.example/tfs/Coll/proj");
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(
        known("git@gitlab.com:group/sub/app.git", &env),
        Remote::Gitlab {
            host: "gitlab.com".into(),
            path: "group/sub/app".into()
        }
    );
    let with_host = Env::from_pairs(&[("GITLAB_HOST", "gitlab.corp.example")]);
    assert!(matches!(
        known("https://gitlab.corp.example/a/b.git", &with_host),
        Remote::Gitlab { .. }
    ));
    match known("git@codeberg.org:owner/repo.git", &env) {
        Remote::Gitea {
            web, owner, repo, ..
        } => {
            assert_eq!(
                (web.as_str(), owner.as_str(), repo.as_str()),
                ("https://codeberg.org", "owner", "repo")
            );
        }
        other => panic!("{other:?}"),
    }
    // A configured self-hosted server names its own web address, port included, for an SSH remote too.
    match known("ssh://git@git.example.com:2222/owner/repo.git", &env) {
        Remote::Gitea { web, .. } => assert_eq!(web, "https://git.example.com:3000"),
        other => panic!("{other:?}"),
    }
    match classify("https://git.unknown.example/group/repo.git", &env) {
        Place::Unknown {
            gitea: Some(Remote::Gitea { web, .. }),
            gitlab: Some(_),
        } => {
            assert_eq!(web, "https://git.unknown.example");
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_malformed_remote_is_nobody_s_and_never_panics() {
    let env = env();
    for url in [
        "",
        "   ",
        "not a url",
        "https://",
        "https:///o/r",
        "git@bitbucket.org:",
        "git@bitbucket.org:only",
        "file:///srv/repo.git",
        "/srv/repo.git",
        "C:\\repos\\app",
        "C:/repos/app",
        "ftp://host/o/r",
        "https://bitbucket.org/a/b/c/d",
        "https://dev.azure.com/_git/app",
        "https://host/o%2Fx/r",
        "https://host/o/..",
        "ssh.dev.azure.com:v2/org/p/r",
        "https://bad host/o/r",
        "https://h\u{0}st/o/r",
    ] {
        assert!(
            matches!(classify(url, &env), Place::Github),
            "{url:?}: {:?}",
            classify(url, &env)
        );
    }
}

#[test]
fn a_sign_in_goes_to_its_own_host_only() {
    let env = env();
    let codeberg = known("https://codeberg.org/o/r", &env);
    // The token is the configured server's, not codeberg's.
    assert!(credential(&codeberg, &env).is_none());
    let unconfigured = Env::from_pairs(&[("MOMO_GITEA_TOKEN", GITEA_TOKEN)]);
    let bound = credential(&codeberg, &unconfigured).unwrap();
    assert!(bound.allows("https://codeberg.org/api/v1/version"));
    assert!(
        !bound.allows("http://codeberg.org/api/v1/version"),
        "never in the clear"
    );
    assert!(!bound.allows("https://codeberg.org.evil.example/api/v1"));
    if let Place::Unknown {
        gitea: Some(unknown),
        ..
    } = classify("https://git.unknown.example/o/r", &env)
    {
        assert!(
            credential(&unknown, &env).is_none(),
            "a token never goes to a host only a remote names"
        );
    } else {
        panic!("unknown host");
    }
    let server = known("git@git.example.com:o/r.git", &env);
    let bound = credential(&server, &env).unwrap();
    assert!(bound.allows("https://git.example.com:3000/api/v1/repos/o/r"));
    assert!(!bound.allows("https://git.example.com/api/v1/repos/o/r"));

    let bitbucket = credential(&known("git@bitbucket.org:t/a.git", &env), &env).unwrap();
    assert!(bitbucket.allows("https://api.bitbucket.org/2.0/repositories/t/a"));
    assert!(!bitbucket.allows("https://bitbucket.org/t/a"));
    assert_eq!(bitbucket.header, format!("Bearer {BITBUCKET_TOKEN}"));
    let basic_env = Env::from_pairs(&[
        ("MOMO_BITBUCKET_EMAIL", "me@example.com"),
        ("MOMO_BITBUCKET_API_TOKEN", "tok"),
    ]);
    let basic_cred =
        credential(&known("git@bitbucket.org:t/a.git", &basic_env), &basic_env).unwrap();
    assert_eq!(basic_cred.header, basic("me@example.com", "tok"));

    let azure = credential(&known("https://dev.azure.com/org/p/_git/r", &env), &env).unwrap();
    assert!(azure.allows("https://dev.azure.com/org/p/_apis/git/repositories/r"));
    assert!(!azure.allows("https://evil.example/org/p/_apis"));
    // A Server gets the token only when it is the configured one.
    let server = known("https://tfs.corp.example/tfs/C/p/_git/r", &env);
    assert!(credential(&server, &env).is_none());
    let configured = Env::from_pairs(&[
        ("MOMO_AZURE_DEVOPS_TOKEN", AZURE_TOKEN),
        ("MOMO_AZURE_DEVOPS_URL", "https://tfs.corp.example/tfs"),
    ]);
    assert!(credential(&server, &configured).is_some());
    let az_cli = Env::from_pairs(&[("AZURE_DEVOPS_EXT_PAT", AZURE_TOKEN)]);
    assert!(
        credential(
            &known("https://dev.azure.com/org/p/_git/r", &az_cli),
            &az_cli
        )
        .is_some()
    );
}

/// A configured Azure DevOps Server keeps its token: never to dev.azure.com or `*.visualstudio.com`, and a cloud host
/// at a port of its own is no cloud host.
#[test]
fn an_azure_server_token_never_goes_to_the_cloud() {
    for pat in ["MOMO_AZURE_DEVOPS_TOKEN", "AZURE_DEVOPS_EXT_PAT"] {
        let server = Env::from_pairs(&[
            (pat, AZURE_TOKEN),
            ("MOMO_AZURE_DEVOPS_URL", "https://tfs.corp.example/tfs"),
        ]);
        for url in [
            "https://dev.azure.com/public-org/proj/_git/repo",
            "https://other.visualstudio.com/proj/_git/repo",
            "git@ssh.dev.azure.com:v3/public-org/proj/repo",
            "git@vs-ssh.visualstudio.com:v3/other/proj/repo",
        ] {
            assert!(
                credential(&known(url, &server), &server).is_none(),
                "{pat} {url}"
            );
        }
        let own = known("https://tfs.corp.example/tfs/C/p/_git/r", &server);
        assert!(credential(&own, &server).is_some(), "{pat}");
        assert!(
            credential(
                &known("https://tfs.corp.example:8443/tfs/C/p/_git/r", &server),
                &server
            )
            .is_none(),
            "{pat}: another port of the Server's host"
        );
    }
    let cloud_only = Env::from_pairs(&[("MOMO_AZURE_DEVOPS_TOKEN", AZURE_TOKEN)]);
    for url in [
        "https://dev.azure.com:8443/org/p/_git/r",
        "https://acme.visualstudio.com:8443/proj/_git/r",
    ] {
        match classify(url, &cloud_only) {
            Place::Known(remote @ Remote::Azure { cloud: false, .. }) => {
                assert!(credential(&remote, &cloud_only).is_none(), "{url}");
            }
            other => panic!("{url}: {other:?}"),
        }
    }
}

/// A GitLab token rides glab to the trusted host at its own port only: a web remote at another port of
/// gitlab.com or `GITLAB_HOST` is not that host's, and an SSH remote reaches the configured web port.
#[test]
fn a_gitlab_host_is_trusted_at_its_own_port_only() {
    let corp = Env::from_pairs(&[
        ("GITLAB_HOST", "gitlab.corp.example"),
        ("GITLAB_TOKEN", "glpat-gitlab-secret-9999"),
    ]);
    for url in [
        "https://gitlab.corp.example:9999/team/repo.git",
        "https://gitlab.com:9999/team/repo.git",
        "http://gitlab.com:8080/team/repo.git",
    ] {
        assert!(
            !matches!(classify(url, &corp), Place::Known(Remote::Gitlab { .. })),
            "{url}: {:?}",
            classify(url, &corp)
        );
    }
    assert_eq!(
        known("https://gitlab.corp.example/team/repo.git", &corp),
        Remote::Gitlab {
            host: "gitlab.corp.example".into(),
            path: "team/repo".into()
        }
    );
    let ported = Env::from_pairs(&[("GITLAB_HOST", "https://gitlab.corp.example:8443")]);
    assert_eq!(
        known("https://gitlab.corp.example:8443/team/repo.git", &ported),
        Remote::Gitlab {
            host: "gitlab.corp.example:8443".into(),
            path: "team/repo".into()
        }
    );
    for url in [
        "git@gitlab.corp.example:team/repo.git",
        "ssh://git@gitlab.corp.example:2222/team/repo.git",
    ] {
        assert_eq!(
            known(url, &ported),
            Remote::Gitlab {
                host: "gitlab.corp.example:8443".into(),
                path: "team/repo".into()
            },
            "{url}"
        );
    }
    assert!(
        !matches!(
            classify("https://gitlab.corp.example/team/repo.git", &ported),
            Place::Known(_)
        ),
        "the default port is not the configured one"
    );
}

/// A configured Gitea's port is its own: only an SSH remote (which names no web port) takes the configured address;
/// a web remote at another port of the host, or at codeberg.org's host on a port, is not that server's.
#[test]
fn a_gitea_server_is_its_host_at_its_own_port() {
    let env = env();
    for url in [
        "https://git.example.com:4000/owner/repo.git",
        "https://git.example.com/owner/repo.git",
        "https://codeberg.org:8443/owner/repo.git",
    ] {
        match classify(url, &env) {
            Place::Unknown {
                gitea: Some(remote @ Remote::Gitea { .. }),
                ..
            } => {
                let Remote::Gitea { web, .. } = &remote else {
                    unreachable!()
                };
                assert!(!web.contains(":3000"), "{url}: {web}");
                assert!(credential(&remote, &env).is_none(), "{url}");
            }
            other => panic!("{url}: {other:?}"),
        }
    }
    let unconfigured = Env::from_pairs(&[("MOMO_GITEA_TOKEN", GITEA_TOKEN)]);
    if let Place::Unknown {
        gitea: Some(remote),
        ..
    } = classify("https://codeberg.org:8443/owner/repo.git", &unconfigured)
    {
        assert!(credential(&remote, &unconfigured).is_none());
    } else {
        panic!("codeberg at another port");
    }
    match known("https://git.example.com:3000/owner/repo.git", &env) {
        remote @ Remote::Gitea { .. } => {
            let bound = credential(&remote, &env).unwrap();
            assert!(bound.allows("https://git.example.com:3000/api/v1/repos/owner/repo"));
        }
        other => panic!("{other:?}"),
    }
}

/// `vs-ssh.visualstudio.com`'s organization becomes a host name: one DNS label, or the remote is nobody's.
#[test]
fn a_visualstudio_ssh_organization_is_one_dns_label() {
    let env = env();
    for url in [
        "git@vs-ssh.visualstudio.com:v3/attacker.example%23/proj/repo",
        "git@vs-ssh.visualstudio.com:v3/attacker.example/proj/repo",
        "git@vs-ssh.visualstudio.com:v3/a%3Fb/proj/repo",
        "git@vs-ssh.visualstudio.com:v3/a%40b/proj/repo",
        "git@vs-ssh.visualstudio.com:v3/a%3A1/proj/repo",
        "git@vs-ssh.visualstudio.com:v3/-acme/proj/repo",
        "git@vs-ssh.visualstudio.com:v3/acme-/proj/repo",
        "git@vs-ssh.visualstudio.com:v3/ac_me/proj/repo",
    ] {
        assert!(
            matches!(classify(url, &env), Place::Github),
            "{url}: {:?}",
            classify(url, &env)
        );
    }
    match known("git@vs-ssh.visualstudio.com:v3/Acme-1/proj/repo", &env) {
        Remote::Azure { host, api, .. } => {
            assert_eq!(host, "acme-1.visualstudio.com");
            assert_eq!(api, "https://acme-1.visualstudio.com/proj");
        }
        other => panic!("{other:?}"),
    }
}

/// Windows reads a variable's name in any case, so a differently cased name binds as the usual one does.
#[test]
fn a_variable_reads_in_any_case() {
    let server = Env::from_pairs(&[
        ("Momo_Azure_DevOps_Token", AZURE_TOKEN),
        ("momo_azure_devops_url", "https://tfs.corp.example/tfs"),
    ]);
    assert!(
        credential(
            &known("https://dev.azure.com/org/p/_git/r", &server),
            &server
        )
        .is_none(),
        "the Server URL binds the token in any case"
    );
    assert!(
        credential(
            &known("https://tfs.corp.example/tfs/C/p/_git/r", &server),
            &server
        )
        .is_some()
    );
    let gitlab = Env::from_pairs(&[("GitLab_Host", "gitlab.corp.example")]);
    assert!(matches!(
        known("https://gitlab.corp.example/a/b.git", &gitlab),
        Remote::Gitlab { .. }
    ));
    let gitea = Env::from_pairs(&[
        ("momo_gitea_url", "https://git.example.com:3000"),
        ("Momo_Gitea_Token", GITEA_TOKEN),
    ]);
    assert!(
        credential(&known("https://codeberg.org/o/r", &gitea), &gitea).is_none(),
        "the configured server binds the token in any case"
    );
    let first = Env::from_pairs(&[("GITLAB_TOKEN", "upper"), ("gitlab_token", "lower")]);
    assert_eq!(first.get("GITLAB_TOKEN"), Some("upper"));
    assert_eq!(first.get("Gitlab_Token"), Some("upper"));
}

fn assert_clean(fault: &Fault) {
    for secret in [GITEA_TOKEN, BITBUCKET_TOKEN, AZURE_TOKEN, GITHUB_TOKEN] {
        assert!(
            !fault.message.contains(secret),
            "{}: {}",
            fault.code,
            fault.message
        );
    }
}

fn assert_signed_only_at(client: &Client, host: &str) {
    for (url, authorization) in client.seen() {
        let goes_home = url::Url::parse(&url).unwrap().host_str() == Some(host);
        assert_eq!(authorization.is_some(), goes_home, "{url}");
        if let Some(header) = authorization {
            assert!(!header.contains(GITHUB_TOKEN), "{url}");
        }
    }
}

#[tokio::test]
async fn each_host_answers_its_refusals_as_typed_faults_without_a_token() {
    let env = env();
    let cases: [(&str, &str); 3] = [
        ("git@git.example.com:o/r.git", "git.example.com"),
        ("git@bitbucket.org:t/a.git", "api.bitbucket.org"),
        ("https://dev.azure.com/org/p/_git/r", "dev.azure.com"),
    ];
    for (url, host) in cases {
        for (status, reason) in [(401, "host_unauthenticated"), (403, "host_forbidden")] {
            let client = Client::fake(&[("", status, "{\"message\":\"bad credentials\"}")]);
            let repo = Repo::with(known(url, &env), &env, client.clone());
            let answer = repo.availability().await.unwrap();
            assert_eq!(answer["available"], false, "{url}");
            assert_eq!(answer["reason"], reason, "{url} {status}");
            assert!(
                !answer["detail"]
                    .as_str()
                    .unwrap()
                    .contains("bad credentials"),
                "no body in a fault"
            );
            let list = repo.list(ListState::Open, None, false).await.err().unwrap();
            assert_eq!(list.code, reason, "{url}");
            assert_clean(&list);
            assert_signed_only_at(&client, host);
        }
        // A pull request the host does not have.
        let client = Client::fake(&[("", 404, "")]);
        let repo = Repo::with(known(url, &env), &env, client);
        let missing = repo.detail(77).await.err().unwrap();
        assert_eq!(missing.code, "pr_not_found", "{url}");
        assert!(missing.message.contains("77"));
        assert_clean(&missing);
    }
    // A repository read without a sign-in that 404s may be private: a sign-in is what is missing.
    let anonymous = Env::from_pairs(&[]);
    let client = Client::fake(&[("", 404, "")]);
    let repo = Repo::with(
        known("git@bitbucket.org:t/a.git", &anonymous),
        &anonymous,
        client,
    );
    let answer = repo.availability().await.unwrap();
    assert_eq!(answer["reason"], "host_unauthenticated");
    assert!(
        answer["detail"]
            .as_str()
            .unwrap()
            .contains("MOMO_BITBUCKET_TOKEN")
    );
}

#[tokio::test]
async fn gitea_lists_drafts_and_keeps_only_a_retried_check_s_newest_run() {
    let env = env();
    let pulls = r#"[
        {"number": 3, "title": "WIP: rework", "html_url": "https://git.example.com:3000/o/r/pulls/3", "state": "open",
         "user": {"login": "ann"}, "head": {"ref": "rework", "sha": "abc"}, "base": {"ref": "main"},
         "updated_at": "2026-12-01T00:00:00Z", "additions": 4, "deletions": 1},
        {"number": 2, "title": "Done", "html_url": "u2", "state": "closed", "merged": true, "draft": false,
         "user": {"login": "bo"}, "head": {"ref": "done", "sha": "def"}, "base": {"ref": "main"}},
        {"number": 1, "title": "Real draft", "html_url": "u1", "state": "open", "draft": true,
         "user": {"login": "cy"}, "head": {"ref": "d", "sha": ""}, "base": {"ref": "main"}}
    ]"#;
    let first = r#"{"number": 3, "title": "WIP: rework", "html_url": "https://git.example.com:3000/o/r/pulls/3", "state": "open",
         "user": {"login": "ann"}, "head": {"ref": "rework", "sha": "abc"}, "base": {"ref": "main"},
         "updated_at": "2026-12-01T00:00:00Z", "additions": 4, "deletions": 1}"#;
    let status = r#"{"state": "success", "statuses": [
        {"id": 1, "context": "ci/build", "status": "failure", "updated_at": "2026-12-01T00:00:00Z", "target_url": "https://ci/1"},
        {"id": 2, "context": "ci/build", "status": "success", "updated_at": "2026-12-01T00:10:00Z", "target_url": "https://ci/2"},
        {"id": 3, "context": "ci/lint", "status": "pending", "updated_at": "2026-12-01T00:11:00Z"}
    ]}"#;
    let client = Client::fake(&[
        ("/api/v1/repos/o/r/pulls?", 200, pulls),
        ("/commits/abc/status", 200, status),
        ("/commits/def/status", 200, r#"{"statuses": []}"#),
        ("/api/v1/repos/o/r/pulls/3", 200, first),
        (
            "/api/v1/repos/o/r/pulls/3/files",
            200,
            r#"[{"filename": "a.rs", "status": "modified", "additions": 4, "deletions": 1}]"#,
        ),
    ]);
    let repo = Repo::with(
        known("git@git.example.com:o/r.git", &env),
        &env,
        client.clone(),
    );
    let open = repo.list(ListState::Open, None, false).await.unwrap();
    let numbers: Vec<u64> = open
        .as_array()
        .unwrap()
        .iter()
        .map(|row| row["number"].as_u64().unwrap())
        .collect();
    assert_eq!(numbers, [3, 1]);
    assert_eq!(open[0]["isDraft"], true, "a WIP title is a draft");
    assert_eq!(open[1]["isDraft"], true);
    assert_eq!(
        open[0]["checks"],
        json!({ "success": 1, "failure": 0, "pending": 1 })
    );
    let merged = repo.list(ListState::Merged, None, false).await.unwrap();
    assert_eq!(merged.as_array().unwrap().len(), 1);
    let drafts = repo.list(ListState::Open, None, true).await.unwrap();
    assert_eq!(drafts.as_array().unwrap().len(), 2);
    let detail = repo.detail(3).await.unwrap();
    assert_eq!(detail["state"], "OPEN");
    assert_eq!(detail["checks"][0]["url"], "https://ci/2");
    assert_eq!(detail["checks"][0]["conclusion"], "SUCCESS");
    assert_eq!(detail["checks"][1]["status"], "PENDING");
    assert_eq!(
        detail["files"][0],
        json!({ "path": "a.rs", "changeType": "MODIFIED", "additions": 4, "deletions": 1 })
    );
    assert_signed_only_at(&client, "git.example.com");
}

#[test]
fn bitbucket_and_azure_read_drafts_states_and_retried_statuses() {
    let row = json!({"id": 9, "title": "t", "state": "DECLINED", "draft": true, "links": {"html": {"href": "u"}},
        "author": {"display_name": "Ann"}, "source": {"branch": {"name": "f"}, "commit": {"hash": "h"}},
        "destination": {"branch": {"name": "main"}}});
    let found = bitbucket::pr(&row);
    assert_eq!(
        (found.state, found.draft, found.author.as_str()),
        ("CLOSED", true, "Ann")
    );
    let statuses = json!({"values": [
        {"key": "build", "name": "Build", "state": "FAILED", "updated_on": "2026-12-01T00:00:00Z"},
        {"key": "build", "name": "Build", "state": "SUCCESSFUL", "updated_on": "2026-12-01T00:09:00Z"},
        {"key": "deploy", "state": "STOPPED", "updated_on": "2026-12-01T00:01:00Z"},
        {"key": "e2e", "state": "INPROGRESS"}
    ]});
    let checks = bitbucket::checks(&statuses);
    assert_eq!(checks.len(), 3);
    assert_eq!(
        counts(&checks),
        json!({ "success": 1, "failure": 1, "pending": 1 })
    );
    assert_eq!(checks[1].conclusion, Some("CANCELLED"));

    let remote = Remote::Azure {
        host: "dev.azure.com".into(),
        api: "https://dev.azure.com/o/p".into(),
        web: "https://dev.azure.com/o/p/_git/r".into(),
        project: "p".into(),
        repository: "r".into(),
        cloud: true,
    };
    let row = json!({"pullRequestId": 4, "title": "t", "status": "completed", "isDraft": false,
        "sourceRefName": "refs/heads/feature/x", "targetRefName": "refs/heads/main",
        "createdBy": {"uniqueName": "ann@example.com"}, "creationDate": "c", "closedDate": "d"});
    let found = azure::pr(&row, &remote);
    assert_eq!(
        (found.state, found.head.as_str(), found.url.as_str()),
        (
            "MERGED",
            "feature/x",
            "https://dev.azure.com/o/p/_git/r/pullrequest/4"
        )
    );
    let draft = azure::pr(
        &json!({"pullRequestId": 5, "status": "active", "isDraft": true}),
        &remote,
    );
    assert_eq!((draft.state, draft.draft), ("OPEN", true));
    let statuses = json!({"value": [
        {"id": 1, "state": "failed", "context": {"genre": "ci", "name": "build"}, "creationDate": "2026-12-01T00:00:00Z"},
        {"id": 7, "state": "succeeded", "context": {"genre": "ci", "name": "build"}, "creationDate": "2026-12-01T00:00:00Z"},
        {"id": 3, "state": "pending", "context": {"genre": "ci", "name": "test"}}
    ]});
    let checks = azure::checks(&statuses);
    assert_eq!(
        counts(&checks),
        json!({ "success": 1, "failure": 0, "pending": 1 })
    );
}

#[test]
fn gitlab_reads_jobs_without_the_retried_ones_and_spells_a_file_s_diff() {
    let jobs = json!([
        {"id": 10, "name": "test", "stage": "test", "status": "failed", "created_at": "2026-12-01T00:00:00Z"},
        {"id": 11, "name": "test", "stage": "test", "status": "success", "created_at": "2026-12-01T00:05:00Z"},
        {"id": 12, "name": "lint", "stage": "test", "status": "failed", "allow_failure": true},
        {"id": 13, "name": "deploy", "stage": "deploy", "status": "manual"},
        {"id": 14, "name": "e2e", "stage": "test", "status": "running"}
    ]);
    let checks = gitlab::job_checks(&jobs);
    assert_eq!(checks.len(), 4);
    assert_eq!(
        counts(&checks),
        json!({ "success": 3, "failure": 0, "pending": 1 })
    );
    let found = gitlab::pr(&json!({"iid": 8, "state": "locked", "draft": true, "title": "x"}));
    assert_eq!((found.number, found.state, found.draft), (8, "OPEN", true));
    let entry = json!({"old_path": "a.txt", "new_path": "b.txt", "renamed_file": true, "diff": "@@ -1 +1 @@\n-a\n+b\n"});
    let unified = gitlab::unified(&entry);
    assert_eq!(
        crate::gh::slice_file_diff(&unified, "b.txt").as_deref(),
        Some(unified.as_str())
    );
    assert!(unified.contains("rename from a.txt\nrename to b.txt\n--- a/a.txt\n+++ b/b.txt\n@@"));
    assert_eq!(line_counts(&unified), (1, 1));
}

#[test]
fn a_newer_run_of_the_same_check_replaces_the_older_in_place() {
    let check = |context: &str, time: &str, id: u64, conclusion: &'static str| Check {
        name: context.into(),
        status: "COMPLETED",
        conclusion: Some(conclusion),
        url: None,
        workflow: None,
        started_at: None,
        completed_at: None,
        context: context.into(),
        rank: (time.into(), id),
    };
    let kept = latest(vec![
        check("a", "1", 1, "FAILURE"),
        check("b", "1", 2, "SUCCESS"),
        check("a", "2", 3, "SUCCESS"),
        check("a", "1", 4, "FAILURE"),
    ]);
    let seen: Vec<(&str, Option<&str>)> = kept
        .iter()
        .map(|check| (check.name.as_str(), check.conclusion))
        .collect();
    assert_eq!(seen, [("a", Some("SUCCESS")), ("b", Some("SUCCESS"))]);
    assert!(draft_title("[WIP] x") && draft_title("Draft: y") && !draft_title("wipe"));
}

#[test]
fn glab_s_refusals_read_as_the_pr_center_s() {
    let cases = [
        ("glab_unauthenticated", None, "host_unauthenticated"),
        ("gitlab_forbidden", Some(4), "host_forbidden"),
        ("gitlab_not_found", Some(4), "pr_not_found"),
        ("gitlab_not_found", None, "host_not_found"),
        ("gitlab_rate_limited", None, "host_rate_limited"),
        ("gitlab_untrusted_host", None, "host_forbidden"),
        ("gitlab_failed", None, "gitlab_failed"),
    ];
    for (code, target, expected) in cases {
        // glab's words arrive scrubbed (`Glab::run`); the mapping keeps them as they are.
        let fault = gitlab::mapped(Fault::new(code, "glab said ***"), target);
        assert_eq!(fault.code, expected, "{code}");
        assert_eq!(fault.message, "glab said ***");
    }
}
