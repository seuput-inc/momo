//! `sidebar-projects:command(request, device?)`'s request and reply contracts (were main's `ProjectsCommandParams` and
//! `SidebarProjectsStateSchema` in `remote/app-protocol.ts`, run by `routines.ipcPort.sidebarProjectsCommand`).
//!
//! A request is one of `get {registeredOnly?}`, `add {path}`, `remove {path}` and `layout {change}`; a layout change is
//! checked by its op as the host's core checks it again as it applies it (`crates/agent/src/prefs/sidebar.rs`). A
//! paired host's reply is projected to the state's fields, as zod's parse did: unknown members leave, `worktrees`
//! defaults to `{}`, and unknown worktree kinds become `other`. Other mismatches refuse the reply.
//!
//! Paired commands use the host link. The local service serializes all changes to one stored list.

mod list;
mod local;

use serde_json::{Map, Value, json};

use crate::ipc::{Handled, IpcContext};
use crate::server::Fault;

pub use local::{Listed, Shown, listed, profiles_changed, register, start_desktop, worktrees};

/// `sidebar-projects:command(request, device?)`.
pub fn ipc_command(ctx: IpcContext, args: Vec<Value>) -> Handled {
    Box::pin(async move {
        let request = request(args.first().unwrap_or(&Value::Null))?;
        if let Some(device) = crate::remote::devices::machine::device(args.get(1)) {
            let reply = crate::remote::devices::host_call::page_request(
                device,
                "host.projects.command",
                json!({ "request": request }),
                None,
            )
            .await?;
            return state(&reply).map(Some);
        }
        local::page(ctx, request).await.map(Some)
    })
}

/// A path's length bound in characters (`ProjectPath`).
const PATH_MAX: usize = 4096;
/// The keyed entries' value bound (`z.string().max(4096)`).
const ENTRY_MAX: usize = 4096;
const ENTRY_FIELDS: [&str; 5] = [
    "projectGroups",
    "projectColors",
    "projectEmoji",
    "sessionEmoji",
    "sessionParents",
];

type Checked = Option<Value>;

fn text(value: &Value, min: usize, max: usize) -> Checked {
    let s = value.as_str()?;
    // Zod counts UTF-16 code units for `min`/`max`.
    let length = s.encode_utf16().count();
    (min..=max).contains(&length).then(|| value.clone())
}

fn path(value: &Value) -> Checked {
    text(value, 1, PATH_MAX)
}

fn boolean(value: &Value) -> Checked {
    value.is_boolean().then(|| value.clone())
}

fn number(value: &Value) -> Checked {
    value
        .as_f64()
        .filter(|n| n.is_finite())
        .map(|_| value.clone())
}

fn array(value: &Value, item: impl Fn(&Value) -> Checked) -> Checked {
    value
        .as_array()?
        .iter()
        .map(item)
        .collect::<Option<Vec<_>>>()
        .map(Value::Array)
}

fn paths(value: &Value) -> Checked {
    array(value, path)
}

/// `z.record(ProjectPath, item)`: every key a path too.
fn record(value: &Value, item: impl Fn(&Value) -> Checked) -> Checked {
    let mut out = Map::new();
    for (key, entry) in value.as_object()? {
        if key == "__proto__" {
            continue;
        }
        path(&Value::String(key.clone()))?;
        out.insert(key.clone(), item(entry)?);
    }
    Some(Value::Object(out))
}

fn choice(value: &Value, names: &[&str]) -> Checked {
    names.contains(&value.as_str()?).then(|| value.clone())
}

/// The declared members of `value`, each checked; a missing one is refused unless it is optional (`None` checker
/// result for an absent optional member keeps it out).
struct Object<'a> {
    source: &'a Map<String, Value>,
    out: Map<String, Value>,
}

impl<'a> Object<'a> {
    fn of(value: &'a Value) -> Option<Self> {
        Some(Object {
            source: value.as_object()?,
            out: Map::new(),
        })
    }

    fn required(mut self, name: &str, check: impl Fn(&Value) -> Checked) -> Option<Self> {
        let value = check(self.source.get(name)?)?;
        self.out.insert(name.to_owned(), value);
        Some(self)
    }

