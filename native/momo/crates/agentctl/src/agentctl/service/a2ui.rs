//! Native Rust A2UI v1.0 validator, tool schema, and marker-form helpers for non-OMP backends
//! (Antigravity, Claude Code, Codex via `momo mcp`, and Direct API via `AgentControl::native_tools`).
//!
//! Mirrors `resources/gui-bridge/modes/a2ui-core.ts` and `a2ui-contracts.ts` (`docs/design/a2ui.md` §1, §4):
//! - Catalog and schema metadata are embedded from `resources/gui-bridge/modes/a2ui-{catalog,schema}.json`
//!   (single source of truth; zero drift with the OMP bridge and renderer).
//! - Enforces every security & integrity cap: messages ≤ 256 KB, ≤ 200 components/surface, nesting depth ≤ 20,
//!   dataModel ≤ 256 KB, `Image.url` must be a literal string (no `@path`/`@call`), `Model3D.url` a literal string
//!   naming a model file (`model3d_format`, the bridge's `a2ui-model3d-contracts.ts`), literal local `File.path` and `Media.url`,
//!   two `ImageCompare` pictures that are no web address,
//!   no `TextField.variant == "obscured"`, no `callRendererFunction`/`agentFunctionResponse`, UAX #31 component
//!   ids and metadata extension names, prototype-pollution path blocking, `openUrl` http(s) check, exactly one
//!   `root` per surface, every child reference resolves, no cycles, unique `surfaceId` per session, updates only
//!   in the creating turn, and one call per assistant message.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::LazyLock;

use icu_properties::CodePointSetData;
use icu_properties::props::{XidContinue, XidStart};
use momo_base::js_space::{is_js_space, js_trim};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use crate::agent::ToolSchema;
pub use crate::agent::tools::MOMO_UI as A2UI_MCP_TOOL;
use crate::agent::tools::is_momo_ui;

mod images;
mod schema;

pub(crate) use images::bridge_images;
pub use images::snapshot_images;
pub(in crate::agentctl::service) use images::{
    BATCH_BYTES, check_room_images, image_fields, snapshot_files,
};

/// Older OMP transcripts used the bridge's original name.
pub const A2UI_BRIDGE_TOOL: &str = "a2ui";
pub const A2UI_CATALOG_ID: &str = "https://github.com/seuput-inc/momo/a2ui/v1";
const CATALOG_ERROR: &str = "Omit this field to use Momo's default catalog.";
pub const A2UI_MARKER_ATTRIBUTE: &str = "data-momo-a2ui";
pub const A2UI_ANSWER_FIELD: &str = "a2ui_answer";
pub const A2UI_ANSWER_MAX_CHARS: usize = 65_536;
pub const A2UI_SURFACE_MARKER_PREFIX: &str = "surface:";

pub const MAX_MESSAGES_BYTES: usize = 256 * 1024;
pub const MAX_COMPONENTS: usize = 200;
pub const MAX_DEPTH: usize = 20;
pub const MAX_DATA_MODEL_BYTES: usize = 256 * 1024;
pub const MAX_ERRORS: usize = 8;

const CATALOG_JSON: &str =
    include_str!("../../../../../../../resources/gui-bridge/modes/a2ui-catalog.json");
const SCHEMA_JSON: &str =
    include_str!("../../../../../../../resources/gui-bridge/modes/a2ui-schema.json");

const KINDS: [&str; 4] = [
    "createSurface",
    "updateComponents",
    "updateDataModel",
    "deleteSurface",
];
const V08_KINDS: [&str; 3] = ["surfaceUpdate", "beginRendering", "dataModelUpdate"];
const UNSAFE_KEYS: [&str; 3] = ["__proto__", "constructor", "prototype"];

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct A2uiError {
    pub code: String,
    #[serde(rename = "surfaceId", skip_serializing_if = "Option::is_none")]
    pub surface_id: Option<String>,
    pub path: String,
    pub message: String,
}

#[derive(Clone, Debug)]
pub struct PriorCall {
    /// Position of the call in the original assistant content, before any tool results.
    pub at: (usize, usize),
    pub messages: Option<Value>,
    pub ok: bool,
    pub same_turn: bool,
    pub sibling: bool,
}

#[derive(Clone, Debug, Default)]
pub struct CheckResult {
    pub errors: Vec<A2uiError>,
    pub touched: Vec<String>,
    pub interactive: bool,
}

#[derive(Clone, Debug)]
struct RefPath {
    path: Vec<String>,
    list: bool,
}

#[derive(Clone, Debug)]
struct ComponentMeta {
    allowed_keys: HashSet<String>,
    required_keys: Vec<String>,
    enum_props: HashMap<String, Vec<String>>,
    refs: Vec<RefPath>,
    summary_line: String,
}

struct CatalogIndex {
    component_names: Vec<String>,
    components: HashMap<String, ComponentMeta>,
    function_names: Vec<String>,
    function_args: HashMap<String, HashSet<String>>,
    description: String,
}

static CATALOG: LazyLock<CatalogIndex> = LazyLock::new(build_catalog_index);
/// The merged v1.0 schema's `$defs`, which the per-component schema check walks (`a2ui/schema.rs`).
static SCHEMA_DEFS: LazyLock<Map<String, Value>> = LazyLock::new(|| {
    let schema: Value = serde_json::from_str(SCHEMA_JSON).expect("a2ui-schema.json is valid");
    match schema {
        Value::Object(mut root) => match root.remove("$defs") {
            Some(Value::Object(defs)) => defs,
            _ => panic!("a2ui-schema.json has $defs"),
        },
        _ => panic!("a2ui-schema.json is an object"),
    }
});

fn resolve_node<'a>(defs: &'a Map<String, Value>, node: &'a Value) -> &'a Value {
    let mut cur = node;
    let mut guard = 0;
    while guard < 16 {
        guard += 1;
        let Some(ref_str) = cur.get("$ref").and_then(Value::as_str) else {
            return cur;
        };
        let Some(name) = ref_str.strip_prefix("#/$defs/") else {
            return cur;
        };
        let Some(target) = defs.get(name) else {
            return cur;
        };
        cur = target;
    }
    cur
}

fn collect_declared_keys(defs: &Map<String, Value>, node: &Value, into: &mut HashSet<String>) {
    let target = resolve_node(defs, node);
    if let Some(props) = target.get("properties").and_then(Value::as_object) {
        for key in props.keys() {
            into.insert(key.clone());
        }
    }
    if let Some(parts) = target.get("allOf").and_then(Value::as_array) {
        for part in parts {
            collect_declared_keys(defs, part, into);
        }
    }
}

fn collect_required_and_enums(
    defs: &Map<String, Value>,
    node: &Value,
    required: &mut BTreeSet<String>,
    enums: &mut HashMap<String, Vec<String>>,
) {
    let target = resolve_node(defs, node);
    if let Some(req) = target.get("required").and_then(Value::as_array) {
        for item in req {
            if let Some(name) = item.as_str() {
                required.insert(name.to_owned());
            }
        }
    }
    if let Some(props) = target.get("properties").and_then(Value::as_object) {
        for (key, prop) in props {
            let resolved = resolve_node(defs, prop);
            if let Some(values) = resolved.get("enum").and_then(Value::as_array) {
                let list: Vec<String> = values
                    .iter()
                    .filter_map(Value::as_str)
                    .map(str::to_owned)
                    .collect();
                if !list.is_empty() {
                    enums.insert(key.clone(), list);
                }
            }
        }
    }
    if let Some(parts) = target.get("allOf").and_then(Value::as_array) {
        for part in parts {
            collect_required_and_enums(defs, part, required, enums);
        }
    }
}

fn collect_ref_paths(node: &Value, path: &mut Vec<String>, out: &mut Vec<RefPath>) {
    let Some(obj) = node.as_object() else {
        return;
    };
    if let Some(r) = obj.get("$ref").and_then(Value::as_str) {
        if r == "#/$defs/ComponentId" || r == "#/$defs/Child" {
            out.push(RefPath {
                path: path.clone(),
                list: false,
            });
        } else if r == "#/$defs/ChildList" {
            out.push(RefPath {
                path: path.clone(),
                list: true,
            });
        }
    }
    if let Some(props) = obj.get("properties").and_then(Value::as_object) {
        for (key, child) in props {
            path.push(key.clone());
            collect_ref_paths(child, path, out);
            path.pop();
        }
    }
    if let Some(parts) = obj.get("allOf").and_then(Value::as_array) {
        for part in parts {
            collect_ref_paths(part, path, out);
        }
    }
    if let Some(items) = obj.get("items") {
        path.push("*".to_owned());
        collect_ref_paths(items, path, out);
        path.pop();
    }
}

/// A schema's props as an agent reads them (the bridge's `propsText`): `*` when required, enum values after `:`, an
/// array entry's own fields in `[…]`. `told` keeps the values first given for each prop name, so a list already
/// spelled out (`tone`, `align`) is not paid for again; one that differs is written out.
fn props_text(
    node: &Value,
    required: &HashSet<&str>,
    told: &mut HashMap<String, Vec<String>>,
) -> Vec<String> {
    let mut props = Vec::new();
    for (key, prop) in node
        .get("properties")
        .and_then(Value::as_object)
        .into_iter()
        .flatten()
    {
        if key == "component" || key == "weight" {
            continue;
        }
        let mut detail = String::new();
        if let Some(values) = prop.get("enum").and_then(Value::as_array) {
            let listed: Vec<String> = values
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect();
            let mut set = listed.clone();
            set.sort();
            if told.get(key) != Some(&set) {
                detail = format!(":{}", listed.join("|"));
            }
            told.entry(key.clone()).or_insert(set);
        }
        if let Some(entry) = prop.get("items").filter(|i| i.get("properties").is_some()) {
            let own = entry
                .get("required")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .collect();
            detail = format!("[{}]", props_text(entry, &own, told).join(","));
        }
        let star = if required.contains(key.as_str()) {
            "*"
        } else {
            ""
        };
        props.push(format!("{key}{star}{detail}"));
    }
    props
}

fn build_component_line(
    defs: &Map<String, Value>,
    name: &str,
    told: &mut HashMap<String, Vec<String>>,
) -> String {
    let key = format!("catalog_component_{name}");
    let Some(raw) = defs.get(&key) else {
        return format!("{name}()");
    };
    let def = resolve_node(defs, raw);
    let mut parts = vec![def];
    if let Some(all_of) = def.get("allOf").and_then(Value::as_array) {
        for part in all_of {
            parts.push(resolve_node(defs, part));
        }
    }
    let required = parts
        .iter()
        .filter_map(|part| part.get("required").and_then(Value::as_array))
        .flatten()
        .filter_map(Value::as_str)
        .collect();
    let props: Vec<String> = parts
        .iter()
        .flat_map(|part| props_text(part, &required, told))
        .collect();
    format!("{name}({})", props.join(","))
}

fn build_catalog_index() -> CatalogIndex {
    let catalog: Value = serde_json::from_str(CATALOG_JSON).expect("a2ui-catalog.json is valid");
    let schema: Value = serde_json::from_str(SCHEMA_JSON).expect("a2ui-schema.json is valid");
    let defs = schema
        .get("$defs")
        .and_then(Value::as_object)
        .expect("a2ui-schema.json has $defs");

    let mut common_keys = HashSet::new();
    if let Some(common) = defs.get("ComponentCommon") {
        collect_declared_keys(defs, common, &mut common_keys);
    }

    let mut component_names = Vec::new();
    let mut components = HashMap::new();
    let mut told = HashMap::new();
    if let Some(cat_components) = catalog.get("components").and_then(Value::as_object) {
        for name in cat_components.keys() {
            component_names.push(name.clone());
            let mut allowed_keys = common_keys.clone();
            let mut required_set = BTreeSet::new();
            let mut enum_props = HashMap::new();
            let mut refs = Vec::new();
            if let Some(def) = defs.get(&format!("catalog_component_{name}")) {
                collect_declared_keys(defs, def, &mut allowed_keys);
                collect_required_and_enums(defs, def, &mut required_set, &mut enum_props);
                let mut path = Vec::new();
                collect_ref_paths(def, &mut path, &mut refs);
                refs.retain(|r| r.path.first().map(String::as_str) != Some("id"));
            }
            let summary_line = build_component_line(defs, name, &mut told);
            components.insert(
                name.clone(),
                ComponentMeta {
                    allowed_keys,
                    required_keys: required_set.into_iter().collect(),
                    enum_props,
                    refs,
                    summary_line,
                },
            );
        }
    }

    let mut function_names = Vec::new();
    let mut function_args = HashMap::new();
    if let Some(cat_functions) = catalog.get("functions").and_then(Value::as_object) {
        for (name, def) in cat_functions {
            function_names.push(name.clone());
            let mut args = HashSet::new();
            if let Some(args_node) = def.get("properties").and_then(|p| p.get("args")) {
                collect_declared_keys(defs, args_node, &mut args);
            }
            function_args.insert(name.clone(), args);
        }
    }
    let mut index_args = HashSet::new();
    if let Some(args_node) = defs
        .get("IndexSystemFunction")
        .and_then(|n| n.get("properties"))
        .and_then(|p| p.get("args"))
    {
        collect_declared_keys(defs, args_node, &mut index_args);
    }
    function_args.insert("@index".to_owned(), index_args);

    let component_lines: Vec<&str> = component_names
        .iter()
        .filter_map(|name| components.get(name).map(|m| m.summary_line.as_str()))
        .collect();
    let example = json!([{
        "version": "1.0",
        "createSurface": {
            "surfaceId": "q",
            "components": [
                { "id": "root", "component": "Column", "children": ["c", "go"] },
                { "id": "c", "component": "TextField", "label": "City", "value": { "@path": "/city" } },
                { "id": "go", "component": "Button", "child": "t",
                  "action": { "event": { "name": "go", "context": { "city": { "@path": "/city" } } } } },
                { "id": "t", "component": "Text", "text": "Go" }
            ],
            "dataModel": { "city": "" }
        }
    }]);
    let description = [
        "Prefer momo_ui for inline visuals. Use gui_visualize for custom HTML.",
        // Every chat's Tools section holds the whole hint; what names the components is the list below.
        A2UI_USE_HINT.split(" Use (").next().unwrap_or_default(),
        r#""version":"1.0" + createSurface, updateComponents, updateDataModel or deleteSurface. Flat components, one root, child ids (letters, digits, _)."#,
        "Only event buttons wait, returning resolved context and, with createSurface.sendDataModel, the model.",
        "Unique surfaceId per session. Update only in the creating turn. Never request passwords or other secrets. Answers stay in session.",
        &format!("Components (* required, [entry fields], options listed once, File/Media/ImageCompare local only, Diff: before+after, patch or diff): {}.", component_lines.join(";")),
        &format!(
            r#"Functions in values or @checks [{{condition,message}}] via {{"@call":name,"args":{{...}}}}: {},@index."#,
            function_names.join(",")
        ),
        &format!("Example: {example}"),
    ]
    .join("\n");

    CatalogIndex {
        component_names,
        components,
        function_names,
        function_args,
        description,
    }
}

