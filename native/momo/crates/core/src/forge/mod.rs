//! Pull requests on hosts other than GitHub for the PR Center (G01): Gitea and Forgejo (codeberg.org or a self-hosted
//! server), Bitbucket Cloud and Azure DevOps (Services and Server) over their REST APIs, and GitLab through the
//! person's `glab` (`glab/`). After Orca's `source-control/forge-provider*.ts`, `gitea/*`, `bitbucket/*` and
//! `azure-devops/*` (stablyai/orca d75eb51c, MIT, re-implemented). GitHub stays gh's (`gh/pr.rs`); `gh/mod.rs` asks
//! [`classify`] where the checkout's `origin` lives before each PR Center request and hands a non-GitHub repository
//! here.
//!
//! Every host answers in the PR Center's shape (`RpcPrListItem`, `RpcPrDetail`): states `OPEN`, `CLOSED`, `MERGED`;
//! a draft whichever way the host says it; checks in GitHub's words (`status` `COMPLETED`, `IN_PROGRESS`, `QUEUED` or
//! `PENDING`, `conclusion` `SUCCESS`, `FAILURE`, `CANCELLED`, `SKIPPED` or `NEUTRAL`) with only the latest run of each
//! check kept, so a retried CI job never counts twice ([`latest`]). A refusal is a typed fault: `host_unauthenticated`
//! (401, or a 404 for a repository read without a sign-in, which a private repository answers),
//! `host_forbidden` (403), `pr_not_found` (a pull request the host does not have), `host_rate_limited`,
//! `host_unreachable`, `host_failed`; a host without an operation answers `pr_host_unsupported`.
//!
//! Credentials come from the environment main hands over (the login shell's), and each goes to its own host only,
//! never a GitHub token and never to a host a remote merely names: `MOMO_GITEA_TOKEN` to the host of
//! `MOMO_GITEA_URL` (codeberg.org without it); `MOMO_BITBUCKET_TOKEN`, or `MOMO_BITBUCKET_EMAIL` with
//! `MOMO_BITBUCKET_API_TOKEN`, to api.bitbucket.org; `MOMO_AZURE_DEVOPS_TOKEN` (or the Azure CLI's
//! `AZURE_DEVOPS_EXT_PAT`) to the host of `MOMO_AZURE_DEVOPS_URL` when a Server is configured, else to
//! dev.azure.com and `*.visualstudio.com` at their own port. A host is its exact host and port: only an SSH remote,
//! which names no web port, takes a configured server's (`GITLAB_HOST`, `MOMO_GITEA_URL`). Variables are read by name
//! in any case, as Windows reads them. [`Credential`] checks the host of every request it signs, the HTTP client drops
//! `authorization` at a redirect to another origin, and no fault carries a header, a body or a token.

mod azure;
mod bitbucket;
mod gitea;
mod gitlab;

use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant};

use base64::Engine;
use serde_json::{Value, json};

use crate::run::Runner;
use crate::server::{Fault, Scope};
use crate::trackers::{self, Exchange, Service};

/// A PR Center list's longest page, as gh's default.
const LIST_LIMIT: u64 = 50;
/// How long a list row waits for its checks before it shows none rather than holding the list.
const CHECKS_WAIT: Duration = Duration::from_secs(10);
/// How long the answer for a remote no name gives away (GitHub Enterprise, GitLab or Gitea) is reused.
const PROBE_REUSE: Duration = Duration::from_secs(10 * 60);

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Provider {
    Gitlab,
    Gitea,
    Bitbucket,
    Azure,
}

impl Provider {
    pub(crate) fn id(self) -> &'static str {
        match self {
            Provider::Gitlab => "gitlab",
            Provider::Gitea => "gitea",
            Provider::Bitbucket => "bitbucket",
            Provider::Azure => "azure-devops",
        }
    }

    fn name(self) -> &'static str {
        match self {
            Provider::Gitlab => "GitLab",
            Provider::Gitea => "Gitea",
            Provider::Bitbucket => "Bitbucket",
            Provider::Azure => "Azure DevOps",
        }
    }

    /// What a person sets to sign in.
    fn sign_in(self) -> &'static str {
        match self {
            Provider::Gitlab => "sign glab in (glab auth login)",
            Provider::Gitea => "set MOMO_GITEA_URL and MOMO_GITEA_TOKEN",
            Provider::Bitbucket => {
                "set MOMO_BITBUCKET_TOKEN (or MOMO_BITBUCKET_EMAIL and MOMO_BITBUCKET_API_TOKEN)"
            }
            Provider::Azure => "set MOMO_AZURE_DEVOPS_TOKEN",
        }
    }

    fn service(self) -> Service {
        match self {
            Provider::Gitlab => Service::Gitlab,
            Provider::Gitea => Service::Gitea,
            Provider::Bitbucket => Service::Bitbucket,
            Provider::Azure => Service::Azure,
        }
    }
}

/// A repository on a host other than GitHub, as its remote names it.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Remote {
    /// `host` keeps a port (a configured one for an SSH remote); `path` is the project's namespace path.
    Gitlab {
        host: String,
        path: String,
    },
    /// `web`: the server's web address (`https://host[:port][/base]`), the API at `<web>/api/v1`; `host` is that
    /// address's host and port, the one requests go to.
    Gitea {
        host: String,
        web: String,
        owner: String,
        repo: String,
    },
    Bitbucket {
        workspace: String,
        slug: String,
    },
    /// `api`: the project's address (`https://dev.azure.com/<org>/<project>`), the Git API under `<api>/_apis/git`.
    Azure {
        host: String,
        api: String,
        web: String,
        project: String,
        repository: String,
        cloud: bool,
    },
}

