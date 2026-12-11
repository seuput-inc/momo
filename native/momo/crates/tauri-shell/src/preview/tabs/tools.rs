//! One call into the Preview's page tools (`page_tools.js`), run in their isolated world on the page.

use serde_json::Value;

const PRELUDE: &str = include_str!("page_tools.js");
/// The isolated world the tools live in (main's `PAGE_WORLD` 1077, named as the shim named it).
pub(super) const WORLD: &str = "momo-world-1077";

/// The script for `method(...args)`: the tools (installed once per document), then the call. The arguments are JSON,
/// never spliced in as code.
pub(super) fn call(method: &str, args: &[Value]) -> String {
    let mut script = String::with_capacity(PRELUDE.len() + 64);
    script.push_str(PRELUDE);
    script.push_str("\nglobalThis.__momo[");
    script.push_str(&serde_json::to_string(method).expect("a method name is JSON"));
    script.push_str("](...");
    script.push_str(&serde_json::to_string(args).expect("arguments are JSON"));
    script.push(')');
    script
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn arguments_are_json_and_the_tools_come_first() {
        let script = call("find", &[json!("a\")"), json!(2)]);
        assert!(script.starts_with("// The Preview's page tools"));
        assert!(script.contains("if (!globalThis.__momo)"));
        assert!(script.ends_with("\nglobalThis.__momo[\"find\"](...[\"a\\\")\",2])"));
    }
}
