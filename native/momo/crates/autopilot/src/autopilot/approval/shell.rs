//! The approval card's simple commands, in the order the bridge's parseShell inspects them.
//! Work in UTF-16 units as the bridge does, including its 256-unit heredoc lookahead.
use crate::fs::order::is_js_space;
use std::mem;

const MAX_DEPTH: usize = 6;
pub(super) const TOO_DEEP: &str = "\0too-deep";

#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct Simple {
    pub(super) argv: Vec<String>,
    pub(super) redirects: Vec<String>,
    pub(super) heredocs: Vec<String>,
}

// Only punctuation and whitespace are classified by character. Word and delimiter contents
// keep the original units, including both halves of supplementary Unicode characters.
fn char_at(src: &[u16], at: usize) -> char {
    src.get(at)
        .and_then(|&c| char::from_u32(u32::from(c)))
        .unwrap_or('\0')
}

fn next(src: &[u16], from: usize, ascii: u8) -> usize {
    let from = from.min(src.len());
    src[from..]
        .iter()
        .position(|&c| c == u16::from(ascii))
        .map_or(src.len(), |n| from + n)
}

fn operator(c: char) -> bool {
    matches!(
        c,
        ' ' | '\t' | '\n' | ';' | '&' | '|' | '(' | ')' | '<' | '>'
    )
}

struct Heredoc {
    delimiter: Vec<u16>,
    strip: bool,
}

impl Heredoc {
    // The tabs of <<- are stripped for delimiter comparison only. The interpreter will
    // inspect the original body, including tabs, with no trailing line separator.
    fn body<'a>(&self, src: &'a [u16], pos: &mut usize) -> &'a [u16] {
        let begin = *pos;
        let mut stop = begin;
        while *pos < src.len() {
            let end = next(src, *pos, b'\n');
            let line = &src[*pos..end];
            *pos = (end + 1).min(src.len());
            let tabs = if self.strip {
                line.iter().take_while(|&&c| c == u16::from(b'\t')).count()
            } else {
                0
            };
            if line[tabs..] == self.delimiter {
                break;
            }
            stop = end;
        }
        &src[begin..stop]
    }
}

/// The delimiter match used when finding a substitution's closing parenthesis.
fn heredoc_at(src: &[u16]) -> Option<(Heredoc, usize)> {
    let src = &src[..src.len().min(256)];
    // The optional '-' in <<- can itself be the unquoted delimiter.
    let delimiter = |strip: bool| {
        let mut pos = if strip { 3 } else { 2 };
        while matches!(char_at(src, pos), ' ' | '\t') {
            pos += 1;
        }
        let c = char_at(src, pos);
        let (start, end, after) = if matches!(c, '\'' | '"') {
            let closing = next(src, pos + 1, c as u8);
            if closing == src.len() {
                return None;
            }
            (pos + 1, closing, closing + 1)
        } else {
            let mut end = pos;
            while end < src.len() {
                let c = char_at(src, end);
                if is_js_space(c)
                    || matches!(c, ';' | '&' | '|' | '(' | ')' | '<' | '>' | '\'' | '"')
                {
                    break;
                }
                end += 1;
            }
            if end == pos {
                return None;
            }
            let escaped = c == '\\' && end > pos + 1;
            (pos + usize::from(escaped), end, end)
        };
        Some((
            Heredoc {
                delimiter: src[start..end].to_vec(),
                strip,
            },
            after,
        ))
    };
    if char_at(src, 2) == '-'
        && let Some(found) = delimiter(true)
    {
        return Some(found);
    }
    delimiter(false)
}