impl Remote {
    pub(crate) fn provider(&self) -> Provider {
        match self {
            Remote::Gitlab { .. } => Provider::Gitlab,
            Remote::Gitea { .. } => Provider::Gitea,
            Remote::Bitbucket { .. } => Provider::Bitbucket,
            Remote::Azure { .. } => Provider::Azure,
        }
    }

    /// The name the PR Center's header shows.
    fn display(&self) -> String {
        match self {
            Remote::Gitlab { path, .. } => path.clone(),
            Remote::Gitea { owner, repo, .. } => format!("{owner}/{repo}"),
            Remote::Bitbucket { workspace, slug } => format!("{workspace}/{slug}"),
            Remote::Azure {
                project,
                repository,
                ..
            } => format!("{project}/{repository}"),
        }
    }
}

/// A remote URL taken apart: the host (lowercase, with a port only for a web address that names one), the path's
/// segments (decoded, `.git` dropped) and whether it is a web address.
#[derive(Debug, PartialEq)]
struct Address {
    host: String,
    port: Option<u16>,
    segments: Vec<String>,
    web: bool,
    /// `https://host[:port]` for a web address, `https://host` otherwise (an SSH port is no web port).
    origin: String,
}

fn decode(segment: &str) -> Option<String> {
    let decoded =
        url::form_urlencoded::parse(format!("x={}", segment.replace('+', "%2B")).as_bytes())
            .next()
            .map(|(_, value)| value.into_owned())?;
    let valid = !decoded.is_empty()
        && decoded != "."
        && decoded != ".."
        && !decoded
            .chars()
            .any(|c| c.is_control() || c == '/' || c == '\\');
    valid.then_some(decoded)
}

fn segments(path: &str) -> Option<Vec<String>> {
    let trimmed = path.trim_matches('/');
    let trimmed = trimmed
        .strip_suffix(".git")
        .or_else(|| trimmed.strip_suffix(".GIT"))
        .unwrap_or(trimmed);
    let parts: Option<Vec<String>> = trimmed
        .split('/')
        .filter(|part| !part.is_empty())
        .map(decode)
        .collect();
    parts.filter(|parts| !parts.is_empty())
}

fn valid_host(host: &str) -> bool {
    !host.is_empty()
        && host.len() > 1
        && host
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'-' | b'_'))
}

/// A remote as git accepts it: `scheme://[user@]host[:port]/path` or scp's `[user@]host:path`. None for a local
/// path, a file URL, or anything malformed.
fn address(remote: &str) -> Option<Address> {
    let trimmed = remote.trim();
    if trimmed.is_empty() || trimmed.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return None;
    }
    let scheme_end = trimmed.find("://");
    if let Some(end) = scheme_end
        && trimmed[..end]
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'+' | b'.' | b'-'))
    {
        let url = url::Url::parse(trimmed).ok()?;
        let scheme = url.scheme().to_ascii_lowercase();
        let web = matches!(scheme.as_str(), "http" | "https");
        if !web && !matches!(scheme.as_str(), "ssh" | "git+ssh" | "ssh+git" | "git") {
            return None;
        }
        let host = url.host_str()?.to_ascii_lowercase();
        if !valid_host(&host) {
            return None;
        }
        let port = if web { url.port() } else { None };
        let origin = match (web, port) {
            (true, Some(port)) => format!("{scheme}://{host}:{port}"),
            (true, None) => format!("{scheme}://{host}"),
            (false, _) => format!("https://{host}"),
        };
        return Some(Address {
            segments: segments(url.path())?,
            host,
            port,
            web,
            origin,
        });
    }
    // scp-like: no `/` before the first `:`, and not a Windows drive (`C:\…`, `C:/…`).
    let (head, path) = trimmed.split_once(':')?;
    if head.contains('/') || path.starts_with("//") {
        return None;
    }
    let host = head
        .rsplit_once('@')
        .map_or(head, |(_, host)| host)
        .to_ascii_lowercase();
    if !valid_host(&host) {
        return None;
    }
    Some(Address {
        segments: segments(path)?,
        origin: format!("https://{host}"),
        host,
        port: None,
        web: false,
    })
}

fn host_with_port(address: &Address) -> String {
    address.port.map_or_else(
        || address.host.clone(),
        |port| format!("{}:{port}", address.host),
    )
}

/// A configured base URL's host (`MOMO_GITEA_URL`, `MOMO_AZURE_DEVOPS_URL`): lowercase, with its port.
fn configured_host(value: Option<&str>) -> Option<String> {
    let value = value?.trim();
    let url = url::Url::parse(value).ok()?;
    if !matches!(url.scheme(), "http" | "https") {
        return None;
    }
    let host = url.host_str()?.to_ascii_lowercase();
    Some(
        url.port()
            .map_or(host.clone(), |port| format!("{host}:{port}")),
    )
}

/// The environment main handed over (the login shell's), read by name in any case (Windows', `run::env_any_case`);
/// empty values are none.
pub(crate) struct Env(BTreeMap<String, String>);