/// When to reach for the tool, so a reply that shows progress, figures or a comparison draws them instead of a markdown
/// table (the bridge's `A2UI_USE_HINT`, `modes/a2ui-contracts.ts`). A bot's owner-approval question stays on `momo_item`.
pub const A2UI_USE_HINT: &str = "Main and bot chats only. Use unprompted when clearer than prose. Show local images inline. Make Column, Row or the content root. Skip the outer Card. Compare two images (before/after screenshots) in one (ImageCompare) slider, never two Images. Use (Progress), (Stat), (KeyValue), (Table), (Chart), (Steps), (Accordion), (Gallery), (FileTree), (Diagram), (Media), (File), (Diff), .glb/.stl/.obj files (Model3D), (ChoicePicker, TextField) or grouped items (Card). In bot chats use this for status and lookups, momo_item for owner approvals. In replies, describe what you show. If naming the tool, say momo_ui. Never mention internal protocols.";

/// Tool schema exposed on the Momo MCP server (`hostTools`) and Direct API (`native_tools`).
pub fn a2ui_tool_schema() -> ToolSchema {
    ToolSchema {
        name: A2UI_MCP_TOOL.to_owned(),
        description: CATALOG.description.clone(),
        input_schema: json!({
            "type": "object",
            "properties": {
                "messages": {
                    "type": "array",
                    "items": { "type": "object" },
                    "description": "Applied in order"
                }
            },
            "required": ["messages"],
            "additionalProperties": false
        }),
    }
}

/// Recognize direct calls and Momo's own MCP names in transcripts. A suffix alone can belong to another server.
pub fn is_a2ui_tool_name(name: &str) -> bool {
    let name = name.strip_prefix("MCP Tool ").unwrap_or(name);
    let name = name.strip_prefix("default_api:").unwrap_or(name);
    let tool = [
        "mcp__momo__",
        "mcp__momo_",
        "mcp_momo__",
        "mcp_momo_",
        "momo/",
        "momo:",
    ]
    .into_iter()
    .find_map(|prefix| name.strip_prefix(prefix))
    .unwrap_or(name);
    is_momo_ui(tool) || tool == A2UI_BRIDGE_TOOL
}

/// MCP dispatcher tools that carry another server's call (Antigravity CLI's `call_mcp_tool`).
const MCP_DISPATCH_TOOLS: [&str; 3] = ["call_mcp_tool", "default_api:call_mcp_tool", "MCP Tool"];
/// The MCP server name Momo's tools are registered under.
const MOMO_MCP_SERVER: &str = "momo";

/// Resolves a direct A2UI call or an MCP dispatcher call (`call_mcp_tool` with `ServerName: "momo"`,
/// `ToolName: "momo_ui"`, `Arguments`) to the A2UI arguments it carries; `None` when the call is not
/// Momo's A2UI tool. Mirrors `a2uiToolArgs` in `a2ui-contracts.ts`: a dispatcher's `Arguments` may be a
/// JSON string, and arguments that are missing or do not parse yet resolve to `{}` so a recognized call
/// stays recognized while they stream.
pub fn a2ui_tool_args(name: &str, args: Option<&Value>) -> Option<Value> {
    // ACP uses the display title as the call name. Even a named title may carry a dispatcher envelope.
    let named = is_a2ui_tool_name(name);
    if !named && !MCP_DISPATCH_TOOLS.contains(&name) {
        return None;
    }
    let Some(args) = args.and_then(Value::as_object) else {
        return named.then(|| json!({}));
    };
    if args
        .get("ServerName")
        .is_some_and(|server| server != MOMO_MCP_SERVER)
        || ((!named || args.contains_key("ToolName"))
            && !args
                .get("ToolName")
                .and_then(Value::as_str)
                .is_some_and(is_a2ui_tool_name))
    {
        return None;
    }
    let payload = match args.get("Arguments") {
        Some(Value::String(raw)) => serde_json::from_str::<Value>(raw).unwrap_or(Value::Null),
        Some(other) => other.clone(),
        None => return Some(Value::Object(args.clone())),
    };
    Some(if payload.is_object() {
        payload
    } else {
        json!({})
    })
}

/// Whether a tool call (name and arguments) is Momo's A2UI tool, directly or through an MCP dispatcher.
pub fn is_a2ui_tool_call(name: &str, args: Option<&Value>) -> bool {
    a2ui_tool_args(name, args).is_some()
}