    fn optional(mut self, name: &str, check: impl Fn(&Value) -> Checked) -> Option<Self> {
        if let Some(value) = self.source.get(name) {
            self.out.insert(name.to_owned(), check(value)?);
        }
        Some(self)
    }

    fn done(self) -> Value {
        Value::Object(self.out)
    }
}

fn entry_value(value: &Value) -> Checked {
    if value.is_null() {
        return Some(Value::Null);
    }
    text(value, 0, ENTRY_MAX)
}

/// `SidebarLayoutChangeSchema`.
fn layout_change(value: &Value) -> Checked {
    let op = value.get("op")?.as_str()?;
    let object = Object::of(value)?.required("op", |op| Some(op.clone()))?;
    let object = match op {
        "set-group-pinned" => object.required("cwd", path)?.required("pinned", boolean)?,
        "set-group-alias" => object
            .required("cwd", path)?
            .required("alias", entry_value)?,
        "set-session-pinned" => object.required("path", path)?.required("pinned", boolean)?,
        "set-group-order" => object.required("order", paths)?,
        "set-session-order" => object
            .required("list", path)?
            .required("order", paths)?
            .optional("move", |moved| {
                Some(
                    Object::of(moved)?
                        .required("path", path)?
                        .required("over", path)?
                        .done(),
                )
            })?,
        "set-sessions-archived" => object
            .required("ids", paths)?
            .required("archived", boolean)?,
        "set-entry" => object
            .required("field", |field| choice(field, &ENTRY_FIELDS))?
            .required("key", path)?
            .required("value", entry_value)?,
        "rename-project-group" => object.required("from", path)?.required("to", entry_value)?,
        _ => return None,
    };
    Some(object.done())
}

/// `ProjectsCommandParams`' `request`.
pub fn request(value: &Value) -> Result<Value, Fault> {
    let checked = (|| {
        let action = value.get("action")?.as_str()?;
        let object = Object::of(value)?.required("action", |a| Some(a.clone()))?;
        let object = match action {
            "get" => object.optional("registeredOnly", boolean)?,
            "add" | "remove" => object.required("path", path)?,
            "layout" => object.required("change", layout_change)?,
            _ => return None,
        };
        Some(object.done())
    })();
    checked.ok_or_else(|| Fault::invalid_params("Invalid sidebar projects request"))
}

fn project(value: &Value) -> Checked {
    Some(
        Object::of(value)?
            .required("path", path)?
            .required("addedAt", number)?
            .optional("missing", |m| (m == &Value::Bool(true)).then(|| m.clone()))?
            .done(),
    )
}

fn entries(value: &Value) -> Checked {
    record(value, |entry| text(entry, 0, ENTRY_MAX))
}

/// Hosts on another version may send different kinds. Only agent worktrees fold into their project.
fn worktree_kind(value: &Value) -> Checked {
    Some(match value.as_str()? {
        "agent" => json!("agent"),
        _ => json!("other"),
    })
}

fn layout(value: &Value) -> Checked {
    let mut object = Object::of(value)?
        .required("pinnedGroups", paths)?
        .required("pinnedSessions", paths)?
        .required("archivedSessions", paths)?
        .required("groupOrder", paths)?
        .required("sessionOrder", |order| record(order, paths))?;
    // A host that renames no project for a device sends no names.
    for field in ENTRY_FIELDS.into_iter().chain(["groupAliases"]) {
        object = object.optional(field, entries)?;
    }
    Some(object.done())
}

