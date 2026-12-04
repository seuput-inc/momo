//! The MCP servers a Codex `config.toml` declares, read without a TOML crate.
//!
//! Codex merges a `-c mcp_servers={}` override into the user's table instead of replacing it (0.172/0.173), so a
//! throwaway session (automatic titles) turns every declared server off by name:
//! `-c mcp_servers={"<name>"={enabled=false},…}`. An inline table is the one `-c` form that reaches a name holding a
//! `.` (Codex splits a dotted `-c` key on every dot and keeps quotes as part of the name). A name the file does not
//! declare must never be sent: Codex then reads it as a server without a transport and refuses the whole config.

use std::collections::BTreeSet;
use std::path::Path;

/// The names of the MCP servers `<codex_home>/config.toml` declares: none when there is no such file, an error when
/// it cannot be read or followed (the caller then never starts Codex, whose servers would stay on).
pub(crate) fn configured_mcp_servers(codex_home: &Path) -> Result<BTreeSet<String>, String> {
    let path = codex_home.join("config.toml");
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(BTreeSet::new()),
        Err(error) => return Err(format!("cannot read {}: {error}", path.display())),
    };
    mcp_server_names(&text)
        .ok_or_else(|| format!("cannot read the MCP servers of {}", path.display()))
}

/// The `-c` value that turns every named server off, or None when there is none.
pub(crate) fn mcp_servers_off_override(names: &BTreeSet<String>) -> Option<String> {
    if names.is_empty() {
        return None;
    }
    let entries: Vec<String> = names
        .iter()
        .map(|name| {
            format!(
                "{}={{enabled=false}}",
                super::codex_cli::toml_basic_string(name)
            )
        })
        .collect();
    Some(format!("mcp_servers={{{}}}", entries.join(",")))
}

/// Every `<name>` under the top-level `mcp_servers` table: `[mcp_servers.<name>…]` headers, keys of an
/// `[mcp_servers]` table, root dotted keys `mcp_servers.<name>.… =` and keys of an inline `mcp_servers = { … }`.
/// None when the text is not TOML this scanner can follow (Codex refuses such a file too).
pub(crate) fn mcp_server_names(text: &str) -> Option<BTreeSet<String>> {
    // A UTF-8 byte-order mark (Windows editors write one) is not part of the document.
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let mut scan = Scan {
        chars: text.chars().collect(),
        at: 0,
        names: BTreeSet::new(),
    };
    scan.document()?;
    Some(scan.names)
}

struct Scan {
    chars: Vec<char>,
    at: usize,
    names: BTreeSet<String>,
}

impl Scan {
    fn peek(&self) -> Option<char> {
        self.chars.get(self.at).copied()
    }

    fn peek_at(&self, offset: usize) -> Option<char> {
        self.chars.get(self.at + offset).copied()
    }

    fn eat(&mut self, ch: char) -> Option<()> {
        (self.peek() == Some(ch)).then(|| self.at += 1)
    }

    /// Spaces and tabs.
    fn blank(&mut self) {
        while matches!(self.peek(), Some(' ' | '\t')) {
            self.at += 1;
        }
    }

    /// Spaces, tabs, newlines and comments.
    fn space(&mut self) {
        loop {
            match self.peek() {
                Some(' ' | '\t' | '\r' | '\n') => self.at += 1,
                Some('#') => self.comment(),
                _ => return,
            }
        }
    }

    fn comment(&mut self) {
        while !matches!(self.peek(), None | Some('\n')) {
            self.at += 1;
        }
    }

    fn record(&mut self, path: &[String]) {
        if let [table, name, ..] = path
            && table == "mcp_servers"
        {
            self.names.insert(name.clone());
        }
    }

    fn document(&mut self) -> Option<()> {
        let mut table: Vec<String> = Vec::new();
        loop {
            self.space();
            match self.peek() {
                None => return Some(()),
                Some('[') => {
                    self.at += 1;
                    let array = self.eat('[').is_some();
                    self.blank();
                    table = self.key()?;
                    self.blank();
                    self.eat(']')?;
                    if array {
                        self.eat(']')?;
                    }
                    self.record(&table);
                }
                Some(_) => {
                    let key = self.key()?;
                    let path: Vec<String> = table.iter().cloned().chain(key).collect();
                    self.blank();
                    self.eat('=')?;
                    self.record(&path);
                    self.value(&path)?;
                }
            }
            // The rest of the line holds nothing but a comment.
            self.blank();
            match self.peek() {
                None | Some('\n' | '\r') => {}
                Some('#') => self.comment(),
                Some(_) => return None,
            }
        }
    }