impl Env {
    pub(crate) fn of(runner: Option<&Runner>) -> Env {
        Env(runner.map(|runner| runner.env.clone()).unwrap_or_default())
    }

    #[cfg(test)]
    fn from_pairs(pairs: &[(&str, &str)]) -> Env {
        Env(pairs
            .iter()
            .map(|(name, value)| ((*name).to_owned(), (*value).to_owned()))
            .collect())
    }

    fn get(&self, name: &str) -> Option<&str> {
        crate::run::env_any_case(&self.0, name)
            .map(|value| value.trim())
            .filter(|value| !value.is_empty())
    }
}

/// Where a checkout's `origin` lives.
#[derive(Debug, PartialEq)]
pub(crate) enum Place {
    /// github.com, a GitHub Enterprise Cloud host, or no remote this side reads: gh decides.
    Github,
    Known(Remote),
    /// A host no name gives away: GitHub Enterprise Server, a self-hosted GitLab or Gitea. gh is asked first, then
    /// glab, then the host is asked whether it is a Gitea.
    Unknown {
        gitea: Option<Remote>,
        gitlab: Option<Remote>,
    },
}

fn is_github(host: &str) -> bool {
    host == "github.com"
        || host == "www.github.com"
        || host == "ssh.github.com"
        || host == "ghe.com"
        || host.ends_with(".ghe.com")
}

/// Whether a configured `host[:port]` is `host` at whatever port: only an SSH remote asks, since it names no web port
/// and the configured one is the server's. A web remote names its port and must match it exactly.
fn names_host(configured: &str, host: &str) -> bool {
    configured == host
        || configured
            .strip_prefix(host)
            .is_some_and(|port| port.starts_with(':'))
}

fn gitlab_hosts(env: &Env) -> Vec<String> {
    let mut hosts = vec!["gitlab.com".to_owned()];
    for name in ["GITLAB_HOST", "GITLAB_URI", "GL_HOST"] {
        if let Some(value) = env.get(name) {
            let address = if value.contains("://") {
                value.to_owned()
            } else {
                format!("https://{value}")
            };
            if let Some(host) = configured_host(Some(&address)) {
                hosts.push(host);
            }
        }
    }
    hosts
}

fn gitea_remote(address: &Address, env: &Env) -> Option<Remote> {
    if address.segments.len() < 2 {
        return None;
    }
    let owner = address.segments[address.segments.len() - 2].clone();
    let repo = address.segments[address.segments.len() - 1].clone();
    let base = address.segments[..address.segments.len() - 2].join("/");
    // A configured server names its own web address (a port, a subpath an SSH remote cannot say); a web remote is
    // that server only at its exact host and port.
    let with_port = host_with_port(address);
    let configured = env.get("MOMO_GITEA_URL").and_then(|url| {
        let configured = configured_host(Some(url))?;
        let named =
            configured == with_port || (!address.web && names_host(&configured, &address.host));
        let web = url
            .trim()
            .trim_end_matches('/')
            .trim_end_matches("/api/v1")
            .to_owned();
        named.then_some((configured, web))
    });
    let (host, web) = configured.unwrap_or_else(|| {
        let web = if base.is_empty() {
            address.origin.clone()
        } else {
            format!("{}/{base}", address.origin)
        };
        (with_port, web)
    });
    Some(Remote::Gitea {
        host,
        web,
        owner,
        repo,
    })
}

/// One DNS label: letters, digits and `-`, not at either end.
fn dns_label(label: &str) -> bool {
    !label.is_empty()
        && label.len() <= 63
        && !label.starts_with('-')
        && !label.ends_with('-')
        && label
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
}

fn azure_remote(address: &Address, env: &Env) -> Option<Remote> {
    let host = address.host.as_str();
    let parts = &address.segments;
    let join = |origin: &str, segments: &[&str]| {
        let path: Vec<String> = segments.iter().map(|part| segment(part)).collect();
        format!("{origin}/{}", path.join("/"))
    };
    // SSH: `ssh.dev.azure.com:v3/<org>/<project>/<repo>`, `vs-ssh.visualstudio.com:v3/…`.
    if host == "ssh.dev.azure.com" || host == "vs-ssh.visualstudio.com" {
        let [v3, organization, project, repository] = parts.as_slice() else {
            return None;
        };
        if !v3.eq_ignore_ascii_case("v3") {
            return None;
        }
        // `vs-ssh`'s organization becomes the host name `<organization>.visualstudio.com`: one DNS label, so a decoded
        // `#`, `?`, `@`, `:` or `.` never names another host.
        if host == "vs-ssh.visualstudio.com" && !dns_label(organization) {
            return None;
        }
        let origin = if host == "ssh.dev.azure.com" {
            "https://dev.azure.com".to_owned()
        } else {
            format!(
                "https://{}.visualstudio.com",
                organization.to_ascii_lowercase()
            )
        };
        let mut api_parts = vec![];
        if host == "ssh.dev.azure.com" {
            api_parts.push(organization.as_str());
        }
        api_parts.push(project.as_str());
        let api = join(&origin, &api_parts);
        let web = join(
            &origin,
            &[&api_parts[..], &["_git", repository.as_str()]].concat(),
        );
        return Some(Remote::Azure {
            host: origin.trim_start_matches("https://").to_owned(),
            api,
            web,
            project: project.clone(),
            repository: repository.clone(),
            cloud: true,
        });
    }
    if !address.web {
        return None;
    }
    // HTTPS: `<prefix…>/<project>/_git/<repo>`.
    let at = parts
        .iter()
        .position(|part| part.eq_ignore_ascii_case("_git"))?;
    if at < 1 || at + 2 != parts.len() {
        return None;
    }
    let project = &parts[at - 1];
    let repository = &parts[at + 1];
    let prefix: Vec<&str> = parts[..at - 1].iter().map(String::as_str).collect();
    // The cloud at its own port only: `dev.azure.com:8443` is no Azure DevOps Services.
    let cloud =
        address.port.is_none() && (host == "dev.azure.com" || host.ends_with(".visualstudio.com"));
    if host == "dev.azure.com" && prefix.is_empty() {
        return None;
    }
    // A Server is recognized by its `_git` path; only a configured one is trusted to receive a token.
    if !cloud
        && env.get("MOMO_AZURE_DEVOPS_URL").is_none()
        && !address.origin.starts_with("https://")
    {
        return None;
    }
    let mut api_parts = prefix.clone();
    api_parts.push(project);
    let api = join(&address.origin, &api_parts);
    let web = join(
        &address.origin,
        &[&api_parts[..], &["_git", repository.as_str()]].concat(),
    );
    Some(Remote::Azure {
        host: host_with_port(address),
        api,
        web,
        project: project.clone(),
        repository: repository.clone(),
        cloud,
    })
}