fn match_paren(src: &[u16], open: usize) -> usize {
    let mut depth = 0;
    let mut docs = Vec::<Heredoc>::new();
    let arithmetic = char_at(src, open + 1) == '(';
    let mut pos = open;
    while pos < src.len() {
        match char_at(src, pos) {
            '\\' => pos += 2,
            '\'' => pos = next(src, pos + 1, b'\'') + 1,
            '"' => {
                pos += 1;
                while pos < src.len() && char_at(src, pos) != '"' {
                    pos += if char_at(src, pos) == '\\' { 2 } else { 1 };
                }
                pos += 1;
            }
            '<' if !arithmetic && char_at(src, pos + 1) == '<' && char_at(src, pos + 2) != '<' => {
                if let Some((doc, len)) = heredoc_at(&src[pos..]) {
                    docs.push(doc);
                    pos += len;
                } else {
                    pos += 2;
                }
            }
            '\n' => {
                pos += 1;
                for doc in docs.drain(..) {
                    doc.body(src, &mut pos);
                }
            }
            '(' => {
                depth += 1;
                pos += 1;
            }
            ')' => {
                depth -= 1;
                if depth == 0 {
                    return pos;
                }
                pos += 1;
            }
            _ => pos += 1,
        }
    }
    src.len()
}

#[derive(Default)]
struct Parser<'a> {
    src: &'a [u16],
    depth: usize,
    pos: usize,
    commands: Vec<Simple>,
    current: Simple,
    current_docs: Vec<Heredoc>,
    // Heredocs are read after the whole line ends, even ones belonging to an earlier
    // command in a pipeline (or to an empty command omitted from the output).
    docs: Vec<(Heredoc, Option<usize>)>,
}

impl Parser<'_> {
    fn end_command(&mut self) {
        let index = if self.current.argv.is_empty() && self.current.redirects.is_empty() {
            None
        } else {
            let index = self.commands.len();
            self.commands.push(mem::take(&mut self.current));
            Some(index)
        };
        self.docs
            .extend(self.current_docs.drain(..).map(|doc| (doc, index)));
    }

    fn read_word(&mut self) -> Vec<u16> {
        let src = self.src;
        let mut word = Vec::new();
        let mut double = false;
        while self.pos < src.len() {
            let pos = self.pos;
            let c = char_at(src, pos);
            let next_char = char_at(src, pos + 1);
            match c {
                '\\' => {
                    if (double || next_char != '\n')
                        && let Some(unit) = src.get(pos + 1)
                    {
                        word.push(*unit);
                    }
                    self.pos += 2;
                }
                '\'' if !double => {
                    let end = next(src, pos + 1, b'\'');
                    word.extend_from_slice(&src[pos + 1..end]);
                    self.pos = end + 1;
                }
                '"' => {
                    double = !double;
                    self.pos += 1;
                }
                _ if c == '`'
                    || (next_char == '(' && (c == '$' || (!double && matches!(c, '<' | '>')))) =>
                {
                    let (from, end) = if c == '`' {
                        (pos + 1, next(src, pos + 1, b'`'))
                    } else {
                        (pos + 2, match_paren(src, pos + 1))
                    };
                    self.commands
                        .extend(parse_units(&src[from..end], self.depth + 1));
                    word.extend("$()".encode_utf16());
                    self.pos = end + 1;
                }
                _ if !double && operator(c) => break,
                _ => {
                    word.push(src[pos]);
                    self.pos += 1;
                }
            }
        }
        word
    }

    fn redirect(&mut self) {
        let start = self.pos;
        self.pos += if char_at(self.src, start) == '&' {
            2
        } else {
            1
        };
        while matches!(char_at(self.src, self.pos), '>' | '<' | '|' | '&' | '-') {
            if char_at(self.src, self.pos) == '-'
                && !(self.pos == start + 2
                    && char_at(self.src, start) == '<'
                    && char_at(self.src, start + 1) == '<')
            {
                break;
            }
            self.pos += 1;
        }
        let op = String::from_utf16_lossy(&self.src[start..self.pos]);
        while matches!(char_at(self.src, self.pos), ' ' | '\t') {
            self.pos += 1;
        }
        let target = self.read_word();
        if op == "<<" || op == "<<-" {
            self.current_docs.push(Heredoc {
                delimiter: target,
                strip: op == "<<-",
            });
            return;
        }
        let target = String::from_utf16_lossy(&target);
        if (op.ends_with('&') || op.contains(">&") || op.contains("<&"))
            && (target == "-" || digits(&target))
        {
            return;
        }
        if op.starts_with('>') || op.starts_with("&>") || op.starts_with("<>") {
            self.current.redirects.push(target);
        }
    }

    fn run(mut self) -> Vec<Simple> {
        while self.pos < self.src.len() {
            let c = char_at(self.src, self.pos);
            let following = char_at(self.src, self.pos + 1);
            match c {
                ' ' | '\t' => self.pos += 1,
                '\n' => {
                    self.pos += 1;
                    self.end_command();
                    for (doc, index) in self.docs.drain(..) {
                        let body = doc.body(self.src, &mut self.pos);
                        if let Some(index) = index {
                            self.commands[index]
                                .heredocs
                                .push(String::from_utf16_lossy(body));
                        }
                    }
                }
                '#' if self.current.argv.is_empty()
                    && (self.pos == 0 || is_js_space(char_at(self.src, self.pos - 1))) =>
                {
                    self.pos = next(self.src, self.pos, b'\n');
                }
                ';' | '(' | ')' | '|' | '&' if c != '&' || following != '>' => {
                    self.end_command();
                    self.pos += if (c == '|' && matches!(following, '|' | '&'))
                        || (c == '&' && following == '&')
                    {
                        2
                    } else {
                        1
                    };
                }
                '<' | '>' | '&' => self.redirect(),
                _ => {
                    let word = String::from_utf16_lossy(&self.read_word());
                    if word.is_empty()
                        && self.pos < self.src.len()
                        && !operator(char_at(self.src, self.pos))
                    {
                        self.pos += 1;
                    }
                    if digits(&word) && matches!(char_at(self.src, self.pos), '<' | '>') {
                        continue;
                    }
                    self.current.argv.push(word);
                }
            }
        }
        self.end_command();
        self.commands
    }
}