/// `SidebarProjectsStateSchema`: a paired host's `host.projects.command` reply.
pub fn state(value: &Value) -> Result<Value, Fault> {
    let checked = (|| {
        let mut object = Object::of(value)?
            .optional("botsRoot", path)?
            .required("projects", |list| array(list, project))?
            .required("removed", paths)?
            .optional("worktrees", |map| record(map, path))?
            .optional("worktreeKinds", |map| record(map, worktree_kind))?
            .optional("gone", paths)?
            .optional("foreign", paths)?
            .optional("layout", layout)?;
        // An older host sends none: its sessions then group by their own folder.
        object.out.entry("worktrees").or_insert_with(|| json!({}));
        Some(object.done())
    })();
    checked.ok_or_else(|| {
        Fault::new(
            "remote_bad_reply",
            "The paired computer sent a project list this app cannot read",
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn requests_keep_their_declared_members_and_refuse_the_rest() {
        assert_eq!(
            request(&json!({"action":"get","registeredOnly":true,"extra":1})).unwrap(),
            json!({"action":"get","registeredOnly":true})
        );
        assert_eq!(
            request(&json!({"action":"add","path":"/p"})).unwrap(),
            json!({"action":"add","path":"/p"})
        );
        let change = json!({"op":"set-session-order","list":"/p","order":["a","b"],"move":{"path":"a","over":"b"}});
        assert_eq!(
            request(&json!({"action":"layout","change":change})).unwrap()["change"],
            change
        );
        assert_eq!(
            request(&json!({"action":"layout","change":{"op":"set-entry","field":"projectEmoji","key":"/p","value":null}}))
                .unwrap()["change"]["value"],
            Value::Null
        );
        let renamed = json!({"op":"set-group-alias","cwd":"/p","alias":"Shop"});
        assert_eq!(
            request(&json!({"action":"layout","change":renamed})).unwrap()["change"],
            renamed
        );
        for bad in [
            json!({"action":"layout","change":{"op":"set-group-alias","cwd":"/p"}}),
            json!({"action":"add","path":""}),
            json!({"action":"add","path":"x".repeat(PATH_MAX + 1)}),
            json!({"action":"remove"}),
            json!({"action":"get","registeredOnly":"yes"}),
            json!({"action":"drop","path":"/p"}),
            json!({"action":"layout","change":{"op":"set-entry","field":"other","key":"/p","value":"x"}}),
            json!({"action":"layout","change":{"op":"set-group-order","order":[""]}}),
            json!(null),
        ] {
            assert_eq!(request(&bad).unwrap_err().code, "invalid_params", "{bad}");
        }
    }

    #[test]
    fn a_hosts_state_is_projected_and_an_older_hosts_gets_empty_worktrees() {
        let reply = json!({
            "projects":[{"path":"/p","addedAt":1,"missing":true,"by":"sessions"}],
            "removed":["/r"],
            "worktreeKinds":{"/w":"agent"},
            "layout":{"pinnedGroups":[],"pinnedSessions":[],"archivedSessions":[],"groupOrder":["/p"],
                "sessionOrder":{"/p":["s"]},"projectEmoji":{"/p":"x"},"groupAliases":{"/p":"Shop"}},
            "unknown":true
        });
        let checked = state(&reply).unwrap();
        assert_eq!(
            checked["projects"],
            json!([{"path":"/p","addedAt":1,"missing":true}])
        );
        assert_eq!(checked["worktrees"], json!({}));
        assert!(checked.get("unknown").is_none());
        assert_eq!(checked["layout"]["projectEmoji"], json!({"/p":"x"}));
        assert_eq!(checked["layout"]["groupAliases"], json!({"/p":"Shop"}));
        for bad in [
            json!({"projects":[],"removed":[],"worktreeKinds":{"/w":42}}),
            json!({"projects":[],"removed":[],"worktreeKinds":{"":"agent"}}),
            json!({"projects":[{"path":"/p","addedAt":1,"missing":false}],"removed":[]}),
            json!({"projects":[],"removed":[""]}),
            json!({"removed":[]}),
        ] {
            assert_eq!(state(&bad).unwrap_err().code, "remote_bad_reply", "{bad}");
        }
    }

    #[test]
    fn unknown_worktree_kinds_keep_the_paired_hosts_projects_and_other_worktrees() {
        for unknown in ["robot", "autopilot"] {
            let mut reply = json!({
                "projects":[{"path":"/p","addedAt":1}],
                "removed":["/r"],
                "worktrees":{"/a":"/p","/w":"/p","/o":"/p"},
                "worktreeKinds":{"/a":"agent","/w":unknown,"/o":"other"}
            });
            let checked = state(&reply).unwrap();
            reply["worktreeKinds"]["/w"] = json!("other");
            assert_eq!(checked, reply, "{unknown}");
        }
    }
}