/// Where the remote URL lives. A malformed URL is GitHub's to refuse, as before this module.
pub(crate) fn classify(remote: &str, env: &Env) -> Place {
    let Some(address) = address(remote) else {
        return Place::Github;
    };
    let host = address.host.as_str();
    if is_github(host) {
        return Place::Github;
    }
    if matches!(
        host,
        "bitbucket.org" | "www.bitbucket.org" | "ssh.bitbucket.org" | "altssh.bitbucket.org"
    ) {
        return match address.segments.as_slice() {
            [workspace, slug] => Place::Known(Remote::Bitbucket {
                workspace: workspace.clone(),
                slug: slug.clone(),
            }),
            _ => Place::Github,
        };
    }
    if let Some(remote) = azure_remote(&address, env) {
        return Place::Known(remote);
    }
    // An Azure DevOps host whose path is no repository's is nobody's.
    if host == "dev.azure.com" || host == "ssh.dev.azure.com" || host.ends_with(".visualstudio.com")
    {
        return Place::Github;
    }
    let with_port = host_with_port(&address);
    let gitlab_at = |host: String| {
        (address.segments.len() >= 2).then(|| Remote::Gitlab {
            host,
            path: address.segments.join("/"),
        })
    };
    // glab gets the person's GitLab token for gitlab.com and `GITLAB_HOST` at their own port only: a web remote must
    // name that port, an SSH remote (no web port) reaches the configured one.
    let hosts = gitlab_hosts(env);
    let trusted = hosts.iter().find(|known| **known == with_port).or_else(|| {
        (!address.web)
            .then(|| hosts.iter().find(|known| names_host(known, host)))
            .flatten()
    });
    if let Some(known) = trusted {
        return gitlab_at(known.clone()).map_or(Place::Github, Place::Known);
    }
    let gitea_host = configured_host(env.get("MOMO_GITEA_URL"));
    if with_port == "codeberg.org"
        || gitea_host
            .as_deref()
            .is_some_and(|known| known == with_port || (!address.web && names_host(known, host)))
    {
        return gitea_remote(&address, env).map_or(Place::Github, Place::Known);
    }
    Place::Unknown {
        gitea: gitea_remote(&address, env),
        gitlab: gitlab_at(with_port),
    }
}

/// A sign-in for one host: the `authorization` header and the host (with port) it may go to.
pub(crate) struct Credential {
    host: String,
    header: String,
}

impl Credential {
    /// Whether a request to `url` may carry this sign-in: an `https` URL (or `http` on loopback) on its own host.
    fn allows(&self, url: &str) -> bool {
        let Ok(url) = url::Url::parse(url) else {
            return false;
        };
        let Some(host) = url.host_str().map(str::to_ascii_lowercase) else {
            return false;
        };
        let secure = url.scheme() == "https"
            || (url.scheme() == "http" && matches!(host.as_str(), "127.0.0.1" | "localhost"));
        let with_port = url
            .port()
            .map_or(host.clone(), |port| format!("{host}:{port}"));
        secure && with_port == self.host
    }
}

fn basic(user: &str, secret: &str) -> String {
    format!(
        "Basic {}",
        base64::engine::general_purpose::STANDARD.encode(format!("{user}:{secret}"))
    )
}

