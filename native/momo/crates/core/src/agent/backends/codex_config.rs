//! The MCP servers a Codex `config.toml` declares, read without a TOML crate.
//!
//! Codex merges a `-c mcp_servers={}` override into the user's table instead of replacing it (0.172/0.173), so a
//! throwaway session (automatic titles) turns every declared server off by name:
//! `-c mcp_servers={"<name>"={enabled=false},…}`. An inline table is the one `-c` form that reaches a name holding a
//! `.` (Codex splits a dotted `-c` key on every dot and keeps quotes as part of the name). A name the file does not
//! declare must never be sent: Codex then reads it as a server without a transport and refuses the whole config.

use std::collections::BTreeSet;
use std::path::Path;

/// The names of the MCP servers `<codex_home>/config.toml` declares (none when the file is missing or unreadable).
pub(crate) fn configured_mcp_servers(codex_home: &Path) -> BTreeSet<String> {
    std::fs::read_to_string(codex_home.join("config.toml"))
        .ok()
        .and_then(|text| mcp_server_names(&text))
        .unwrap_or_default()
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

    /// A `"basic"` or `"""multi-line"""` string; escapes keep the escaped character (enough for a server name).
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
                    out.push(match escaped {
                        'n' => '\n',
                        't' => '\t',
                        'r' => '\r',
                        other => other,
                    });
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
        assert!(configured_mcp_servers(dir.path()).is_empty());
    }
}