    /// A dotted key: bare, `"basic"` or `'literal'` parts.
    fn key(&mut self) -> Option<Vec<String>> {
        let mut parts = Vec::new();
        loop {
            self.blank();
            let part = match self.peek()? {
                '"' => self.basic_string()?,
                '\'' => self.literal_string()?,
                _ => {
                    let start = self.at;
                    while self
                        .peek()
                        .is_some_and(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
                    {
                        self.at += 1;
                    }
                    if self.at == start {
                        return None;
                    }
                    self.chars[start..self.at].iter().collect()
                }
            };
            parts.push(part);
            self.blank();
            if self.eat('.').is_none() {
                return Some(parts);
            }
        }
    }

    fn value(&mut self, path: &[String]) -> Option<()> {
        self.blank();
        match self.peek()? {
            '"' => self.basic_string().map(drop),
            '\'' => self.literal_string().map(drop),
            '[' => {
                self.at += 1;
                loop {
                    self.space();
                    if self.eat(']').is_some() {
                        return Some(());
                    }
                    self.value(&[])?;
                    self.space();
                    if self.eat(',').is_none() {
                        self.space();
                        return self.eat(']');
                    }
                }
            }
            '{' => {
                self.at += 1;
                loop {
                    self.space();
                    if self.eat('}').is_some() {
                        return Some(());
                    }
                    let key = self.key()?;
                    let inner: Vec<String> = path.iter().cloned().chain(key).collect();
                    self.blank();
                    self.eat('=')?;
                    self.record(&inner);
                    self.value(&inner)?;
                    self.space();
                    if self.eat(',').is_none() {
                        self.space();
                        return self.eat('}');
                    }
                }
            }
            _ => {
                // A number, boolean or date: everything up to the end of the value.
                let start = self.at;
                while !matches!(
                    self.peek(),
                    None | Some(',' | ']' | '}' | '\n' | '\r' | '#')
                ) {
                    self.at += 1;
                }
                (self.at > start).then_some(())
            }
        }
    }

    /// A `"basic"` or `"""multi-line"""` string, its escapes decoded as TOML does (an unknown escape fails).
    fn basic_string(&mut self) -> Option<String> {
        self.eat('"')?;
        let multi = self.peek() == Some('"') && self.peek_at(1) == Some('"');
        if multi {
            self.at += 2;
        } else if self.peek() == Some('"') {
            self.at += 1;
            return Some(String::new());
        }
        let mut out = String::new();
        loop {
            match self.peek()? {
                '\\' => {
                    self.at += 1;
                    let escaped = self.peek()?;
                    self.at += 1;
                    let decoded = match escaped {
                        'b' => '\u{8}',
                        't' => '\t',
                        'n' => '\n',
                        'f' => '\u{c}',
                        'r' => '\r',
                        '"' => '"',
                        '\\' => '\\',
                        'u' => self.unicode_escape(4)?,
                        'U' => self.unicode_escape(8)?,
                        // A line-ending backslash of a multi-line string trims the line break and the blanks after it.
                        ' ' | '\t' | '\r' | '\n' if multi => {
                            self.at -= 1;
                            self.blank();
                            self.eat('\r');
                            self.eat('\n')?;
                            while matches!(self.peek(), Some(' ' | '\t' | '\r' | '\n')) {
                                self.at += 1;
                            }
                            continue;
                        }
                        _ => return None,
                    };
                    out.push(decoded);
                }
                '"' if !multi => {
                    self.at += 1;
                    return Some(out);
                }
                '"' if self.peek_at(1) == Some('"') && self.peek_at(2) == Some('"') => {
                    self.at += 3;
                    // Up to two more quotes may close the string as part of its content.
                    while self.peek() == Some('"') {
                        self.at += 1;
                    }
                    return Some(out);
                }
                '\n' if !multi => return None,
                ch => {
                    self.at += 1;
                    out.push(ch);
                }
            }
        }
    }

    /// The `digits` hex digits of a `\u`/`\U` escape as the scalar value they name.
    fn unicode_escape(&mut self, digits: usize) -> Option<char> {
        let hex: String = self.chars.get(self.at..self.at + digits)?.iter().collect();
        if !hex.chars().all(|c| c.is_ascii_hexdigit()) {
            return None;
        }
        self.at += digits;
        char::from_u32(u32::from_str_radix(&hex, 16).ok()?)
    }

    /// A `'literal'` or `'''multi-line'''` string.
    fn literal_string(&mut self) -> Option<String> {
        self.eat('\'')?;
        let multi = self.peek() == Some('\'') && self.peek_at(1) == Some('\'');
        if multi {
            self.at += 2;
        } else if self.peek() == Some('\'') {
            self.at += 1;
            return Some(String::new());
        }
        let mut out = String::new();
        loop {
            match self.peek()? {
                '\'' if !multi => {
                    self.at += 1;
                    return Some(out);
                }
                '\'' if self.peek_at(1) == Some('\'') && self.peek_at(2) == Some('\'') => {
                    self.at += 3;
                    while self.peek() == Some('\'') {
                        self.at += 1;
                    }
                    return Some(out);
                }
                '\n' if !multi => return None,
                ch => {
                    self.at += 1;
                    out.push(ch);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(text: &str) -> Vec<String> {
        mcp_server_names(text).unwrap().into_iter().collect()
    }

    #[test]
    fn every_toml_form_of_a_server_is_found() {
        let text = r#"
# A provider of the account's own: stays.
model_provider = "myprov"
mcp_servers.rooted.command = "a"   # a root dotted key
mcp_servers = { "in.line" = { command = "b" }, plain = { url = "http://x" } }

[model_providers.myprov]
name = "My Provider"
base_url = "http://127.0.0.1:9/v1"
notes = """
[mcp_servers.not_a_server]
"""
args = [
  "[mcp_servers.also_not]", 'x',
  [1, 2],
]

[mcp_servers]
direct = { command = "c" }
dotted.command = "d"

[mcp_servers.alpha]
command = "node"
args = ["-e", "1"]

[mcp_servers."beta.two".env]
KEY = 'v'

[ mcp_servers . 'gamma' ]
url = "http://127.0.0.1:9/mcp"

[profiles.fast]
model = "m"
"#;
        assert_eq!(
            names(text),
            [
                "alpha", "beta.two", "direct", "dotted", "gamma", "in.line", "plain", "rooted"
            ]
        );
    }

    #[test]
    fn a_config_without_servers_names_none() {
        assert!(names("model = \"gpt\"\n[mcp_servers]\n").is_empty());
        assert!(names("").is_empty());
        assert_eq!(mcp_servers_off_override(&BTreeSet::new()), None);
    }

    #[test]
    fn the_override_turns_each_server_off_by_its_quoted_name() {
        let names: BTreeSet<String> = ["alpha", "beta.two"].map(str::to_owned).into();
        assert_eq!(
            mcp_servers_off_override(&names).as_deref(),
            Some(r#"mcp_servers={"alpha"={enabled=false},"beta.two"={enabled=false}}"#)
        );
    }

    #[test]
    fn a_missing_file_names_none() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(configured_mcp_servers(dir.path()), Ok(BTreeSet::new()));
    }

    #[test]
    fn a_byte_order_mark_does_not_hide_a_server() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("config.toml"),
            "\u{feff}[mcp_servers.foo]\ncommand = \"node\"\n",
        )
        .unwrap();
        let names: Vec<String> = configured_mcp_servers(dir.path())
            .unwrap()
            .into_iter()
            .collect();
        assert_eq!(names, ["foo"]);
    }

    #[test]
    fn escaped_names_are_decoded_as_toml_does() {
        let text = r#"
[mcp_servers."foo"]
command = "a"
[mcp_servers."\U0001F600x"]
command = "b"
[mcp_servers."q\"t\\b\tc"]
command = "c"
"#;
        assert_eq!(names(text), ["foo", "q\"t\\b\tc", "\u{1F600}x"]);
        assert_eq!(mcp_server_names(r#"[mcp_servers."\q"]"#), None);
        assert_eq!(mcp_server_names(r#"[mcp_servers."\uD800"]"#), None);
    }

    #[test]
    fn an_unreadable_config_is_an_error() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("config.toml"),
            "[mcp_servers.foo\ncommand = \"a\"\n",
        )
        .unwrap();
        assert!(configured_mcp_servers(dir.path()).is_err());
        let not_a_file = tempfile::tempdir().unwrap();
        std::fs::create_dir(not_a_file.path().join("config.toml")).unwrap();
        assert!(configured_mcp_servers(not_a_file.path()).is_err());
    }
}