/// Escapes HTML attribute characters matching `a2ui-contracts.ts` `escapeAttribute`.
fn escape_attribute(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('"', "&quot;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

/// Builds the exact stock html-form marker that `A2uiRenderer` and `ExtensionDialog` recognize.
pub fn a2ui_marker_form(marker_id: &str) -> String {
    format!(
        r#"<form {A2UI_MARKER_ATTRIBUTE}="{}"><p>The agent is waiting for your answer in the form above.</p><textarea name="{A2UI_ANSWER_FIELD}" maxlength="{A2UI_ANSWER_MAX_CHARS}"></textarea></form>"#,
        escape_attribute(marker_id)
    )
}

/// The marker a form request's html carries when it is an A2UI marker form (`a2uiMarkerToolCallId` in
/// `a2ui-contracts.ts`): the tool call (or `surface:` fallback) the card waits for, unescaped; `None` for any other form.
pub fn a2ui_marker_id(html: &str) -> Option<String> {
    let rest = html.strip_prefix(&format!("<form {A2UI_MARKER_ATTRIBUTE}=\""))?;
    let end = rest.find('"')?;
    rest[end..].starts_with("\">").then(|| {
        rest[..end]
            .replace("&quot;", "\"")
            .replace("&lt;", "<")
            .replace("&gt;", ">")
            .replace("&amp;", "&")
    })
}

/// Builds a fallback surface-based marker when an MCP call arrives before `ToolCallStarted`.
pub fn a2ui_surface_marker(surface_id: &str) -> String {
    format!("{A2UI_SURFACE_MARKER_PREFIX}{surface_id}")
}

/// Checks Unicode UAX #31 identifier syntax (`^[\p{XID_Start}_][\p{XID_Continue}]*$`).
pub fn is_uax31_ident(s: &str) -> bool {
    let mut chars = s.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    let xid_start = CodePointSetData::new::<XidStart>();
    let xid_continue = CodePointSetData::new::<XidContinue>();
    if first != '_' && !xid_start.contains(first) {
        return false;
    }
    chars.all(|c| xid_continue.contains(c))
}

fn pointer(parts: &[String]) -> String {
    let mut out = String::new();
    for part in parts {
        out.push('/');
        out.push_str(&part.replace('~', "~0").replace('/', "~1"));
    }
    out
}

fn byte_length(value: &Value) -> usize {
    serde_json::to_string(value).map_or(0, |s| s.len())
}

fn pointer_tokens(path: Option<&str>) -> Vec<String> {
    path.unwrap_or("/")
        .split('/')
        .skip(1)
        .filter(|t| !t.is_empty())
        .map(|t| t.replace("~1", "/").replace("~0", "~"))
        .collect()
}

fn is_unsafe_path(path: Option<&str>) -> bool {
    pointer_tokens(path)
        .iter()
        .any(|t| UNSAFE_KEYS.contains(&t.as_str()))
}

fn set_at(root: Value, path: Option<&str>, value: Value) -> Value {
    let tokens = pointer_tokens(path);
    if tokens.iter().any(|t| UNSAFE_KEYS.contains(&t.as_str())) {
        return root;
    }
    if tokens.is_empty() {
        return if value.is_null() { json!({}) } else { value };
    }
    let mut top = match root {
        Value::Object(map) => Value::Object(map),
        _ => json!({}),
    };
    let mut current = &mut top;
    for (idx, token) in tokens.iter().enumerate() {
        let last = idx == tokens.len() - 1;
        match current {
            Value::Array(arr) => {
                let Ok(at) = token.parse::<usize>() else {
                    break;
                };
                if last {
                    if value.is_null() {
                        if at < arr.len() {
                            arr.remove(at);
                        }
                    } else {
                        if at >= arr.len() {
                            arr.resize(at + 1, Value::Null);
                        }
                        arr[at] = value;
                    }
                    break;
                }
                if at >= arr.len() {
                    arr.resize(at + 1, json!({}));
                }
                if !arr[at].is_object() && !arr[at].is_array() {
                    arr[at] = json!({});
                }
                current = &mut arr[at];
            }
            Value::Object(map) => {
                if last {
                    if value.is_null() {
                        map.remove(token);
                    } else {
                        map.insert(token.clone(), value);
                    }
                    break;
                }
                let entry = map.entry(token.clone()).or_insert_with(|| json!({}));
                if !entry.is_object() && !entry.is_array() {
                    *entry = json!({});
                }
                current = entry;
            }
            _ => break,
        }
    }
    top
}

struct Surface {
    components: BTreeMap<String, Map<String, Value>>,
    data_model: Value,
}

fn body_of(envelope: &Value) -> Option<(&'static str, &Map<String, Value>, String)> {
    let obj = envelope.as_object()?;
    let kind = KINDS.iter().copied().find(|k| obj.contains_key(*k))?;
    let body = obj.get(kind)?.as_object()?;
    let id = body.get("surfaceId")?.as_str()?.to_owned();
    Some((kind, body, id))
}

fn apply_envelope(
    envelope: &Value,
    turn: &mut HashMap<String, Surface>,
    alive: &mut HashSet<String>,
) {
    let Some((kind, body, id)) = body_of(envelope) else {
        return;
    };
    match kind {
        "createSurface" => {
            alive.insert(id.clone());
            let mut surface = Surface {
                components: BTreeMap::new(),
                data_model: body.get("dataModel").cloned().unwrap_or_else(|| json!({})),
            };
            if let Some(comps) = body.get("components").and_then(Value::as_array) {
                for comp in comps {
                    if let Some(map) = comp.as_object()
                        && let Some(cid) = map.get("id").and_then(Value::as_str)
                    {
                        surface.components.insert(cid.to_owned(), map.clone());
                    }
                }
            }
            turn.insert(id, surface);
        }
        "deleteSurface" => {
            alive.remove(&id);
            turn.remove(&id);
        }
        "updateComponents" => {
            if let Some(surface) = turn.get_mut(&id)
                && let Some(comps) = body.get("components").and_then(Value::as_array)
            {
                for comp in comps {
                    if let Some(map) = comp.as_object()
                        && let Some(cid) = map.get("id").and_then(Value::as_str)
                    {
                        surface.components.insert(cid.to_owned(), map.clone());
                    }
                }
            }
        }
        "updateDataModel" => {
            if let Some(surface) = turn.get_mut(&id) {
                let path = body.get("path").and_then(Value::as_str);
                let val = body.get("value").cloned().unwrap_or(Value::Null);
                let prev = std::mem::replace(&mut surface.data_model, json!({}));
                surface.data_model = set_at(prev, path, val);
            }
        }
        _ => {}
    }
}

fn child_refs(component: &Map<String, Value>) -> Vec<(Option<String>, Vec<String>)> {
    let Some(kind) = component.get("component").and_then(Value::as_str) else {
        return Vec::new();
    };
    let Some(meta) = CATALOG.components.get(kind) else {
        return Vec::new();
    };
    let mut refs = Vec::new();
    let root_val = Value::Object(component.clone());

    fn walk(
        value: &Value,
        rest: &[String],
        at: &mut Vec<String>,
        list: bool,
        out: &mut Vec<(Option<String>, Vec<String>)>,
    ) {
        if rest.is_empty() {
            if !list {
                out.push((value.as_str().map(str::to_owned), at.clone()));
            } else if let Some(arr) = value.as_array() {
                for (index, item) in arr.iter().enumerate() {
                    at.push(index.to_string());
                    out.push((item.as_str().map(str::to_owned), at.clone()));
                    at.pop();
                }
            } else if let Some(obj) = value.as_object() {
                at.push("componentId".to_owned());
                out.push((
                    obj.get("componentId")
                        .and_then(Value::as_str)
                        .map(str::to_owned),
                    at.clone(),
                ));
                at.pop();
            }
            return;
        }
        let head = &rest[0];
        let tail = &rest[1..];
        if head == "*" {
            if let Some(arr) = value.as_array() {
                for (index, item) in arr.iter().enumerate() {
                    at.push(index.to_string());
                    walk(item, tail, at, list, out);
                    at.pop();
                }
            }
        } else if let Some(obj) = value.as_object()
            && let Some(next) = obj.get(head)
        {
            at.push(head.clone());
            walk(next, tail, at, list, out);
            at.pop();
        }
    }

    for r in &meta.refs {
        let mut at = Vec::new();
        walk(&root_val, &r.path, &mut at, r.list, &mut refs);
    }
    refs
}

fn check_calls(value: &Value, path: &mut Vec<String>, report: &mut dyn FnMut(&[String], String)) {
    match value {
        Value::Array(arr) => {
            for (index, item) in arr.iter().enumerate() {
                path.push(index.to_string());
                check_calls(item, path, report);
                path.pop();
            }
        }
        Value::Object(map) => {
            if let Some(call_val) = map.get("@call") {
                match call_val.as_str() {
                    Some(name) => {
                        if let Some(allowed_args) = CATALOG.function_args.get(name) {
                            for (key, val) in map {
                                if key == "@call" || key == "args" {
                                    continue;
                                }
                                if key == "catalogId" && name != "@index" {
                                    if val.as_str() != Some(A2UI_CATALOG_ID) {
                                        path.push(key.clone());
                                        report(path, CATALOG_ERROR.to_owned());
                                        path.pop();
                                    }
                                    continue;
                                }
                                path.push(key.clone());
                                report(
                                    path,
                                    format!(r#"Function call "{name}" takes no "{key}" property."#),
                                );
                                path.pop();
                            }
                            if let Some(args_val) = map.get("args") {
                                if let Some(args_map) = args_val.as_object() {
                                    for key in args_map.keys() {
                                        if !allowed_args.contains(key) {
                                            path.push("args".to_owned());
                                            path.push(key.clone());
                                            report(
                                                path,
                                                format!(r#""{name}" takes no argument "{key}"."#),
                                            );
                                            path.pop();
                                            path.pop();
                                        }
                                    }
                                    if name == "openUrl"
                                        && let Some(url_str) =
                                            args_map.get("url").and_then(Value::as_str)
                                        && !is_http_url(url_str)
                                    {
                                        path.push("args".to_owned());
                                        path.push("url".to_owned());
                                        report(
                                            path,
                                            "openUrl opens only an http(s) address.".to_owned(),
                                        );
                                        path.pop();
                                        path.pop();
                                    }
                                } else {
                                    path.push("args".to_owned());
                                    report(path, format!(r#""{name}" args must be an object."#));
                                    path.pop();
                                }
                            }
                        } else {
                            path.push("@call".to_owned());
                            report(
                                path,
                                format!(
                                    r#"Unknown function "{name}". Momo runs: {}, @index."#,
                                    CATALOG.function_names.join(", ")
                                ),
                            );
                            path.pop();
                        }
                    }
                    None => {
                        path.push("@call".to_owned());
                        report(path, "@call must be a function name string.".to_owned());
                        path.pop();
                    }
                }
            }
            for (key, item) in map {
                path.push(key.clone());
                check_calls(item, path, report);
                path.pop();
            }
        }
        _ => {}
    }
}

/// What an agent is told when `ImageCompare.before` or `after` is no picture this computer holds (the bridge's
/// `IMAGE_COMPARE_MESSAGE`).
pub const IMAGE_COMPARE_MESSAGE: &str = "ImageCompare lays two local pictures over each other: use an absolute path, a session-relative path or a file:// URL. Web addresses are never loaded.";

/// The slider can only draw pictures it may read (`isComparableImage` in `a2ui-rich-contracts.ts`).
fn is_comparable_image(url: &str) -> bool {
    let url = js_trim(url).to_ascii_lowercase();
    !url.is_empty()
        && !["http://", "https://", "//"]
            .iter()
            .any(|web| url.starts_with(web))
}

/// What an agent is told when `Model3D.url` names anything but a model file (the bridge's `MODEL3D_URL_MESSAGE`).
pub const MODEL3D_URL_MESSAGE: &str = "Model3D.url must name a .glb, .gltf, .obj, .fbx, .stl, .ply or .dae file: an absolute path, a file:// URL or an https:// URL.";

/// The model formats the viewer reads, each by its file suffix (the bridge's `MODEL3D_FORMATS`).
pub const MODEL3D_FORMATS: [&str; 7] = ["glb", "gltf", "obj", "fbx", "stl", "ply", "dae"];

/// The model format a reference names by its suffix (`model3dFormat` in `a2ui-model3d-contracts.ts`).
/// A URL's query and fragment are not part of its path; in a plain path `?` and `#` are file name characters.
pub fn model3d_format(url: &str) -> Option<&'static str> {
    let is_scheme = |scheme: &str| {
        let mut chars = scheme.chars();
        chars.next().is_some_and(|c| c.is_ascii_alphabetic())
            && chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '.' | '-'))
    };
    let after_scheme = match url.split_once(':') {
        Some((scheme, rest)) if is_scheme(scheme) => rest,
        _ => url,
    };
    let path = if after_scheme.starts_with("//") {
        url.split(['?', '#']).next().unwrap_or(url)
    } else {
        url
    };
    // The suffix is what follows the last dot, letters only, as the bridge's rule reads it.
    let (_, suffix) = path.rsplit_once('.')?;
    MODEL3D_FORMATS
        .into_iter()
        .find(|format| suffix.eq_ignore_ascii_case(format))
}

/// Match a2uiLocalPath in a2ui-rich-contracts.ts. Check the original path before any URL
/// normalization could erase traversal. Workspace access still belongs to the session host.
fn local_asset_path(value: &str) -> Option<String> {
    let value = js_trim(value);
    let file_path = ["file://", "file://localhost"].iter().find_map(|prefix| {
        let (head, path) = value.split_at_checked(prefix.len())?;
        (head.eq_ignore_ascii_case(prefix) && path.starts_with('/')).then_some(path)
    });
    // decodeURIComponent once, including encoded separators. Reject bad escapes and invalid UTF-8.
    let mut parts = file_path.unwrap_or(value).split('%');
    let mut bytes = parts.next().unwrap_or_default().as_bytes().to_vec();
    for part in parts {
        let (hex, rest) = part.split_at_checked(2)?;
        let byte = u8::from_str_radix(hex, 16).ok()?;
        if hex.starts_with('+') {
            return None;
        }
        bytes.push(byte);
        bytes.extend_from_slice(rest.as_bytes());
    }
    let decoded = String::from_utf8(bytes).ok()?;
    let path = js_trim(&decoded).replace('\\', "/");
    if path.is_empty() || path.starts_with("//") || decoded.chars().any(char::is_control) {
        return None;
    }
    let candidate = if file_path.is_some() {
        path.strip_prefix('/').unwrap_or(&path)
    } else {
        &path
    };
    let (path, rest) = match candidate.as_bytes() {
        [drive, b':', b'/', ..]
            if drive.is_ascii_alphabetic() && !candidate[3..].starts_with('/') =>
        {
            (candidate, &candidate[3..])
        }
        _ => (path.as_str(), candidate),
    };
    (!rest.contains(':')
        && !rest
            .split('/')
            .any(|p| p.trim_end_matches(is_js_space) == ".."))
    .then(|| path.to_owned())
}

pub(super) fn is_http_url(url: &str) -> bool {
    let lower = url.to_ascii_lowercase();
    let rest = if let Some(r) = lower.strip_prefix("https://") {
        r
    } else if let Some(r) = lower.strip_prefix("http://") {
        r
    } else {
        return false;
    };
    let host = rest.split('/').next().unwrap_or("");
    !host.is_empty() && !host.chars().any(char::is_whitespace)
}

fn check_metadata(value: &Value, path: &[String], report: &mut dyn FnMut(&[String], String)) {
    let Some(map) = value.as_object() else {
        report(path, "Metadata must be an object.".to_owned());
        return;
    };
    for (key, extensions) in map {
        let mut child = path.to_vec();
        child.push(key.clone());
        if key != "extensions" {
            report(
                &child,
                format!(r#"Metadata holds only "extensions", not "{key}"."#),
            );
            continue;
        }
        let Some(ext_map) = extensions.as_object() else {
            report(&child, "Extensions must be an object.".to_owned());
            continue;
        };
        for name in ext_map.keys() {
            if !is_uax31_ident(name) {
                let mut ext_path = child.clone();
                ext_path.push(name.clone());
                report(
                    &ext_path,
                    format!(r#"Extension name "{name}" is not a Unicode identifier."#),
                );
            }
        }
    }
}

fn check_action(action: &Value, base: &[String], report: &mut dyn FnMut(&[String], String)) {
    let Some(map) = action.as_object() else {
        report(base, "Button action must be an object.".to_owned());
        return;
    };
    let has_event = map.contains_key("event");
    let has_fn = map.contains_key("functionCall");
    if has_event == has_fn || map.len() != 1 {
        report(
            base,
            r#"Button action must have exactly one of "event" or "functionCall"."#.to_owned(),
        );
        return;
    }
    if let Some(event) = map.get("event") {
        let mut ep = base.to_vec();
        ep.push("event".to_owned());
        let Some(emap) = event.as_object() else {
            report(&ep, "action.event must be an object.".to_owned());
            return;
        };
        if !emap
            .get("name")
            .and_then(Value::as_str)
            .is_some_and(|s| !s.is_empty())
        {
            let mut np = ep.clone();
            np.push("name".to_owned());
            report(
                &np,
                "action.event.name must be a non-empty string.".to_owned(),
            );
        }
        if let Some(ctx) = emap.get("context")
            && !ctx.is_object()
        {
            let mut cp = ep.clone();
            cp.push("context".to_owned());
            report(&cp, "action.event.context must be an object.".to_owned());
        }
        for key in emap.keys() {
            if !matches!(key.as_str(), "name" | "context" | "userMessage") {
                let mut kp = ep.clone();
                kp.push(key.clone());
                report(&kp, format!(r#"action.event has no property "{key}"."#));
            }
        }
    } else if let Some(func) = map.get("functionCall") {
        let mut fp = base.to_vec();
        fp.push("functionCall".to_owned());
        if !func.as_object().is_some_and(|f| f.contains_key("@call")) {
            report(
                &fp,
                r#"action.functionCall must be a {"@call": ...} object."#.to_owned(),
            );
        }
    }
}

fn check_components(
    components: &Value,
    prefix: &[String],
    surface_id: Option<&str>,
    errors: &mut Vec<A2uiError>,
) {
    let mut local = |sub: &[String], message: String| {
        let mut full = prefix.to_vec();
        full.extend_from_slice(sub);
        errors.push(A2uiError {
            code: "VALIDATION_FAILED".to_owned(),
            surface_id: surface_id.map(str::to_owned),
            path: pointer(&full),
            message,
        });
    };

    let Some(arr) = components.as_array() else {
        local(
            &["components".to_owned()],
            "components must be a non-empty array.".to_owned(),
        );
        return;
    };
    if arr.is_empty() {
        local(
            &["components".to_owned()],
            "components must be a non-empty array.".to_owned(),
        );
        return;
    }

    for (index, item) in arr.iter().enumerate() {
        let comp_path = vec!["components".to_owned(), index.to_string()];
        let Some(comp) = item.as_object() else {
            local(&comp_path, "Each component must be an object.".to_owned());
            continue;
        };
        let kind_val = comp.get("component");
        let Some(kind) = kind_val.and_then(Value::as_str) else {
            let mut p = comp_path.clone();
            p.push("component".to_owned());
            local(
                &p,
                format!(
                    "Unknown component {}. Momo draws: {}.",
                    kind_val.map_or_else(|| "null".to_owned(), Value::to_string),
                    CATALOG.component_names.join(", ")
                ),
            );
            continue;
        };
        let Some(meta) = CATALOG.components.get(kind) else {
            let mut p = comp_path.clone();
            p.push("component".to_owned());
            local(
                &p,
                format!(
                    r#"Unknown component "{kind}". Momo draws: {}."#,
                    CATALOG.component_names.join(", ")
                ),
            );
            continue;
        };
        let id_val = comp.get("id");
        if !id_val.and_then(Value::as_str).is_some_and(is_uax31_ident) {
            let mut p = comp_path.clone();
            p.push("id".to_owned());
            local(
                &p,
                format!(
                    "Component id {} must be an identifier: letters, digits and _, not starting with a digit.",
                    id_val.map_or_else(|| "undefined".to_owned(), Value::to_string)
                ),
            );
        }
        for key in comp.keys() {
            if !meta.allowed_keys.contains(key) {
                let mut p = comp_path.clone();
                p.push(key.clone());
                local(&p, format!(r#"{kind} has no property "{key}"."#));
            }
        }
        for req in &meta.required_keys {
            if !comp.contains_key(req) {
                let mut p = comp_path.clone();
                p.push(req.clone());
                local(&p, format!(r#"{kind} requires property "{req}"."#));
            }
        }
        for (prop, allowed) in &meta.enum_props {
            if let Some(val) = comp.get(prop) {
                let ok = val
                    .as_str()
                    .is_some_and(|s| allowed.iter().any(|candidate| candidate == s));
                if !ok {
                    let mut p = comp_path.clone();
                    p.push(prop.clone());
                    local(
                        &p,
                        format!(r#"{kind}.{prop} must be one of: {}."#, allowed.join(", ")),
                    );
                }
            }
        }
        if let Some(cat) = comp.get("@catalogId")
            && cat.as_str() != Some(A2UI_CATALOG_ID)
        {
            let mut p = comp_path.clone();
            p.push("@catalogId".to_owned());
            local(&p, CATALOG_ERROR.to_owned());
        }
        if let Some(metadata) = comp.get("@metadata") {
            let mut p = comp_path.clone();
            p.push("@metadata".to_owned());
            check_metadata(metadata, &p, &mut local);
        }
        // Security §4: a picture's address MUST be a literal string, never a data binding or function call.
        // `Gallery.images[].url` is the schema's to refuse.
        let pictures: &[&str] = match kind {
            "Image" => &["url"],
            "ImageCompare" => &["before", "after"],
            _ => &[],
        };
        for &key in pictures {
            let message = match comp.get(key) {
                Some(Value::String(url)) if kind == "ImageCompare" && !is_comparable_image(url) => {
                    IMAGE_COMPARE_MESSAGE.to_owned()
                }
                None | Some(Value::String(_)) => continue,
                Some(_) => format!(
                    "{kind}.{key} must be a literal string (data bindings are not allowed for image URLs)."
                ),
            };
            let mut p = comp_path.clone();
            p.push(key.to_owned());
            local(&p, message);
        }
        // Security §4: Model3D.url is a literal string naming a model file; the viewer reads no other file.
        if kind == "Model3D"
            && let Some(url) = comp.get("url")
        {
            let mut p = comp_path.clone();
            p.push("url".to_owned());
            match url.as_str() {
                None => local(
                    &p,
                    "Model3D.url must be a literal string (data bindings are not allowed for model URLs)."
                        .to_owned(),
                ),
                Some(text) if model3d_format(text).is_none() => {
                    local(&p, MODEL3D_URL_MESSAGE.to_owned());
                }
                Some(_) => {}
            }
        }
        // The catalog enforces literal strings and exactly one Diff form. Check their contents here.
        let rich_fields: &[&str] = match kind {
            "File" => &["path"],
            "Media" => &["url"],
            "Diagram" => &["source"],
            "Diff" => &["patch", "diff"],
            _ => &[],
        };
        for &key in rich_fields {
            let Some(text) = comp.get(key).and_then(Value::as_str) else {
                continue;
            };
            let message = match key {
                "path" | "url" if local_asset_path(text).is_none() => {
                    "Use a local file path without parent directory segments."
                }
                "source" | "patch" | "diff" if js_trim(text).is_empty() => {
                    "Expected non-blank text."
                }
                _ => continue,
            };
            let mut p = comp_path.clone();
            p.push(key.to_owned());
            local(&p, message.to_owned());
        }
        // Security §4: Chart series cap (1..=8).
        if kind == "Chart"
            && let Some(series) = comp.get("series")
        {
            let mut p = comp_path.clone();
            p.push("series".to_owned());
            match series.as_array() {
                Some(arr) if (1..=8).contains(&arr.len()) => {}
                _ => local(
                    &p,
                    "Chart.series must be an array of 1 to 8 series.".to_owned(),
                ),
            }
        }
        // Security §4: Table caps (1..=12 columns; at most 200 literal rows, or a data binding).
        if kind == "Table" {
            if let Some(columns) = comp.get("columns")
                && !columns
                    .as_array()
                    .is_some_and(|arr| (1..=12).contains(&arr.len()))
            {
                let mut p = comp_path.clone();
                p.push("columns".to_owned());
                local(
                    &p,
                    "Table.columns must be an array of 1 to 12 columns.".to_owned(),
                );
            }
            if let Some(rows) = comp.get("rows") {
                let ok = match rows {
                    Value::Array(arr) => arr.len() <= 200 && arr.iter().all(Value::is_object),
                    Value::Object(map) => {
                        map.len() == 1 && map.get("@path").is_some_and(Value::is_string)
                    }
                    _ => false,
                };
                if !ok {
                    let mut p = comp_path.clone();
                    p.push("rows".to_owned());
                    local(
                        &p,
                        r#"Table.rows must be an array of at most 200 row objects or {"@path": ...}."#
                            .to_owned(),
                    );
                }
            }
        }
        // Button action shape.
        if kind == "Button"
            && let Some(action) = comp.get("action")
        {
            let mut p = comp_path.clone();
            p.push("action".to_owned());
            check_action(action, &p, &mut local);
        }
        // Validate every `@call` nested inside the component.
        let mut call_path = comp_path.clone();
        check_calls(item, &mut call_path, &mut local);
    }
    check_component_schemas(arr, prefix, surface_id, errors);
}

/// Each catalog component against its own schema (`ComponentCommon` and `catalog_component_<type>`), as the bridge
/// does with stock's validator: the `Dynamic*` value shapes, `@checks`, function calls and inner fields such as
/// `Chart.series[].values`, `Tabs.tabs[].child` or `ChoicePicker.options[].value`. A place the checks above already
/// named (or one inside or around it) is not named twice.
fn check_component_schemas(
    components: &[Value],
    prefix: &[String],
    surface_id: Option<&str>,
    errors: &mut Vec<A2uiError>,
) {
    let validator = schema::Validator::new(&SCHEMA_DEFS);
    let told = |errors: &[A2uiError], at: &str| {
        let nested = |outer: &str, inner: &str| {
            inner == outer
                || inner
                    .strip_prefix(outer)
                    .is_some_and(|rest| rest.starts_with('/'))
        };
        errors
            .iter()
            .any(|e| nested(&e.path, at) || nested(at, &e.path))
    };
    for (index, item) in components.iter().enumerate() {
        let Some(comp) = item.as_object() else {
            continue;
        };
        let Some(kind) = comp.get("component").and_then(Value::as_str) else {
            continue;
        };
        let Some(own) = SCHEMA_DEFS.get(&format!("catalog_component_{kind}")) else {
            continue;
        };
        if !CATALOG.components.contains_key(kind) {
            continue;
        }
        // Metadata extension keys are the UAX #31 check's above.
        let mut rest = comp.clone();
        rest.remove("@metadata");
        let rest = Value::Object(rest);
        let mut issues = Vec::new();
        if let Some(common) = SCHEMA_DEFS.get("ComponentCommon") {
            issues.extend(validator.issues(common, &rest));
        }
        issues.extend(validator.issues(own, &rest));
        for issue in schema::pick_issues(issues) {
            let mut full = prefix.to_vec();
            full.extend(["components".to_owned(), index.to_string()]);
            full.extend(issue.path);
            let at = pointer(&full);
            if told(errors, &at) {
                continue;
            }
            errors.push(A2uiError {
                code: "VALIDATION_FAILED".to_owned(),
                surface_id: surface_id.map(str::to_owned),
                path: at,
                message: format!("{kind}: {}", issue.message),
            });
        }
    }
}

fn check_envelope(envelope: &Value, index: usize, errors: &mut Vec<A2uiError>) {
    let base = vec!["messages".to_owned(), index.to_string()];
    let report =
        |errors: &mut Vec<A2uiError>, sub: &[String], message: String, surface_id: Option<&str>| {
            let mut full = base.clone();
            full.extend_from_slice(sub);
            errors.push(A2uiError {
                code: "VALIDATION_FAILED".to_owned(),
                surface_id: surface_id.map(str::to_owned),
                path: pointer(&full),
                message,
            });
        };

    let Some(map) = envelope.as_object() else {
        report(
            errors,
            &[],
            "Each message must be an object.".to_owned(),
            None,
        );
        return;
    };
    if map.contains_key("callRendererFunction") {
        report(
            errors,
            &["callRendererFunction".to_owned()],
            "Momo runs no renderer function for the agent; send only surface messages.".to_owned(),
            None,
        );
        return;
    }
    if map.contains_key("agentFunctionResponse") {
        report(
            errors,
            &["agentFunctionResponse".to_owned()],
            "Momo's surfaces call no agent function; there is nothing to answer.".to_owned(),
            None,
        );
        return;
    }
    if V08_KINDS.iter().any(|k| map.contains_key(*k)) {
        report(
            errors,
            &[],
            "This is v0.8. Send v1.0 messages: createSurface, updateComponents, updateDataModel, deleteSurface."
                .to_owned(),
            None,
        );
        return;
    }
    if map.get("version").and_then(Value::as_str) != Some("1.0") {
        report(
            errors,
            &["version".to_owned()],
            r#"Every message needs "version": "1.0"."#.to_owned(),
            None,
        );
        return;
    }
    let present: Vec<&str> = KINDS
        .iter()
        .copied()
        .filter(|k| map.contains_key(*k))
        .collect();
    if present.len() != 1 || map.len() != 2 {
        report(
            errors,
            &[],
            format!("A message holds exactly one of {}.", KINDS.join(", ")),
            None,
        );
        return;
    }
    let kind = present[0];
    let Some(body) = map.get(kind).and_then(Value::as_object) else {
        report(
            errors,
            &[kind.to_owned()],
            format!("{kind} must be an object."),
            None,
        );
        return;
    };
    let surface_id = body.get("surfaceId").and_then(Value::as_str);
    if !surface_id.is_some_and(|s| !s.is_empty()) {
        report(
            errors,
            &[kind.to_owned(), "surfaceId".to_owned()],
            format!("{kind}.surfaceId must be a non-empty string."),
            None,
        );
        return;
    }

    let allowed_body_keys: &[&str] = match kind {
        "createSurface" => &[
            "surfaceId",
            "catalogId",
            "components",
            "dataModel",
            "sendDataModel",
            "metadata",
        ],
        "updateComponents" => &["surfaceId", "components"],
        "updateDataModel" => &["surfaceId", "path", "value"],
        "deleteSurface" => &["surfaceId"],
        _ => &[],
    };
    for key in body.keys() {
        if !allowed_body_keys.contains(&key.as_str()) {
            report(
                errors,
                &[kind.to_owned(), key.clone()],
                format!(r#"{kind} has no property "{key}"."#),
                surface_id,
            );
        }
    }

    match kind {
        "createSurface" => {
            if let Some(cat) = body.get("catalogId")
                && cat.as_str() != Some(A2UI_CATALOG_ID)
            {
                report(
                    errors,
                    &[kind.to_owned(), "catalogId".to_owned()],
                    CATALOG_ERROR.to_owned(),
                    surface_id,
                );
            }
            if let Some(send_dm) = body.get("sendDataModel")
                && !send_dm.is_boolean()
            {
                report(
                    errors,
                    &[kind.to_owned(), "sendDataModel".to_owned()],
                    "sendDataModel must be a boolean.".to_owned(),
                    surface_id,
                );
            }
            if let Some(dm) = body.get("dataModel")
                && !dm.is_object()
            {
                report(
                    errors,
                    &[kind.to_owned(), "dataModel".to_owned()],
                    "dataModel must be an object.".to_owned(),
                    surface_id,
                );
            }
            if let Some(metadata) = body.get("metadata") {
                let mut local = |sub: &[String], message: String| {
                    report(errors, sub, message, surface_id);
                };
                check_metadata(
                    metadata,
                    &[kind.to_owned(), "metadata".to_owned()],
                    &mut local,
                );
            }
            if let Some(components) = body.get("components") {
                let mut prefix = base.clone();
                prefix.push(kind.to_owned());
                check_components(components, &prefix, surface_id, errors);
            }
        }
        "updateComponents" => {
            let Some(components) = body.get("components") else {
                report(
                    errors,
                    &[kind.to_owned(), "components".to_owned()],
                    "updateComponents requires components.".to_owned(),
                    surface_id,
                );
                return;
            };
            let mut prefix = base.clone();
            prefix.push(kind.to_owned());
            check_components(components, &prefix, surface_id, errors);
        }
        "updateDataModel" => {
            if !body.contains_key("value") {
                report(
                    errors,
                    &[kind.to_owned(), "value".to_owned()],
                    "updateDataModel requires value.".to_owned(),
                    surface_id,
                );
            }
            if let Some(path_val) = body.get("path") {
                match path_val.as_str() {
                    Some(p) if is_unsafe_path(Some(p)) => {
                        report(
                            errors,
                            &[kind.to_owned(), "path".to_owned()],
                            "A data model path cannot step through __proto__, constructor or prototype."
                                .to_owned(),
                            surface_id,
                        );
                    }
                    Some(p) if !p.is_empty() && !p.starts_with('/') => {
                        report(
                            errors,
                            &[kind.to_owned(), "path".to_owned()],
                            "updateDataModel.path must be a JSON Pointer starting with '/'."
                                .to_owned(),
                            surface_id,
                        );
                    }
                    Some(_) => {}
                    None => {
                        report(
                            errors,
                            &[kind.to_owned(), "path".to_owned()],
                            "updateDataModel.path must be a string.".to_owned(),
                            surface_id,
                        );
                    }
                }
            }
        }
        "deleteSurface" => {}
        _ => {}
    }
}

fn check_surface(id: &str, surface: &Surface, errors: &mut Vec<A2uiError>) {
    let push = |errors: &mut Vec<A2uiError>, path: String, message: String, code: &str| {
        errors.push(A2uiError {
            code: code.to_owned(),
            surface_id: Some(id.to_owned()),
            path,
            message,
        });
    };
    if surface.components.len() > MAX_COMPONENTS {
        push(
            errors,
            String::new(),
            format!(
                "Surface {id} has {} components; at most {MAX_COMPONENTS}.",
                surface.components.len()
            ),
            "VALIDATION_FAILED",
        );
    }
    if byte_length(&surface.data_model) > MAX_DATA_MODEL_BYTES {
        push(
            errors,
            String::new(),
            format!(
                "Surface {id}'s data model is over {} KB.",
                MAX_DATA_MODEL_BYTES / 1024
            ),
            "VALIDATION_FAILED",
        );
    }
    if !surface.components.contains_key("root") {
        push(
            errors,
            String::new(),
            format!(
                r#"Surface {id} has no component with id "root"; it is what the surface shows."#
            ),
            "INTEGRITY_ERROR",
        );
        return;
    }
    for (component_id, component) in &surface.components {
        for (ref_id, ref_path) in child_refs(component) {
            let resolved = ref_id
                .as_deref()
                .is_some_and(|target| surface.components.contains_key(target));
            if !resolved {
                let target_repr = ref_id
                    .as_deref()
                    .map_or_else(|| "null".to_owned(), |s| format!(r#""{s}""#));
                push(
                    errors,
                    format!("/{component_id}/{}", ref_path.join("/")),
                    format!(
                        "{component_id} names child {target_repr}, which this surface does not have."
                    ),
                    "INTEGRITY_ERROR",
                );
            }
        }
    }

    fn visit(
        id: &str,
        surface: &Surface,
        component_id: &str,
        trail: &mut Vec<String>,
        errors: &mut Vec<A2uiError>,
    ) -> bool {
        if trail.iter().any(|seen| seen == component_id) {
            let mut cycle = trail.clone();
            cycle.push(component_id.to_owned());
            errors.push(A2uiError {
                code: "INTEGRITY_ERROR".to_owned(),
                surface_id: Some(id.to_owned()),
                path: format!("/{component_id}"),
                message: format!("Components {} contain each other.", cycle.join(" → ")),
            });
            return false;
        }
        if trail.len() >= MAX_DEPTH {
            errors.push(A2uiError {
                code: "VALIDATION_FAILED".to_owned(),
                surface_id: Some(id.to_owned()),
                path: format!("/{component_id}"),
                message: format!("Surface {id} nests deeper than {MAX_DEPTH} levels."),
            });
            return false;
        }
        let Some(component) = surface.components.get(component_id) else {
            return true;
        };
        trail.push(component_id.to_owned());
        for (ref_id, _) in child_refs(component) {
            if let Some(child_id) = ref_id
                && !visit(id, surface, &child_id, trail, errors)
            {
                trail.pop();
                return false;
            }
        }
        trail.pop();
        true
    }

    let mut trail = Vec::new();
    visit(id, surface, "root", &mut trail, errors);
}

fn has_event_action(surface: &Surface) -> bool {
    surface.components.values().any(|comp| {
        comp.get("action")
            .and_then(Value::as_object)
            .and_then(|a| a.get("event"))
            .is_some_and(Value::is_object)
    })
}

/// Validates envelope shapes and payload caps without session state.
pub fn check_a2ui_messages(messages: Option<&Value>) -> Vec<A2uiError> {
    let mut errors = Vec::new();
    let Some(arr) = messages
        .and_then(Value::as_array)
        .filter(|arr| !arr.is_empty())
    else {
        errors.push(A2uiError {
            code: "VALIDATION_FAILED".to_owned(),
            surface_id: None,
            path: "/messages".to_owned(),
            message: "messages must be a non-empty array of v1.0 messages.".to_owned(),
        });
        return errors;
    };
    if byte_length(messages.unwrap()) > MAX_MESSAGES_BYTES {
        errors.push(A2uiError {
            code: "VALIDATION_FAILED".to_owned(),
            surface_id: None,
            path: "/messages".to_owned(),
            message: format!(
                "messages are over {} KB; send a smaller surface.",
                MAX_MESSAGES_BYTES / 1024
            ),
        });
        return errors;
    }
    for (index, envelope) in arr.iter().enumerate() {
        check_envelope(envelope, index, &mut errors);
        if errors.len() >= MAX_ERRORS {
            break;
        }
    }
    errors.truncate(MAX_ERRORS);
    errors
}

/// Validates a full call against catalog rules, caps, and prior calls on the session branch.
pub fn check_a2ui_call(messages: Option<&Value>, prior: &[PriorCall]) -> CheckResult {
    let shape = check_a2ui_messages(messages);
    if !shape.is_empty() {
        return CheckResult {
            errors: shape,
            touched: Vec::new(),
            interactive: false,
        };
    }
    let Some(arr) = messages.and_then(Value::as_array) else {
        return CheckResult::default();
    };
    if prior.iter().any(|c| c.sibling) {
        return CheckResult {
            errors: vec![A2uiError {
                code: "INTEGRITY_ERROR".to_owned(),
                surface_id: None,
                path: "/messages".to_owned(),
                message: "Send one momo_ui call per message: calls of one message can race each other. Put every surface message in that one call."
                    .to_owned(),
            }],
            touched: Vec::new(),
            interactive: false,
        };
    }

    let mut alive = HashSet::new();
    let mut turn = HashMap::new();
    for call in prior {
        if !call.ok {
            continue;
        }
        let Some(envelopes) = call.messages.as_ref().and_then(Value::as_array) else {
            continue;
        };
        for envelope in envelopes {
            let Some((kind, _, id)) = body_of(envelope) else {
                continue;
            };
            if call.same_turn {
                apply_envelope(envelope, &mut turn, &mut alive);
            } else if kind == "createSurface" {
                alive.insert(id);
            } else if kind == "deleteSurface" {
                alive.remove(&id);
            }
        }
    }

    let mut errors = Vec::new();
    let mut touched_order: Vec<String> = Vec::new();
    let mut touched_set: HashSet<String> = HashSet::new();
    for (index, envelope) in arr.iter().enumerate() {
        let Some((kind, _, id)) = body_of(envelope) else {
            continue;
        };
        let path = format!("/messages/{index}/{kind}/surfaceId");
        if kind == "createSurface" && alive.contains(&id) {
            errors.push(A2uiError {
                code: "INTEGRITY_ERROR".to_owned(),
                surface_id: Some(id.clone()),
                path,
                message: format!(
                    "Surface {id} already exists in this session; use a new surfaceId."
                ),
            });
            continue;
        }
        if kind != "createSurface" && !turn.contains_key(&id) {
            let message = if alive.contains(&id) {
                format!(
                    "Surface {id} belongs to an earlier turn and can no longer change; create a new surface."
                )
            } else {
                format!("There is no surface {id} in this turn; create it first.")
            };
            errors.push(A2uiError {
                code: "INTEGRITY_ERROR".to_owned(),
                surface_id: Some(id),
                path,
                message,
            });
            continue;
        }
        apply_envelope(envelope, &mut turn, &mut alive);
        if kind == "deleteSurface" {
            touched_set.remove(&id);
            touched_order.retain(|s| s != &id);
        } else if touched_set.insert(id.clone()) {
            touched_order.push(id);
        }
    }
    if !errors.is_empty() {
        errors.truncate(MAX_ERRORS);
        return CheckResult {
            errors,
            touched: Vec::new(),
            interactive: false,
        };
    }

    let mut interactive = false;
    for id in &touched_order {
        if let Some(surface) = turn.get(id) {
            check_surface(id, surface, &mut errors);
            if has_event_action(surface) {
                interactive = true;
            }
        }
    }
    if !errors.is_empty() {
        errors.truncate(MAX_ERRORS);
        return CheckResult {
            errors,
            touched: Vec::new(),
            interactive: false,
        };
    }
    CheckResult {
        errors: Vec::new(),
        touched: touched_order,
        interactive,
    }
}

/// Extracts prior A2UI calls from a transcript's `messages` array (`get_messages` shape).
pub fn prior_calls_from_messages(
    messages: &[Value],
    current_call_id: Option<&str>,
) -> Vec<PriorCall> {
    prior_calls(messages, current_call_id, |_| true)
}

/// Only snapshots restored from the matching tool's result can travel to a group.
/// A digest typed in the original call is not permission to send a profile image.
pub(super) fn room_calls(messages: &[Value]) -> Vec<PriorCall> {
    prior_calls(messages, None, check_room_images)
}

fn prior_calls(
    messages: &[Value],
    current_call_id: Option<&str>,
    accepts: impl Fn(&Value) -> bool,
) -> Vec<PriorCall> {
    let turn_start = messages
        .iter()
        .rposition(|m| m.get("role").and_then(Value::as_str) == Some("user"));
    // Providers can reuse an id. Match a result to the newest unanswered call of that id,
    // as the chat does, without changing the order in which the calls were made.
    let mut unanswered = HashMap::<&str, usize>::new();
    let mut calls = Vec::<PriorCall>::new();
    let mut current = None;
    for (index, msg) in messages.iter().enumerate() {
        if msg["role"] == "toolResult"
            && let Some(id) = msg["toolCallId"].as_str()
            && let Some(at) = unanswered.remove(id)
        {
            calls[at].ok =
                msg["isError"] != true && calls[at].messages.as_ref().is_none_or(&accepts);
            if calls[at].ok
                && let Some(batch) = &mut calls[at].messages
            {
                images::restore(batch, msg);
            }
        }
        if msg["role"] != "assistant" {
            continue;
        }
        let Some(content) = msg.get("content").and_then(Value::as_array) else {
            continue;
        };
        let first = calls.len();
        for (position, block) in content.iter().enumerate() {
            if block["type"] != "toolCall" {
                continue;
            }
            let Some(id) = block["id"].as_str() else {
                continue;
            };
            unanswered.remove(id);
            let Some(mut args) = block["name"]
                .as_str()
                .and_then(|name| a2ui_tool_args(name, block.get("arguments")))
            else {
                continue;
            };
            if current_call_id == Some(id) {
                current = Some((first, calls.len()));
            }
            // When `current_call_id` is unknown (MCP UUID doesn't match provider id), skip an unanswered
            // in-flight call at the very end of the transcript (it is likely this very call).
            if current_call_id.is_none() && index + 1 == messages.len() {
                continue;
            }
            unanswered.insert(id, calls.len());
            calls.push(PriorCall {
                at: (index, position),
                messages: args.get_mut("messages").map(Value::take),
                ok: false,
                same_turn: turn_start.is_none_or(|start| index > start),
                sibling: false,
            });
        }
    }
    if let Some((first, own)) = current {
        calls.truncate(own);
        for sibling in &mut calls[first..] {
            sibling.sibling = true;
        }
    }
    calls
}

/// Agent-facing error text for refused A2UI payloads (matches `a2uiErrorText` in `a2ui-core.ts`).
pub fn a2ui_error_text(errors: &[A2uiError]) -> String {
    let mut lines = Vec::with_capacity(errors.len() + 1);
    lines.push("Not shown: fix these messages and call momo_ui again.".to_owned());
    for err in errors {
        if let Ok(line) = serde_json::to_string(err) {
            lines.push(line);
        }
    }
    lines.join("\n")
}

/// Matches `a2uiUnanswerable` in `a2ui-core.ts`: prevents interactive calls from blocking forever
/// in headless sessions without a Momo window.
pub fn a2ui_no_window() -> A2uiError {
    A2uiError {
        code: "VALIDATION_FAILED".to_owned(),
        surface_id: None,
        path: "/messages".to_owned(),
        message: "Nobody can press a button here: this session has no Momo window. Show the surface without an event button, or decide yourself.".to_owned(),
    }
}

/// Formats the person's marker-form answer (JSON action or fallback plain text) for the agent.
pub fn a2ui_answer_text(raw: Option<&str>) -> String {
    let text = raw.unwrap_or("");
    if let Ok(Value::Object(parsed)) = serde_json::from_str::<Value>(text)
        && let (Some(name), Some(surface_id), Some(source_component_id), Some(Value::Object(_))) = (
            parsed.get("name").and_then(Value::as_str),
            parsed.get("surfaceId").and_then(Value::as_str),
            parsed.get("sourceComponentId").and_then(Value::as_str),
            parsed.get("context"),
        )
    {
        let mut action = Map::new();
        action.insert("name".to_owned(), Value::String(name.to_owned()));
        action.insert("surfaceId".to_owned(), Value::String(surface_id.to_owned()));
        action.insert(
            "sourceComponentId".to_owned(),
            Value::String(source_component_id.to_owned()),
        );
        if let Some(ts) = parsed.get("timestamp").and_then(Value::as_str) {
            action.insert("timestamp".to_owned(), Value::String(ts.to_owned()));
        }
        if let Some(msg) = parsed.get("userMessage").and_then(Value::as_str) {
            action.insert("userMessage".to_owned(), Value::String(msg.to_owned()));
        }
        action.insert("context".to_owned(), parsed["context"].clone());
        if let Some(dm) = parsed.get("dataModel").filter(|v| v.is_object()) {
            action.insert("dataModel".to_owned(), dm.clone());
        }
        let mut lines = vec![format!(
            r#"The person pressed {source_component_id} (action "{name}") on surface {surface_id}."#
        )];
        if let Some(msg) = parsed
            .get("userMessage")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        {
            lines.push(msg.to_owned());
        }
        lines.push(Value::Object(action).to_string());
        return lines.join("\n");
    }
    format!(
        "The person answered in text (their Momo showed the surface as a plain question):\n{text}"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn display_messages(surface_id: &str) -> Value {
        json!([{
            "version": "1.0",
            "createSurface": {
                "surfaceId": surface_id,
                "components": [
                    { "id": "root", "component": "Card", "child": "txt" },
                    { "id": "txt", "component": "Text", "text": "Hello from A2UI" }
                ]
            }
        }])
    }

    fn interactive_messages(surface_id: &str) -> Value {
        json!([{
            "version": "1.0",
            "createSurface": {
                "surfaceId": surface_id,
                "sendDataModel": true,
                "components": [
                    { "id": "root", "component": "Column", "children": ["name", "ok"] },
                    { "id": "name", "component": "TextField", "label": "Name", "value": { "@path": "/name" } },
                    {
                        "id": "ok",
                        "component": "Button",
                        "variant": "primary",
                        "child": "ok_label",
                        "action": { "event": { "name": "submit", "context": { "name": { "@path": "/name" } } } }
                    },
                    { "id": "ok_label", "component": "Text", "text": "Submit" }
                ],
                "dataModel": { "name": "" }
            }
        }])
    }

    #[test]
    fn compact_tool_description_keeps_a_valid_interactive_example() {
        let tool = a2ui_tool_schema();
        let (_, example) = tool.description.rsplit_once("\nExample: ").unwrap();
        let messages: Value = serde_json::from_str(example).unwrap();
        let checked = check_a2ui_call(Some(&messages), &[]);
        assert!(checked.errors.is_empty(), "{:?}", checked.errors);
        assert!(checked.interactive);
        assert!(
            tool.description
                .contains("Never request passwords or other secrets")
        );
        assert!(tool.description.contains("only in the creating turn"));
        assert!(tool.description.contains("sendDataModel"));
        assert!(
            tool.description.len() < 3700,
            "{} bytes",
            tool.description.len()
        );
    }

    #[test]
    fn schema_advertises_momo_ui_and_all_catalog_components() {
        let schema = a2ui_tool_schema();
        assert_eq!(schema.name, "momo_ui");
        assert!(schema.description.contains("Prefer momo_ui"));
        assert!(schema.description.contains("Main and bot chats only."));
        assert!(schema.description.contains("Show local images inline."));
        assert!(!schema.description.to_ascii_lowercase().contains("a2ui"));
        assert!(schema.description.contains("Text("));
        assert!(schema.description.contains("Chart("));
        for name in [
            "Badge(",
            "Progress(",
            "Stat(",
            "Table(",
            "Code(",
            "Callout(",
            "Diagram(",
            "Media(",
            "File(",
            "Diff(",
        ] {
            assert!(schema.description.contains(name), "missing {name}");
        }
        assert!(schema.description.contains(
            "Model3D(url*,description,height,renderMode:pbr|unlit|wireframe|normals,wireframe,showGrid,showAxes,showBounds,showSkeleton,showStats,background:dark|light|checker,autoRotate,animation)"
        ));
        assert!(A2UI_USE_HINT.contains("(Model3D)"));
        assert!(A2UI_USE_HINT.contains("in one (ImageCompare) slider, never two Images"));
        assert_eq!(CATALOG.component_names.len(), 34);
        // An array entry's own fields are named, so a first call gets them right; a repeated list is told once.
        for line in [
            "ImageCompare(before*,after*,beforeLabel,afterLabel,initialPosition,fit:contain|cover,caption)",
            "Gallery(images*[url*,caption],layout:grid|carousel,fit:contain|cover)",
            "KeyValue(items*[label*,value*,tone,code])",
            "Steps(items*[title*,status:done|active|pending|error|skipped,detail,time])",
            "Tabs(tabs*[title*,child*])",
            "Progress(value*,max,label,tone)",
        ] {
            assert!(schema.description.contains(line), "missing {line}");
        }
        assert!(schema.description.contains("ChoicePicker("));
        assert!(!schema.description.contains("Video("));
        assert!(!schema.description.contains("AudioPlayer("));
        assert_eq!(schema.input_schema["required"], json!(["messages"]));
        assert!(
            schema
                .description
                .contains("in one (ImageCompare) slider, never two Images.\n")
        );
        assert!(
            A2UI_USE_HINT.contains("Make Column, Row or the content root. Skip the outer Card.")
        );
        assert!(A2UI_USE_HINT.contains("momo_item"));
    }

    /// The Rust validator agrees with every one of A2UI's own v1.0 test cases, as the bridge's does on stock's
    /// validator (`bridge-a2ui-stock.test.ts`): Momo's catalog stands in for the basic one the cases name.
    #[test]
    fn agrees_with_the_a2ui_v1_spec_cases() {
        const CASES: &str = include_str!("../../../../../../../src/shared/a2ui-spec-cases.json");
        const BASIC: &str = "https://a2ui.org/specification/v1_0/catalogs/basic/catalog.json";
        let cases: Value = serde_json::from_str(&CASES.replace(BASIC, A2UI_CATALOG_ID)).unwrap();
        let cases = cases["cases"].as_array().unwrap();
        assert_eq!(cases.len(), 106);
        let mut disagree = Vec::new();
        for case in cases {
            let messages = match &case["data"] {
                Value::Array(list) => Value::Array(list.clone()),
                one => json!([one]),
            };
            let errors = check_a2ui_messages(Some(&messages));
            if errors.is_empty() != case["valid"].as_bool().unwrap() {
                disagree.push(format!(
                    "{}: {} {:?}",
                    case["file"], case["description"], errors
                ));
            }
        }
        assert!(disagree.is_empty(), "{disagree:#?}");
    }

    /// #391 (P1-9): what the bridge's schema check refuses, the core's refuses too: wrong `Dynamic*` shapes, `@checks`
    /// without a condition, and the inner fields of `Chart.series`, `Tabs.tabs` and `ChoicePicker.options`.
    #[test]
    fn refuses_what_the_component_schema_does_not_allow() {
        let surface = |components: Value| json!([{ "version": "1.0", "createSurface": { "surfaceId": "s", "components": components } }]);
        let first = |components: Value| {
            let errors = check_a2ui_call(Some(&surface(components)), &[]).errors;
            assert!(!errors.is_empty(), "expected a refusal");
            errors[0].clone()
        };
        let chart = first(json!([{
            "id": "root", "component": "Chart", "labels": ["a"], "description": "d",
            "series": [{ "label": "x" }]
        }]));
        assert_eq!(
            chart.path,
            "/messages/0/createSurface/components/0/series/0/values"
        );
        assert!(chart.message.contains(r#""values""#), "{}", chart.message);
        let tabs = first(json!([
            { "id": "root", "component": "Tabs", "tabs": [{ "title": "One" }] }
        ]));
        assert_eq!(
            tabs.path,
            "/messages/0/createSurface/components/0/tabs/0/child"
        );
        let options = first(json!([{
            "id": "root", "component": "ChoicePicker", "options": [{ "label": "EU" }],
            "value": { "@path": "/region" }
        }]));
        assert_eq!(
            options.path,
            "/messages/0/createSurface/components/0/options/0/value"
        );
        let dynamic = first(json!([{ "id": "root", "component": "Text", "text": 5 }]));
        assert_eq!(dynamic.path, "/messages/0/createSurface/components/0/text");
        assert!(dynamic.message.contains("@path"), "{}", dynamic.message);
        let binding = first(json!([{ "id": "root", "component": "Text", "text": { "@path": 5 } }]));
        assert!(
            binding
                .path
                .starts_with("/messages/0/createSurface/components/0/text"),
            "{}",
            binding.path
        );
        let checks = first(json!([{
            "id": "root", "component": "TextField", "label": "Mail", "value": "",
            "@checks": [{ "message": "m" }]
        }]));
        assert_eq!(
            checks.path,
            "/messages/0/createSurface/components/0/@checks/0/condition"
        );
        let series = first(json!([{
            "id": "root", "component": "Chart", "labels": ["a"], "description": "d",
            "series": [{ "label": "x", "values": ["one"] }]
        }]));
        assert!(
            series
                .path
                .starts_with("/messages/0/createSurface/components/0/series/0/values"),
            "{}",
            series.path
        );
        // The tool description's own example stays valid.
        let example: Value = serde_json::from_str(
            CATALOG
                .description
                .split("\nExample: ")
                .nth(1)
                .expect("the description has an example"),
        )
        .unwrap();
        let result = check_a2ui_call(Some(&example), &[]);
        assert!(result.errors.is_empty(), "{:?}", result.errors);
    }

    /// #391 (P0-3): Antigravity CLI calls `momo_ui` through its MCP dispatcher; the unwrapped arguments count as the
    /// call's own, so its same-turn updates, surface-id reuse and one-call-per-message checks hold as for a direct call.
    #[test]
    fn unwraps_antigravity_mcp_dispatcher_calls() {
        let payload = json!({ "messages": display_messages("ag") });
        for name in [
            "call_mcp_tool",
            "default_api:call_mcp_tool",
            "MCP Tool",
            "MCP Tool momo_ui",
            "MCP Tool momo_a2ui",
        ] {
            let wrapped =
                json!({ "ServerName": "momo", "ToolName": "momo_ui", "Arguments": payload });
            assert_eq!(a2ui_tool_args(name, Some(&wrapped)), Some(payload.clone()));
            let text = json!({ "ServerName": "momo", "ToolName": "momo_ui", "Arguments": payload.to_string() });
            assert_eq!(a2ui_tool_args(name, Some(&text)), Some(payload.clone()));
            let streaming = json!({ "ToolName": "momo_ui", "Arguments": "{\"messa" });
            assert_eq!(a2ui_tool_args(name, Some(&streaming)), Some(json!({})));
            let other_server =
                json!({ "ServerName": "other", "ToolName": "momo_ui", "Arguments": payload });
            assert_eq!(a2ui_tool_args(name, Some(&other_server)), None);
            let other_tool =
                json!({ "ServerName": "momo", "ToolName": "momo_sessions", "Arguments": {} });
            assert_eq!(a2ui_tool_args(name, Some(&other_tool)), None);
        }
        assert_eq!(
            a2ui_tool_args("momo_a2ui", Some(&payload)),
            Some(payload.clone())
        );
        assert_eq!(
            a2ui_tool_args("MCP Tool momo_a2ui", Some(&payload)),
            Some(payload.clone())
        );
        assert_eq!(a2ui_tool_args("MCP Tool", Some(&payload)), None);
        assert_eq!(
            a2ui_tool_args("MCP Tool mcp__other__momo_a2ui", Some(&payload)),
            None
        );
        assert_eq!(a2ui_tool_args("call_other_tool", Some(&payload)), None);

        let dispatch = |id: &str, messages: Value| {
            json!({ "type": "toolCall", "id": id, "name": "default_api:call_mcp_tool", "arguments": {
                "ServerName": "momo", "ToolName": "momo_a2ui", "Arguments": json!({ "messages": messages }).to_string()
            }})
        };
        let update = json!([{ "version": "1.0", "updateDataModel": { "surfaceId": "ag", "path": "/x", "value": 1 } }]);
        let transcript = vec![
            json!({ "role": "user", "content": "show it" }),
            json!({ "role": "assistant", "content": [dispatch("c1", display_messages("ag"))] }),
            json!({ "role": "toolResult", "toolCallId": "c1", "isError": false }),
            json!({ "role": "assistant", "content": [dispatch("c2", update.clone())] }),
        ];
        let prior = prior_calls_from_messages(&transcript, Some("c2"));
        assert_eq!(prior.len(), 1);
        assert!(prior[0].ok && prior[0].same_turn && !prior[0].sibling);
        assert!(check_a2ui_call(Some(&update), &prior).errors.is_empty());
        assert!(
            check_a2ui_call(Some(&display_messages("ag")), &prior).errors[0]
                .message
                .contains("already exists")
        );
        // Two dispatcher calls in one message race each other.
        let siblings = vec![
            json!({ "role": "user", "content": "show it" }),
            json!({ "role": "assistant", "content": [dispatch("c1", display_messages("a")), dispatch("c2", display_messages("b"))] }),
        ];
        let prior = prior_calls_from_messages(&siblings, Some("c2"));
        let errors = check_a2ui_call(Some(&display_messages("b")), &prior).errors;
        assert!(errors[0].message.contains("one momo_ui call per message"));
    }

    #[test]
    fn repeated_call_ids_and_out_of_order_results_keep_the_original_block_positions() {
        let call = |id: &str| {
            json!({"type":"toolCall","name":"momo_ui","id":id,
            "arguments":{"messages":display_messages(id)}})
        };
        let chat = [
            json!({"role":"assistant","content":[call("reused")]}),
            json!({"role":"toolResult","toolCallId":"reused","isError":true}),
            json!({"role":"assistant","content":[{"type":"text","text":"A"},call("reused"),call("other")]}),
            json!({"role":"toolResult","toolCallId":"other","isError":false}),
            json!({"role":"toolResult","toolCallId":"reused","isError":false}),
            json!({"role":"assistant","content":[call("reused")]}),
        ];
        for current in [None, Some("reused")] {
            let calls = prior_calls_from_messages(&chat, current);
            assert_eq!(calls.len(), 3);
            assert!(!calls[0].ok);
            assert_eq!(calls[1].at, (2, 1));
            assert_eq!(calls[2].at, (2, 2));
            assert!(calls[1].ok && calls[2].ok);
            assert!(!calls[1].sibling && !calls[2].sibling);
        }
    }

    #[test]
    fn invalid_card_messages_do_not_expose_protocol_names() {
        for messages in [
            json!([]),
            json!([{"surfaceUpdate":{}}]),
            json!([{"version":"1.0","createSurface":{"surfaceId":"a","catalogId":"other"}}]),
        ] {
            let errors = check_a2ui_messages(Some(&messages));
            assert!(!errors.is_empty());
            let text = a2ui_error_text(&errors);
            assert!(!text.to_ascii_lowercase().contains("a2ui"), "{text}");
        }
    }

    #[test]
    fn reads_the_marker_of_an_a2ui_form_only() {
        assert_eq!(
            a2ui_marker_id(&a2ui_marker_form(r#"toolu_"1"&<x>"#)).as_deref(),
            Some(r#"toolu_"1"&<x>"#)
        );
        assert_eq!(a2ui_marker_id("<form><input name=\"a\"></form>"), None);
        assert!(a2ui_error_text(&[]).contains("call momo_ui again"));
    }

    #[test]
    fn matches_all_backend_a2ui_tool_names() {
        for name in [
            "a2ui",
            "momo_ui",
            "mcp_momo_momo_ui",
            "mcp__momo__momo_ui",
            "mcp__momo_momo_ui",
            "MCP Tool mcp__momo__momo_ui",
            "momo/momo_ui",
            "momo:momo_ui",
            "default_api:mcp_momo_momo_ui",
            "momo_a2ui",
            "mcp_momo_momo_a2ui",
            "mcp__momo__momo_a2ui",
            "mcp_momo_a2ui",
            "mcp__momo__a2ui",
            "momo/momo_a2ui",
            "momo:momo_a2ui",
            "momo/a2ui",
            "default_api:mcp_momo_momo_a2ui",
        ] {
            assert!(is_a2ui_tool_name(name), "expected match for {name}");
        }
        for other in [
            "read",
            "write",
            "momo_sessions",
            "custom_a2ui",
            "custom_momo_ui",
            "momo_ui_extra",
            "mcp__other__a2ui",
            "mcp__other__momo_ui",
            "mcp__other__momo_a2ui",
            "other/momo_ui",
            "MCP Tool mcp__other__momo_ui",
        ] {
            assert!(!is_a2ui_tool_name(other), "unexpected match for {other}");
        }
    }

    #[test]
    fn validates_display_only_and_interactive_surfaces() {
        let display = check_a2ui_call(Some(&display_messages("s1")), &[]);
        assert!(display.errors.is_empty(), "{:?}", display.errors);
        assert_eq!(display.touched, vec!["s1"]);
        assert!(!display.interactive);

        let interactive = check_a2ui_call(Some(&interactive_messages("s2")), &[]);
        assert!(interactive.errors.is_empty(), "{:?}", interactive.errors);
        assert_eq!(interactive.touched, vec!["s2"]);
        assert!(interactive.interactive);
    }

    #[test]
    fn validates_rich_views_and_restricts_local_assets() {
        let errors = |mut view: Value| {
            view["id"] = json!("root");
            let messages = json!([{ "version": "1.0", "createSurface": { "surfaceId": "rich", "components": [view] } }]);
            check_a2ui_call(Some(&messages), &[]).errors
        };
        for view in [
            json!({"component":"Diagram","kind":"mermaid","source":"graph LR; A-->B","caption":"Flow"}),
            json!({"component":"Diagram","kind":"svg","source":"<svg/>"}),
            json!({"component":"Media","url":"./voice.wav","kind":"audio","description":"Voice"}),
            json!({"component":"Media","url":"file://localhost/C:/My%20Files/video.mp4"}),
            json!({"component":"File","path":r"C:\docs\note.md","label":"Note"}),
            json!({"component":"File","path":"/tmp/%ED%95%9C.txt"}),
            json!({"component":"Diff","before":"","after":"new","language":"ts","path":"x.ts"}),
            json!({"component":"Diff","patch":"-old\n+new"}),
            json!({"component":"Diff","diff":"-old\n+new"}),
        ] {
            let issues = errors(view.clone());
            assert!(issues.is_empty(), "{view}: {issues:?}");
        }
        for view in [
            json!({"component":"Diagram","source":"<svg/>"}),
            json!({"component":"Diagram","kind":"html","source":"<script/>"}),
            json!({"component":"Diagram","kind":"svg","source":" \n"}),
            json!({"component":"Diagram","kind":"svg","source":{"@path":"/payload"}}),
            json!({"component":"Media","url":"sound.wav","kind":"image"}),
            json!({"component":"Media","url":{"@path":"/secret"}}),
            json!({"component":"File","path":{"@path":"/secret"}}),
            json!({"component":"Diff","before":"old"}),
            json!({"component":"Diff","after":"new","patch":"-old"}),
            json!({"component":"Diff","before":"","after":"","diff":"-old"}),
            json!({"component":"Diff","patch":"-old","diff":"+new"}),
            json!({"component":"Diff","patch":"   "}),
            json!({"component":"Diff","diff":{"@path":"/patch"}}),
        ] {
            assert!(!errors(view.clone()).is_empty(), "{view}");
        }
        for path in [
            "",
            "  ",
            "https://example.com/x",
            "javascript:alert(1)",
            "data:text/html,x",
            "file://server/share",
            r"\\server\share",
            r"/\server",
            "C://host",
            "C:x",
            "../secret",
            r"dir\..\secret",
            "file:///tmp/%2e%2e/secret",
            "..%20%5csecret",
            "%2F%2Fserver",
            "x%00",
            "x%FF",
            "x%+1",
            "x%",
        ] {
            for (component, key) in [("Media", "url"), ("File", "path")] {
                let issues = errors(json!({"component":component, (key):path}));
                assert!(
                    issues.iter().any(|e| e.path.ends_with(key)),
                    "{component}: {path} {issues:?}"
                );
            }
        }
    }

    #[test]
    fn validates_picture_comparisons_and_report_components() {
        let errors = |mut view: Value| {
            view["id"] = json!("root");
            let messages = json!([{ "version": "1.0", "createSurface": {
                "surfaceId": "report", "components": [view, { "id": "t", "component": "Text", "text": "x" }]
            } }]);
            check_a2ui_call(Some(&messages), &[]).errors
        };
        for view in [
            json!({"component":"ImageCompare","before":"/tmp/a b.png","after":"file:///tmp/b.png"}),
            json!({"component":"ImageCompare","before":r"C:\shots\a.png","after":"./b.png","beforeLabel":"Old",
                "afterLabel":{"@path":"/label"},"initialPosition":0,"fit":"cover","caption":"Denser"}),
            json!({"component":"Gallery","images":[{"url":"a.png","caption":"A"},{"url":"b.png"}],"layout":"carousel"}),
            json!({"component":"Accordion","items":[{"title":"Log","child":"t","badge":"3","tone":"warning","open":true}]}),
            json!({"component":"KeyValue","items":[{"label":"Commit","value":"3f9c2ab","code":true}]}),
            json!({"component":"Steps","items":[{"title":"Build","status":"done","detail":"ok","time":"2 min"}]}),
            json!({"component":"FileTree","files":[{"path":"src/a.ts","status":"added","note":"+3"}],"collapsed":true}),
            json!({"component":"Stat","label":"Tests","value":"12","trend":[1,2.5]}),
            json!({"component":"Stat","label":"Tests","value":"12","trend":{"@path":"/runs"}}),
        ] {
            let issues = errors(view.clone());
            assert!(issues.is_empty(), "{view}: {issues:?}");
        }
        let images: Vec<Value> = (0..25).map(|_| json!({"url":"a.png"})).collect();
        for (view, at) in [
            (
                json!({"component":"ImageCompare","before":"a.png"}),
                "/after",
            ),
            (
                json!({"component":"ImageCompare","before":"a.png","after":{"@path":"/secret"}}),
                "/after",
            ),
            (
                json!({"component":"ImageCompare","before":"a.png","after":"b.png","initialPosition":101}),
                "/initialPosition",
            ),
            (
                json!({"component":"ImageCompare","before":"a.png","after":"b.png","fit":"fill"}),
                "/fit",
            ),
            (json!({"component":"Gallery","images":[]}), "/images"),
            (json!({"component":"Gallery","images":images}), "/images"),
            (
                json!({"component":"Gallery","images":[{"url":{"@path":"/secret"}}]}),
                "/images/0/url",
            ),
            (
                json!({"component":"Accordion","items":[{"title":"Log"}]}),
                "/items/0/child",
            ),
            (
                json!({"component":"Accordion","items":[{"title":"Log","child":"gone"}]}),
                "/items/0/child",
            ),
            (
                json!({"component":"KeyValue","items":[{"label":"Commit"}]}),
                "/items/0/value",
            ),
            (
                json!({"component":"Steps","items":[{"title":"Build","status":"running"}]}),
                "/items/0/status",
            ),
            (
                json!({"component":"FileTree","files":[{"path":"a.ts","size":3}]}),
                "/files/0/size",
            ),
            (
                json!({"component":"Stat","label":"Tests","value":"12","trend":[1]}),
                "/trend",
            ),
        ] {
            let issues = errors(view.clone());
            assert!(
                issues.iter().any(|e| e.path.ends_with(at)),
                "{view}: {issues:?}"
            );
        }
        // A picture the slider could never draw is refused with the reason; `Image` still takes a link.
        for url in [
            "",
            "  ",
            "https://example.com/a.png",
            " HTTP://example.com/a.png",
            "//example.com/a.png",
        ] {
            let issues = errors(json!({"component":"ImageCompare","before":url,"after":"b.png"}));
            assert_eq!(issues.len(), 1, "{url}: {issues:?}");
            assert_eq!(issues[0].message, IMAGE_COMPARE_MESSAGE, "{url}");
            assert!(issues[0].path.ends_with("/before"), "{url}");
        }
        assert!(errors(json!({"component":"Image","url":"https://example.com/a.png"})).is_empty());
    }

    #[test]
    fn validates_the_3d_model_viewer_and_its_props() {
        let surface = |component: Value| json!([{ "version": "1.0", "createSurface": { "surfaceId": "m3d", "components": [component] } }]);
        let errors = |component: Value| check_a2ui_call(Some(&surface(component)), &[]).errors;

        // Every model reference form the viewer reads, by suffix alone (any case; a URL's query is not its path).
        for url in [
            "/Users/me/game/house.glb",
            "file:///Users/me/game/hero.gltf",
            "C:\\game\\assets\\Hero.GLB",
            "models/tree.gltf",
            "https://example.com/assets/hero.glb?v=3#top",
            "/Users/me/game/crate.obj",
            "/Users/me/game/Knight.FBX",
            "file:///Users/me/print/bracket.stl",
            "scans/room.ply",
            "https://example.com/assets/rig.dae?v=2",
        ] {
            let found = errors(json!({ "id": "root", "component": "Model3D", "url": url }));
            assert!(found.is_empty(), "{url}: {found:?}");
        }
        assert_eq!(model3d_format("a/B.GLB"), Some("glb"));
        assert_eq!(model3d_format("file:///a/b.gltf?x#y"), Some("gltf"));
        assert_eq!(model3d_format("//host/share/b.glb?x"), Some("glb"));
        // In a plain path `?` and `#` are file name characters, as in the bridge's rule.
        assert_eq!(model3d_format("notes#1.glb"), Some("glb"));
        assert_eq!(model3d_format("a.glb?x"), None);
        assert_eq!(model3d_format("C:\\a.glb#x"), None);
        assert_eq!(model3d_format("a.glb\n"), None);
        for format in MODEL3D_FORMATS {
            assert_eq!(model3d_format(&format!("/m/a.{format}")), Some(format));
            assert_eq!(
                model3d_format(&format!("/m/a.{}", format.to_ascii_uppercase())),
                Some(format)
            );
        }
        // A material library is a model's side file, never the model; a suffix is the whole word after the last dot.
        for other in [
            "/m/a.mtl",
            "/m/a.objx",
            "/m/a.xobj",
            "/m/obj",
            "/m/a.",
            "/m/a.fbx.bak",
        ] {
            assert_eq!(model3d_format(other), None, "{other}");
        }

        let full = errors(json!({
            "id": "root", "component": "Model3D", "url": "/m/hero.glb",
            "description": { "@path": "/caption" }, "height": 480, "autoRotate": true,
            "showGrid": true, "wireframe": false, "animation": "Walk", "weight": 1,
            "renderMode": "unlit", "showAxes": true, "showBounds": true, "showSkeleton": true,
            "showStats": true, "background": "checker"
        }));
        assert!(full.is_empty(), "{full:?}");
        for (prop, values) in [
            (
                "renderMode",
                ["pbr", "unlit", "wireframe", "normals"].as_slice(),
            ),
            ("background", ["dark", "light", "checker"].as_slice()),
        ] {
            for value in values {
                let mut component =
                    json!({ "id": "root", "component": "Model3D", "url": "/m/hero.fbx" });
                component[prop] = json!(value);
                let found = errors(component);
                assert!(found.is_empty(), "{prop} {value}: {found:?}");
            }
        }
        for animation in [json!(true), json!(false), json!("Idle")] {
            let found = errors(
                json!({ "id": "root", "component": "Model3D", "url": "/m/hero.glb", "animation": animation }),
            );
            assert!(found.is_empty(), "{found:?}");
        }
        // The viewer keeps any height in its range, so an out-of-range number is no error.
        for height in [1, 99_999] {
            let found = errors(
                json!({ "id": "root", "component": "Model3D", "url": "/m/hero.glb", "height": height }),
            );
            assert!(found.is_empty(), "{found:?}");
        }

        let missing = errors(json!({ "id": "root", "component": "Model3D" }));
        assert!(
            missing
                .iter()
                .any(|e| e.message.contains(r#"Model3D requires property "url""#)),
            "{missing:?}"
        );
        for (prop, value) in [
            ("height", json!("tall")),
            ("autoRotate", json!("yes")),
            ("showGrid", json!(1)),
            ("wireframe", json!({ "@path": "/w" })),
            ("animation", json!(3)),
            ("animation", json!({ "@path": "/clip" })),
            ("renderMode", json!("toon")),
            ("renderMode", json!({ "@path": "/mode" })),
            ("background", json!("studio")),
            ("background", json!(true)),
            ("showAxes", json!("yes")),
            ("showBounds", json!(1)),
            ("showSkeleton", json!({ "@path": "/s" })),
            ("showStats", json!("on")),
        ] {
            let mut component =
                json!({ "id": "root", "component": "Model3D", "url": "/m/hero.glb" });
            component[prop] = value;
            let found = errors(component);
            assert_eq!(found.len(), 1, "{prop}: {found:?}");
            assert_eq!(
                found[0].path,
                format!("/messages/0/createSurface/components/0/{prop}")
            );
        }
        let unknown = errors(
            json!({ "id": "root", "component": "Model3D", "url": "/m/hero.glb", "camera": "top" }),
        );
        assert_eq!(unknown[0].message, r#"Model3D has no property "camera"."#);
    }

    #[test]
    fn validates_system_display_components() {
        let surface = |components: Value| json!([{ "version": "1.0", "createSurface": { "surfaceId": "sys", "components": components } }]);
        let all = surface(json!([
            { "id": "root", "component": "Column", "children": ["b", "p", "s", "t", "c", "n"] },
            { "id": "b", "component": "Badge", "label": "Shipped", "tone": "success" },
            { "id": "p", "component": "Progress", "value": 64, "label": "Tests", "tone": "accent" },
            { "id": "s", "component": "Stat", "label": "Builds", "value": "1,204", "delta": "+12%", "tone": "success" },
            {
                "id": "t",
                "component": "Table",
                "columns": [{ "key": "name", "label": "Name" }, { "key": "ms", "label": "ms", "align": "end" }],
                "rows": [{ "name": "boot", "ms": 412 }],
                "compact": true
            },
            { "id": "c", "component": "Code", "code": "bun run build", "language": "bash", "copyable": false },
            { "id": "n", "component": "Callout", "tone": "tip", "title": "Tip", "body": "Run it twice." }
        ]));
        let result = check_a2ui_call(Some(&all), &[]);
        assert!(result.errors.is_empty(), "{:?}", result.errors);
        assert!(!result.interactive);

        let bound = surface(json!([{
            "id": "root", "component": "Table",
            "columns": [{ "key": "a", "label": "A" }], "rows": { "@path": "/rows" }
        }]));
        assert!(check_a2ui_call(Some(&bound), &[]).errors.is_empty());

        let bad_tone =
            surface(json!([{ "id": "root", "component": "Badge", "label": "x", "tone": "pink" }]));
        let errors = check_a2ui_call(Some(&bad_tone), &[]).errors;
        assert_eq!(
            errors[0].path,
            "/messages/0/createSurface/components/0/tone"
        );

        let no_body = surface(json!([{ "id": "root", "component": "Callout", "tone": "info" }]));
        let errors = check_a2ui_call(Some(&no_body), &[]).errors;
        assert!(
            errors[0]
                .message
                .contains(r#"Callout requires property "body""#)
        );

        let columns: Vec<Value> = (0..13)
            .map(|i| json!({ "key": format!("k{i}"), "label": "x" }))
            .collect();
        let wide = surface(
            json!([{ "id": "root", "component": "Table", "columns": columns, "rows": [] }]),
        );
        let errors = check_a2ui_call(Some(&wide), &[]).errors;
        assert!(errors[0].message.contains("1 to 12 columns"));

        let rows: Vec<Value> = (0..201).map(|i| json!({ "k": i })).collect();
        let long = surface(json!([{
            "id": "root", "component": "Table", "columns": [{ "key": "k", "label": "K" }], "rows": rows
        }]));
        let errors = check_a2ui_call(Some(&long), &[]).errors;
        assert!(errors[0].message.contains("at most 200 row objects"));
    }

    #[test]
    fn enforces_security_and_integrity_caps() {
        // Rejects Video / AudioPlayer
        let video = json!([{
            "version": "1.0",
            "createSurface": {
                "surfaceId": "v",
                "components": [{ "id": "root", "component": "Video", "url": "https://example.com/v.mp4" }]
            }
        }]);
        assert!(!check_a2ui_call(Some(&video), &[]).errors.is_empty());

        // Rejects non-literal Image.url (data binding exfiltration)
        let img_bind = json!([{
            "version": "1.0",
            "createSurface": {
                "surfaceId": "img",
                "components": [{ "id": "root", "component": "Image", "url": { "@path": "/secret" } }]
            }
        }]);
        let res = check_a2ui_call(Some(&img_bind), &[]);
        assert!(res.errors.iter().any(|e| e.path.ends_with("/url")));

        // Rejects a Model3D.url that is not a literal (data binding exfiltration) or names no model file
        let model = |url: Value| {
            let call = json!([{
                "version": "1.0",
                "createSurface": {
                    "surfaceId": "m",
                    "components": [{ "id": "root", "component": "Model3D", "url": url }]
                }
            }]);
            check_a2ui_call(Some(&call), &[]).errors
        };
        let bound = model(json!({ "@path": "/secret" }));
        assert_eq!(bound.len(), 1, "{bound:?}");
        assert!(bound[0].path.ends_with("/components/0/url"));
        assert!(bound[0].message.contains("literal string"));
        for url in [
            "/home/me/.ssh/id_rsa",
            "/models/house.mtl",
            "/models/house.usdz",
            "/models/house.glb.exe",
            "data:model/gltf-binary;base64,Z2xURg==",
            "https://example.com/house.png#.glb",
            "file:///models/house.png?x=.gltf",
            "",
        ] {
            let errors = model(json!(url));
            assert_eq!(errors.len(), 1, "{url}: {errors:?}");
            assert_eq!(errors[0].message, MODEL3D_URL_MESSAGE, "{url}");
            assert!(errors[0].path.ends_with("/components/0/url"), "{url}");
        }

        // Rejects TextField obscured variant
        let obscured = json!([{
            "version": "1.0",
            "createSurface": {
                "surfaceId": "pw",
                "components": [{ "id": "root", "component": "TextField", "label": "Secret", "value": "", "variant": "obscured" }]
            }
        }]);
        assert!(!check_a2ui_call(Some(&obscured), &[]).errors.is_empty());

        // Rejects missing root
        let no_root = json!([{
            "version": "1.0",
            "createSurface": {
                "surfaceId": "nr",
                "components": [{ "id": "body", "component": "Text", "text": "Hi" }]
            }
        }]);
        let res = check_a2ui_call(Some(&no_root), &[]);
        assert!(res.errors.iter().any(|e| e.code == "INTEGRITY_ERROR"));

        // Rejects cycles
        let cycle = json!([{
            "version": "1.0",
            "createSurface": {
                "surfaceId": "cyc",
                "components": [
                    { "id": "root", "component": "Card", "child": "a" },
                    { "id": "a", "component": "Card", "child": "root" }
                ]
            }
        }]);
        let res = check_a2ui_call(Some(&cycle), &[]);
        assert!(res.errors.iter().any(|e| e.code == "INTEGRITY_ERROR"));

        // Rejects depth > 20
        let mut deep_comps = Vec::new();
        for i in 0..=21 {
            let id = if i == 0 {
                "root".to_owned()
            } else {
                format!("c{i}")
            };
            if i == 21 {
                deep_comps.push(json!({ "id": id, "component": "Text", "text": "leaf" }));
            } else {
                deep_comps
                    .push(json!({ "id": id, "component": "Card", "child": format!("c{}", i + 1) }));
            }
        }
        let deep = json!([{ "version": "1.0", "createSurface": { "surfaceId": "d", "components": deep_comps } }]);
        let res = check_a2ui_call(Some(&deep), &[]);
        assert!(
            res.errors
                .iter()
                .any(|e| e.message.contains("deeper than 20"))
        );

        // Rejects > 200 components
        let mut many_comps = vec![json!({
            "id": "root",
            "component": "Column",
            "children": (1..=200).map(|i| format!("t{i}")).collect::<Vec<_>>()
        })];
        for i in 1..=200 {
            many_comps.push(json!({ "id": format!("t{i}"), "component": "Text", "text": "x" }));
        }
        let too_many = json!([{ "version": "1.0", "createSurface": { "surfaceId": "m", "components": many_comps } }]);
        let res = check_a2ui_call(Some(&too_many), &[]);
        assert!(res.errors.iter().any(|e| e.message.contains("at most 200")));

        // Rejects messages > 256 KB
        let huge = json!([{
            "version": "1.0",
            "createSurface": {
                "surfaceId": "big",
                "components": [{ "id": "root", "component": "Text", "text": "a".repeat(260 * 1024) }]
            }
        }]);
        let res = check_a2ui_call(Some(&huge), &[]);
        assert!(res.errors.iter().any(|e| e.message.contains("256 KB")));

        // Rejects prototype pollution in updateDataModel.path
        let proto = json!([
            {
                "version": "1.0",
                "createSurface": {
                    "surfaceId": "pp",
                    "components": [{ "id": "root", "component": "Text", "text": "ok" }]
                }
            },
            {
                "version": "1.0",
                "updateDataModel": { "surfaceId": "pp", "path": "/__proto__/polluted", "value": true }
            }
        ]);
        let res = check_a2ui_call(Some(&proto), &[]);
        assert!(res.errors.iter().any(|e| e.path.ends_with("/path")));

        // Rejects callRendererFunction and v0.8 messages
        let refused_fn = json!([{ "version": "1.0", "callRendererFunction": { "functionCallId": "1", "callFunction": { "@call": "openUrl" } } }]);
        assert!(!check_a2ui_call(Some(&refused_fn), &[]).errors.is_empty());

        let v08 = json!([{ "surfaceUpdate": { "surfaceId": "old" } }]);
        let res = check_a2ui_call(Some(&v08), &[]);
        assert!(res.errors.iter().any(|e| e.message.contains("v0.8")));

        // Rejects non-http openUrl
        let bad_url = json!([{
            "version": "1.0",
            "createSurface": {
                "surfaceId": "u",
                "components": [
                    { "id": "root", "component": "Button", "child": "l", "action": { "functionCall": { "@call": "openUrl", "args": { "url": "javascript:alert(1)" } } } },
                    { "id": "l", "component": "Text", "text": "Click" }
                ]
            }
        }]);
        let res = check_a2ui_call(Some(&bad_url), &[]);
        assert!(res.errors.iter().any(|e| e.message.contains("http(s)")));
    }

    #[test]
    fn enforces_unique_surface_ids_and_same_turn_updates() {
        let prior = vec![PriorCall {
            at: (0, 0),
            messages: Some(display_messages("s1")),
            ok: true,
            same_turn: false,
            sibling: false,
        }];
        // Reusing surfaceId from an earlier turn fails
        let dup = check_a2ui_call(Some(&display_messages("s1")), &prior);
        assert!(
            dup.errors
                .iter()
                .any(|e| e.code == "INTEGRITY_ERROR" && e.message.contains("already exists"))
        );

        // Updating surface from an earlier turn fails
        let upd_old = json!([{
            "version": "1.0",
            "updateDataModel": { "surfaceId": "s1", "value": { "x": 1 } }
        }]);
        let res = check_a2ui_call(Some(&upd_old), &prior);
        assert!(
            res.errors
                .iter()
                .any(|e| e.code == "INTEGRITY_ERROR" && e.message.contains("earlier turn"))
        );

        // Updating surface from the SAME turn succeeds
        let same_turn_prior = vec![PriorCall {
            at: (0, 0),
            messages: Some(display_messages("s1")),
            ok: true,
            same_turn: true,
            sibling: false,
        }];
        let res = check_a2ui_call(Some(&upd_old), &same_turn_prior);
        assert!(res.errors.is_empty(), "{:?}", res.errors);
    }

    #[test]
    fn formats_marker_form_unanswerable_and_answers() {
        assert_eq!(
            a2ui_marker_form("call_1"),
            r#"<form data-momo-a2ui="call_1"><p>The agent is waiting for your answer in the form above.</p><textarea name="a2ui_answer" maxlength="65536"></textarea></form>"#
        );
        assert!(a2ui_no_window().message.contains("no Momo window"));

        let answered = a2ui_answer_text(Some(
            r#"{"name":"deploy","surfaceId":"s1","sourceComponentId":"ok","context":{"region":"eu"}}"#,
        ));
        assert!(answered.starts_with(r#"The person pressed ok (action "deploy") on surface s1."#));
        assert!(answered.contains(r#""region":"eu""#));

        let plain = a2ui_answer_text(Some("yes deploy eu"));
        assert!(plain.contains("answered in text"));
        assert!(plain.contains("yes deploy eu"));
    }
}