/// The sign-in for `remote`'s host, when the environment holds one bound to it.
fn credential(remote: &Remote, env: &Env) -> Option<Credential> {
    match remote {
        Remote::Gitlab { .. } => None,
        Remote::Gitea { host, .. } => {
            let token = env.get("MOMO_GITEA_TOKEN")?;
            let bound = configured_host(env.get("MOMO_GITEA_URL"))
                .unwrap_or_else(|| "codeberg.org".to_owned());
            (bound == *host).then(|| Credential {
                host: bound,
                header: format!("token {token}"),
            })
        }
        Remote::Bitbucket { .. } => {
            let header = match (
                env.get("MOMO_BITBUCKET_TOKEN"),
                env.get("MOMO_BITBUCKET_EMAIL"),
                env.get("MOMO_BITBUCKET_API_TOKEN"),
            ) {
                (Some(token), _, _) => format!("Bearer {token}"),
                (None, Some(email), Some(token)) => basic(email, token),
                _ => return None,
            };
            Some(Credential {
                host: bitbucket::API_HOST.to_owned(),
                header,
            })
        }
        Remote::Azure { host, cloud, .. } => {
            let token = env
                .get("MOMO_AZURE_DEVOPS_TOKEN")
                .or_else(|| env.get("AZURE_DEVOPS_EXT_PAT"))?;
            // A configured Server keeps the token: never to the cloud then. Without one, the cloud's hosts alone.
            let bound = match configured_host(env.get("MOMO_AZURE_DEVOPS_URL")) {
                Some(server) => server == *host,
                None => *cloud,
            };
            bound.then(|| Credential {
                host: host.clone(),
                header: basic("", token),
            })
        }
    }
}

/// What came back: the status and the body.
pub(crate) struct Got {
    pub status: u16,
    pub body: Vec<u8>,
}

impl Got {
    fn json(&self) -> Value {
        serde_json::from_slice(&self.body).unwrap_or(Value::Null)
    }

    fn text(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }
}

enum Transport {
    Live {
        proxy: Option<String>,
    },
    /// Canned answers by URL (the longest key the URL contains wins), and each request's URL and whether it carried a
    /// sign-in.
    #[cfg(test)]
    Fake {
        answers: Vec<(String, u16, String)>,
        seen: Mutex<Vec<(String, Option<String>)>>,
    },
}

/// The REST hosts' client: the trackers' slots, read retries and 429 pauses (`trackers::send`) over the app's proxy.
#[derive(Clone)]
pub(crate) struct Client(Arc<Transport>);

impl Client {
    pub(crate) async fn live() -> Client {
        Client(Arc::new(Transport::Live {
            proxy: trackers::proxy(&Value::Null).await,
        }))
    }

    #[cfg(test)]
    fn fake(answers: &[(&str, u16, &str)]) -> Client {
        Client(Arc::new(Transport::Fake {
            answers: answers
                .iter()
                .map(|(key, status, body)| ((*key).to_owned(), *status, (*body).to_owned()))
                .collect(),
            seen: Mutex::new(Vec::new()),
        }))
    }

    #[cfg(test)]
    fn seen(&self) -> Vec<(String, Option<String>)> {
        match self.0.as_ref() {
            Transport::Fake { seen, .. } => seen.lock().unwrap().clone(),
            Transport::Live { .. } => Vec::new(),
        }
    }

    async fn get(
        &self,
        provider: Provider,
        url: &str,
        credential: Option<&Credential>,
    ) -> Result<Got, Fault> {
        let authorization = credential
            .filter(|credential| credential.allows(url))
            .map(|credential| credential.header.as_str());
        match self.0.as_ref() {
            Transport::Live { proxy } => {
                let ctx = trackers::Ctx {
                    proxy: proxy.clone(),
                };
                let key = format!(
                    "forge:{}:{}",
                    provider.id(),
                    url::Url::parse(url)
                        .ok()
                        .and_then(|url| url.host_str().map(str::to_owned))
                        .unwrap_or_default()
                );
                let answer = trackers::send(
                    &ctx,
                    Exchange {
                        service: provider.service(),
                        key: &key,
                        url,
                        authorization,
                        body: None,
                        read: true,
                    },
                )
                .await
                .map_err(|fault| {
                    let code = match fault.code.as_ref() {
                        "tracker_rate_limited" => "host_rate_limited",
                        "tracker_busy" => "host_busy",
                        _ => "host_unreachable",
                    };
                    Fault::new(code, fault.message)
                })?;
                Ok(Got {
                    status: answer.status,
                    body: answer.body,
                })
            }
            #[cfg(test)]
            Transport::Fake { answers, seen } => {
                seen.lock()
                    .unwrap()
                    .push((url.to_owned(), authorization.map(str::to_owned)));
                let answer = answers
                    .iter()
                    .filter(|(key, _, _)| url.contains(key.as_str()))
                    .max_by_key(|(key, _, _)| key.len());
                Ok(answer.map_or(
                    Got {
                        status: 404,
                        body: Vec::new(),
                    },
                    |(_, status, body)| Got {
                        status: *status,
                        body: body.as_bytes().to_vec(),
                    },
                ))
            }
        }
    }
}

/// What a request reads, for the refusal it answers.
#[derive(Clone, Copy)]
enum Target {
    Repo,
    Pr(u64),
    Other,
}

/// A request's host and sign-in.
pub(crate) struct Ctx {
    client: Client,
    provider: Provider,
    credential: Option<Credential>,
}

impl Ctx {
    async fn get(&self, url: &str, target: Target) -> Result<Got, Fault> {
        let got = self
            .client
            .get(self.provider, url, self.credential.as_ref())
            .await?;
        if (200..300).contains(&got.status) {
            return Ok(got);
        }
        Err(refusal(
            self.provider,
            got.status,
            target,
            self.credential.is_some(),
        ))
    }

