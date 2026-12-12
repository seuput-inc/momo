//! `sidebar-projects:command(request, device?)`'s request and reply contracts (were main's `ProjectsCommandParams` and
//! `SidebarProjectsStateSchema` in `remote/app-protocol.ts`, run by `routines.ipcPort.sidebarProjectsCommand`).
//!
//! A request is one of `get {registeredOnly?}`, `add {path}`, `remove {path}` and `layout {change}`; a layout change is
//! checked by its op as the host's core checks it again as it applies it (`crates/agent/src/prefs/sidebar.rs`). A
//! paired host's reply is projected to the state's fields, as zod's parse did: unknown members leave, `worktrees`
//! defaults to `{}`, and any other mismatch refuses the reply.
//!
//! A paired host's list is read and changed over that host's own link (`host.projects.command`). This computer's
//! list is main's live `SidebarProjects` (`src/main/sidebar-projects.ts`: its session-derived sync, layout, profile
//! ownership and pushes to windows and paired devices), which the core reaches through `sidebarProjects.ipcPort`'s one
//! method `command`, handed a request already checked here.

use serde_json::{Map, Value, json};

use crate::ipc::port::IpcPort;
use crate::ipc::{Handled, IpcContext};
use crate::server::{Fault, Registry};

static PORT: IpcPort = IpcPort::new(
    "sidebar_projects_unavailable",
    "The sidebar's project list is not available yet",
);

pub fn register(registry: &mut Registry) {
    registry.add("sidebarProjects.ipcPort", |call| PORT.open_call(call));
}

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
        PORT.ask_value("command", ctx, vec![request]).await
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

fn layout(value: &Value) -> Checked {
    let mut object = Object::of(value)?
        .required("pinnedGroups", paths)?
        .required("pinnedSessions", paths)?
        .required("archivedSessions", paths)?
        .required("groupOrder", paths)?
        .required("sessionOrder", |order| record(order, paths))?;
    for field in ENTRY_FIELDS {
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
            .optional("worktreeKinds", |map| {
                record(map, |kind| choice(kind, &["autopilot", "agent", "other"]))
            })?
            .optional("autopilotRuns", |map| {
                record(map, |run| {
                    Some(
                        Object::of(run)?
                            .required("run", |id| text(id, 1, usize::MAX))?
                            .required("child", boolean)?
                            .done(),
                    )
                })
            })?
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
pub(crate) fn test_port(port: Option<std::sync::Arc<crate::ports::Port<Value>>>) {
    PORT.replace(port);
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
        for bad in [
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
            "autopilotRuns":{"/w":{"run":"r1","child":false}},
            "layout":{"pinnedGroups":[],"pinnedSessions":[],"archivedSessions":[],"groupOrder":["/p"],
                "sessionOrder":{"/p":["s"]},"projectEmoji":{"/p":"x"}},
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
        for bad in [
            json!({"projects":[],"removed":[],"worktreeKinds":{"/w":"robot"}}),
            json!({"projects":[{"path":"/p","addedAt":1,"missing":false}],"removed":[]}),
            json!({"projects":[],"removed":[""]}),
            json!({"removed":[]}),
        ] {
            assert_eq!(state(&bad).unwrap_err().code, "remote_bad_reply", "{bad}");
        }
    }
}
