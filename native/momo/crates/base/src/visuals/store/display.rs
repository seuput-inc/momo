//! What the window needs for All visuals, the page URL and its version menu. Never serialize storage fields here.
use super::{Kind, Record, Version};
use serde::{Serialize, Serializer};

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Summary<'a> {
    id: &'a str,
    label: &'a str,
    kind: Kind,
    target: &'a str,
    cwd: &'a str,
    created_at: u64,
    updated_at: u64,
    versions: usize,
}

/// The version menu of a visual: none for a web visual (it browses on).
struct Menu<'a>(&'a [Version]);
impl Serialize for Menu<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        #[derive(Serialize)]
        #[serde(rename_all = "camelCase")]
        struct Choice {
            version: u64,
            created_at: u64,
        }
        serializer.collect_seq(self.0.iter().map(|v| Choice {
            version: v.version,
            created_at: v.created_at,
        }))
    }
}

fn summary(r: &Record) -> Summary<'_> {
    Summary {
        id: &r.id,
        label: &r.label,
        kind: r.kind,
        target: &r.target,
        cwd: &r.cwd,
        created_at: r.created_at,
        updated_at: r.updated_at,
        versions: r.versions.len(),
    }
}

pub(super) fn latest(r: &Record) -> u64 {
    r.versions.last().map_or(0, |v| v.version)
}

/// Just the records, `PreviewVisualRecord[]` (`VisualStore.list()`, `preview:visuals`).
pub(super) struct Summaries<'a>(pub(super) &'a [Record]);
impl Serialize for Summaries<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_seq(self.0.iter().map(summary))
    }
}

/// `VisualStore.show`: the `PreviewVisualView` of `version` (latest when absent or not kept), the address its page
/// loads (a web visual's own address, else `omp-visual://v<N>-<id>/<entry>` with every entry segment encoded) and the
/// preview session that page belongs in: `web` for a web visual, else `visual`.
pub(super) fn shown(r: &Record, version: Option<u64>) -> serde_json::Value {
    let version = version
        .filter(|&n| r.versions.iter().any(|v| v.version == n))
        .unwrap_or_else(|| latest(r));
    let url = if r.kind == Kind::Url {
        r.target.clone()
    } else {
        let entry: Vec<String> = r
            .entry
            .split('/')
            .map(crate::http::encode_uri_component)
            .collect();
        format!("omp-visual://v{version}-{}/{}", r.id, entry.join("/"))
    };
    serde_json::json!({
        "view": {
            "id": r.id,
            "label": r.label,
            "version": version,
            "versions": Menu(if r.kind == Kind::Url { &[] } else { &r.versions }),
        },
        "url": url,
        "session": if r.kind == Kind::Url { "web" } else { "visual" },
    })
}

/// What `visual.open` answers: the record, the version it shows and whether that version is new.
pub(super) fn opened(
    record: &Record,
    added: bool,
) -> Result<crate::server::Reply, crate::server::Fault> {
    #[derive(Serialize)]
    struct Opened<'a> {
        record: Summary<'a>,
        version: u64,
        added: bool,
    }
    crate::server::Reply::json(&Opened {
        record: summary(record),
        version: latest(record),
        added,
    })
}