    async fn json(&self, url: &str, target: Target) -> Result<Value, Fault> {
        let got = self.get(url, target).await?;
        let value = got.json();
        if value.is_null() {
            // A sign-in page or a proxy's answer, never the host's API.
            return Err(Fault::new(
                "host_failed",
                format!("{} did not answer with JSON", self.provider.name()),
            ));
        }
        Ok(value)
    }
}

/// A host's refusal by its status; never its body.
fn refusal(provider: Provider, status: u16, target: Target, signed_in: bool) -> Fault {
    let name = provider.name();
    match (status, target) {
        (401, _) => Fault::new(
            "host_unauthenticated",
            format!(
                "{name} refused the sign-in (HTTP 401): {}",
                provider.sign_in()
            ),
        ),
        (403, _) => Fault::new(
            "host_forbidden",
            format!("{name} says this account may not read it (HTTP 403)"),
        ),
        (404, Target::Pr(number)) => Fault::new(
            "pr_not_found",
            format!("Pull request #{number} is not on {name}"),
        ),
        (404, Target::Repo) if !signed_in => Fault::new(
            "host_unauthenticated",
            format!(
                "{name} did not find this repository; if it is private, {}",
                provider.sign_in()
            ),
        ),
        (404, _) => Fault::new(
            "host_not_found",
            format!("{name} did not find this repository (HTTP 404)"),
        ),
        (429, _) => Fault::new(
            "host_rate_limited",
            format!("{name} asked to slow down (HTTP 429)"),
        ),
        _ => Fault::new("host_failed", format!("{name} answered HTTP {status}")),
    }
}

/// One check of a pull request in GitHub's words.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Check {
    name: String,
    status: &'static str,
    conclusion: Option<&'static str>,
    url: Option<String>,
    workflow: Option<String>,
    started_at: Option<String>,
    completed_at: Option<String>,
    /// The check's identity across runs: a retried run reports the same one.
    context: String,
    /// Which run is newer: its time, then its id.
    rank: (String, u64),
}

impl Check {
    fn finished(conclusion: &'static str) -> (&'static str, Option<&'static str>) {
        ("COMPLETED", Some(conclusion))
    }

    fn to_json(&self) -> Value {
        let mut out = json!({
            "name": self.name,
            "status": self.status,
            "conclusion": self.conclusion,
        });
        for (key, value) in [
            ("url", &self.url),
            ("workflow", &self.workflow),
            ("startedAt", &self.started_at),
            ("completedAt", &self.completed_at),
        ] {
            if let Some(value) = value.as_ref().filter(|value| !value.is_empty()) {
                out[key] = json!(value);
            }
        }
        out
    }
}

/// The latest run of each check, in the order the checks first appear: a retried job's earlier runs go.
fn latest(checks: Vec<Check>) -> Vec<Check> {
    let mut order: Vec<String> = Vec::new();
    let mut newest: HashMap<String, Check> = HashMap::new();
    for check in checks {
        match newest.get(&check.context) {
            Some(kept) if kept.rank >= check.rank => {}
            Some(_) => {
                newest.insert(check.context.clone(), check);
            }
            None => {
                order.push(check.context.clone());
                newest.insert(check.context.clone(), check);
            }
        }
    }
    order
        .into_iter()
        .filter_map(|context| newest.remove(&context))
        .collect()
}

/// The list row's counts, as gh's rollup counts them: SUCCESS, NEUTRAL and SKIPPED pass, any other conclusion fails,
/// none waits.
fn counts(checks: &[Check]) -> Value {
    let (mut success, mut failure, mut pending) = (0, 0, 0);
    for check in checks {
        match check.conclusion {
            Some("SUCCESS" | "NEUTRAL" | "SKIPPED") => success += 1,
            Some(_) => failure += 1,
            None => pending += 1,
        }
    }
    json!({ "success": success, "failure": failure, "pending": pending })
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct PrFile {
    path: String,
    /// GitHub's words: `ADDED`, `DELETED`, `MODIFIED`, `RENAMED`.
    change_type: &'static str,
    additions: u64,
    deletions: u64,
}

/// A pull request in the PR Center's shape.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Pr {
    number: u64,
    title: String,
    url: String,
    draft: bool,
    author: String,
    head: String,
    base: String,
    additions: u64,
    deletions: u64,
    updated_at: String,
    /// `OPEN`, `CLOSED` or `MERGED`.
    state: &'static str,
    body: String,
    head_sha: String,
    merge_state: String,
    files: Vec<PrFile>,
    checks: Vec<Check>,
}

impl Pr {
    fn list_item(&self) -> Value {
        json!({
            "number": self.number,
            "title": self.title,
            "url": self.url,
            "isDraft": self.draft,
            "authorLogin": self.author,
            "headRefName": self.head,
            "baseRefName": self.base,
            "additions": self.additions,
            "deletions": self.deletions,
            "updatedAt": self.updated_at,
            "reviewDecision": Value::Null,
            "checks": counts(&self.checks),
        })
    }