fn digits(word: &str) -> bool {
    !word.is_empty() && word.bytes().all(|b| b.is_ascii_digit())
}

fn parse_units(src: &[u16], depth: usize) -> Vec<Simple> {
    if depth > MAX_DEPTH {
        return vec![Simple {
            argv: vec![TOO_DEEP.to_owned()],
            ..Simple::default()
        }];
    }
    Parser {
        src,
        depth,
        ..Parser::default()
    }
    .run()
}

pub(super) fn parse_shell(src: &str, depth: usize) -> Vec<Simple> {
    parse_units(&src.encode_utf16().collect::<Vec<_>>(), depth)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nested_substitutions_precede_their_owners() {
        let commands = parse_shell(
            "echo \"$(outer $(inner) 'a;b')\" `other` x<(third) '한😀' a\\\nb #word",
            0,
        );
        let words: Vec<_> = commands.iter().map(|c| c.argv.join(" ")).collect();
        assert_eq!(
            words,
            [
                "inner",
                "outer $() a;b",
                "other",
                "third",
                "echo $() $() x$() 한😀 ab #word"
            ]
        );
        assert_eq!(parse_shell("next", 7)[0].argv, [TOO_DEEP]);
        assert_eq!(parse_shell("echo $(x)", 6)[0].argv, [TOO_DEEP]);
    }

    #[test]
    fn heredocs_attach_in_source_order_across_pipes_and_substitutions() {
        let cmds = parse_shell(
            "sh <<A | cat <<-B; echo \"$(cat <<'C'\nit's ) done\nC\n)\"\naaa\nA\n\tbbb\n\tB\nafter",
            0,
        );
        assert_eq!(cmds.len(), 5);
        assert_eq!(cmds[0].heredocs, ["aaa"]);
        assert_eq!(cmds[1].heredocs, ["\tbbb"]);
        assert_eq!(cmds[2].heredocs, ["it's ) done"]);
        assert_eq!(cmds[3].argv, ["echo", "$()"]);
        assert_eq!(cmds[4].argv, ["after"]);
        assert_eq!(
            parse_shell("echo $((1 << 2)) && after", 0)
                .last()
                .unwrap()
                .argv,
            ["after"]
        );
    }

    #[test]
    fn redirects_keep_outputs_and_discard_descriptor_duplication() {
        let cmds = parse_shell(
            "# comment\nwrite 2>&1 <>a &>>b >|c 7>&- <reader >'two words'; only",
            0,
        );
        assert_eq!(cmds[0].argv, ["write"]);
        assert_eq!(cmds[0].redirects, ["a", "b", "c", "two words"]);
        assert_eq!(cmds[1].argv, ["only"]);
    }
}