    fn detail(&self) -> Value {
        json!({
            "number": self.number,
            "title": self.title,
            "url": self.url,
            "isDraft": self.draft,
            "authorLogin": self.author,
            "body": self.body,
            "baseRefName": self.base,
            "headRefName": self.head,
            "mergeStateStatus": self.merge_state,
            "state": self.state,
            "additions": self.additions,
            "deletions": self.deletions,
            "reviewDecision": Value::Null,
            "files": self.files.iter().map(|file| json!({
                "path": file.path,
                "changeType": file.change_type,
                "additions": file.additions,
                "deletions": file.deletions,
            })).collect::<Vec<_>>(),
            "checks": self.checks.iter().map(Check::to_json).collect::<Vec<_>>(),
            "id": "",
            "headRefOid": self.head_sha,
            "autoMerge": Value::Null,
            "reviewRequests": [],
            "assignees": [],
            "labels": [],
        })
    }
}

/// A list row with its checks, or without them past `CHECKS_WAIT`.
async fn within(fetch: impl Future<Output = Result<Pr, Fault>>, bare: Pr) -> Result<Pr, Fault> {
    Ok(tokio::time::timeout(CHECKS_WAIT, fetch)
        .await
        .ok()
        .and_then(Result::ok)
        .unwrap_or(bare))
}

/// A title that marks a draft the way Gitea and Forgejo read one (`WIP:`, `[WIP]`, `Draft:`).
fn draft_title(title: &str) -> bool {
    let lower = title.trim_start().to_ascii_lowercase();
    ["wip:", "[wip]", "draft:", "[draft]"]
        .iter()
        .any(|prefix| lower.starts_with(prefix))
}

/// One URL path segment, percent-encoded.
fn segment(value: &str) -> String {
    url::form_urlencoded::byte_serialize(value.as_bytes())
        .collect::<String>()
        .replace('+', "%20")
}

fn text(value: &Value, pointer: &str) -> String {
    value
        .pointer(pointer)
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned()
}

fn number(value: &Value, pointer: &str) -> u64 {
    value.pointer(pointer).and_then(Value::as_u64).unwrap_or(0)
}

fn rows(value: &Value) -> &[Value] {
    value.as_array().map_or(&[][..], Vec::as_slice)
}

/// The lines a unified diff hunk text adds and removes (headers excluded).
fn line_counts(diff: &str) -> (u64, u64) {
    let (mut added, mut removed) = (0, 0);
    for line in diff.lines() {
        if line.starts_with("+++") || line.starts_with("---") {
            continue;
        }
        if line.starts_with('+') {
            added += 1;
        } else if line.starts_with('-') {
            removed += 1;
        }
    }
    (added, removed)
}

/// Which pull requests a list shows.
#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) enum ListState {
    Open,
    Closed,
    Merged,
    All,
}

impl ListState {
    pub(crate) fn of(state: Option<&str>) -> ListState {
        match state {
            Some("closed") => ListState::Closed,
            Some("merged") => ListState::Merged,
            Some("all") => ListState::All,
            _ => ListState::Open,
        }
    }

    /// Whether `state` belongs: `closed` lists merged ones too, as gh's does.
    fn keeps(self, state: &str) -> bool {
        match self {
            ListState::Open => state == "OPEN",
            ListState::Closed => state != "OPEN",
            ListState::Merged => state == "MERGED",
            ListState::All => true,
        }
    }
}

/// A non-GitHub repository a PR Center request reaches, with what reaches it.
pub(crate) struct Repo {
    pub(crate) remote: Remote,
    ctx: Ctx,
    /// glab's runs for a GitLab repository.
    glab: Option<crate::glab::Glab>,
}

impl Repo {
    pub(crate) async fn new(
        remote: Remote,
        env: &Env,
        glab: Option<Runner>,
        scope: Scope,
        root: &str,
    ) -> Repo {
        Repo {
            ctx: Ctx {
                client: Client::live().await,
                provider: remote.provider(),
                credential: credential(&remote, env),
            },
            glab: glab.map(|runner| crate::glab::Glab::new(runner, scope, root.to_owned())),
            remote,
        }
    }

    #[cfg(test)]
    fn with(remote: Remote, env: &Env, client: Client) -> Repo {
        Repo {
            ctx: Ctx {
                client,
                provider: remote.provider(),
                credential: credential(&remote, env),
            },
            glab: None,
            remote,
        }
    }

    fn glab(&self) -> Result<&crate::glab::Glab, Fault> {
        self.glab
            .as_ref()
            .ok_or_else(|| Fault::new("glab_missing", "GitLab CLI (glab) is not installed"))
    }

    /// `pr_repo`: available with its default branch, or why the host refused it.
    pub(crate) async fn availability(&self) -> Result<Value, Fault> {
        let provider = self.remote.provider();
        let read = match &self.remote {
            Remote::Gitlab { host, path } => match self.glab() {
                Ok(glab) => gitlab::default_branch(glab, host, path).await,
                Err(fault) => Err(fault),
            },
            Remote::Gitea { .. } => gitea::default_branch(&self.ctx, &self.remote).await,
            Remote::Bitbucket { .. } => bitbucket::default_branch(&self.ctx, &self.remote).await,
            Remote::Azure { .. } => azure::default_branch(&self.ctx, &self.remote).await,
        };
        match read {
            Ok(default_branch) => Ok(json!({
                "available": true,
                "repo": self.remote.display(),
                "defaultBranch": default_branch,
                "provider": provider.id(),
            })),
            Err(fault)
                if matches!(
                    fault.code.as_ref(),
                    "host_unauthenticated" | "host_forbidden" | "host_not_found" | "glab_missing"
                ) =>
            {
                Ok(json!({
                    "available": false,
                    "reason": if fault.code == "host_not_found" { "host_unauthenticated" } else { fault.code.as_ref() },
                    "provider": provider.id(),
                    "detail": fault.message,
                }))
            }
            Err(fault) => Err(fault),
        }
    }

    pub(crate) async fn list(
        &self,
        state: ListState,
        limit: Option<f64>,
        draft_only: bool,
    ) -> Result<Value, Fault> {
        let limit = limit
            .filter(|limit| limit.is_finite() && *limit >= 1.0)
            .map_or(LIST_LIMIT, |limit| (limit as u64).min(LIST_LIMIT));
        let prs = match &self.remote {
            Remote::Gitlab { host, path } => {
                gitlab::list(self.glab()?, host, path, state, limit).await?
            }
            Remote::Gitea { .. } => gitea::list(&self.ctx, &self.remote, state, limit).await?,
            Remote::Bitbucket { .. } => {
                bitbucket::list(&self.ctx, &self.remote, state, limit).await?
            }
            Remote::Azure { .. } => azure::list(&self.ctx, &self.remote, state, limit).await?,
        };
        Ok(Value::Array(
            prs.iter()
                .filter(|pr| state.keeps(pr.state) && (!draft_only || pr.draft))
                .take(limit as usize)
                .map(Pr::list_item)
                .collect(),
        ))
    }

    pub(crate) async fn detail(&self, number: u64) -> Result<Value, Fault> {
        let pr = match &self.remote {
            Remote::Gitlab { host, path } => {
                gitlab::detail(self.glab()?, host, path, number).await?
            }
            Remote::Gitea { .. } => gitea::detail(&self.ctx, &self.remote, number).await?,
            Remote::Bitbucket { .. } => bitbucket::detail(&self.ctx, &self.remote, number).await?,
            Remote::Azure { .. } => azure::detail(&self.ctx, &self.remote, number).await?,
        };
        Ok(pr.detail())
    }

    /// One file's unified diff slice.
    pub(crate) async fn diff(&self, number: u64, path: &str) -> Result<Value, Fault> {
        let whole = match &self.remote {
            Remote::Gitlab {
                host,
                path: project,
            } => {
                return gitlab::file_diff(self.glab()?, host, project, number, path)
                    .await
                    .map(|diff| json!({ "diff": diff }));
            }
            Remote::Gitea { .. } => gitea::diff(&self.ctx, &self.remote, number).await?,
            Remote::Bitbucket { .. } => bitbucket::diff(&self.ctx, &self.remote, number).await?,
            Remote::Azure { .. } => {
                return Err(Fault::new(
                    "pr_host_unsupported",
                    "Azure DevOps has no unified diff to read here; open the pull request on the web",
                ));
            }
        };
        crate::gh::slice_file_diff(&whole, path)
            .map(|diff| json!({ "diff": diff }))
            .ok_or_else(|| Fault::new("pr_not_found", format!("PR #{number} has no file {path}")))
    }
}

/// A PR Center action (create, merge, review, comment, edit, checkout) on a host other than GitHub.
pub(crate) fn unsupported(remote: &Remote) -> Fault {
    Fault::new(
        "pr_host_unsupported",
        format!(
            "This action runs on GitHub only; open the pull request on {}",
            remote.provider().name()
        ),
    )
}

/// What a remote no name gives away turned out to be: `None` GitHub (or nothing this side reads).
/// A remote URL → when it was probed and what it was.
type Probes = HashMap<String, (Instant, Option<Remote>)>;

static PROBED: LazyLock<Mutex<Probes>> = LazyLock::new(Default::default);

pub(crate) fn probed(remote_url: &str) -> Option<Option<Remote>> {
    let mut probed = PROBED
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    probed.retain(|_, (at, _)| at.elapsed() < PROBE_REUSE);
    probed.get(remote_url).map(|(_, found)| found.clone())
}

pub(crate) fn remember(remote_url: &str, found: Option<Remote>) {
    PROBED
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .insert(remote_url.to_owned(), (Instant::now(), found));
}

/// Whether a host no name gives away is a Gitea (or Forgejo): its `/api/v1/version` answers one. Anonymous unless the
/// configured server is this host.
pub(crate) async fn is_gitea(remote: &Remote, env: &Env) -> bool {
    let ctx = Ctx {
        client: Client::live().await,
        provider: Provider::Gitea,
        credential: credential(remote, env),
    };
    gitea::is_gitea(&ctx, remote).await
}

/// The project glab finds for the checkout (`glab repo view`), as a GitLab remote. Never while a GitLab token sits in
/// glab's environment: glab would send it to whatever host the remote names (glab's own rule, `glab/mod.rs`).
pub(crate) async fn glab_project(glab: Option<Runner>, scope: Scope, root: &str) -> Option<Remote> {
    let runner = glab?;
    let env = Env::of(Some(&runner));
    if crate::glab::TOKEN_VARIABLES
        .iter()
        .any(|name| env.get(name).is_some())
    {
        return None;
    }
    let glab = crate::glab::Glab::new(runner, scope, root.to_owned());
    let project = glab.checkout_project().await?;
    let (host, path) = project.split_once('/')?;
    Some(Remote::Gitlab {
        host: host.to_owned(),
        path: path.to_owned(),
    })
}

#[cfg(test)]
mod tests;
