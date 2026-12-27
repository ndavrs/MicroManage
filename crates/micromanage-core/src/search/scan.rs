//! Splits query text into tokens, only as far as MicroManage needs: to know
//! which operators a query uses and what surrounds the cursor. KayCue decides
//! whether a query is valid. The rules for text, names and comments are its
//! lexer's.

use std::ops::Range;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Tok {
    /// A name, keyword or word operator, with its `!` or `~`.
    Word(String),
    /// `['a name']`.
    Quoted(String),
    /// Text in quotes, without its escapes.
    Str {
        value: String,
        closed: bool,
    },
    Number(String),
    Punct(&'static str),
    Comment,
    Other,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Token {
    pub tok: Tok,
    pub span: Range<usize>,
}

impl Token {
    pub fn is(&self, punct: &str) -> bool {
        matches!(self.tok, Tok::Punct(p) if p == punct)
    }

    pub fn word(&self) -> Option<&str> {
        match &self.tok {
            Tok::Word(w) => Some(w),
            _ => None,
        }
    }

    /// The name, quoted or not.
    pub fn name(&self) -> Option<&str> {
        match &self.tok {
            Tok::Word(w) | Tok::Quoted(w) => Some(w),
            _ => None,
        }
    }
}

const PUNCTUATION: [&str; 23] = [
    "==", "!=", "=~", "!~", "<=", ">=", "..", ".", "|", "(", ")", ",", "=", "<", ">", "+", "-",
    "*", "/", "%", ";", "[", "]",
];

fn is_word(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_'
}

/// Reads the quoted text that starts at `at`. Returns the value, where it ends
/// and whether it was closed.
fn string(text: &str, at: usize, verbatim: bool) -> (String, usize, bool) {
    let mut chars = text[at..].char_indices().peekable();
    let quote = chars.next().map_or('\'', |(_, c)| c);
    let mut value = String::new();
    while let Some((i, c)) = chars.next() {
        if c == '\n' {
            return (value, at + i, false);
        }
        if c == quote {
            if verbatim && chars.peek().is_some_and(|(_, n)| *n == quote) {
                chars.next();
                value.push(quote);
                continue;
            }
            return (value, at + i + c.len_utf8(), true);
        }
        if c == '\\' && !verbatim {
            match chars.next() {
                Some((_, 'n')) => value.push('\n'),
                Some((_, 't')) => value.push('\t'),
                Some((_, 'r')) => value.push('\r'),
                Some((_, n)) => value.push(n),
                None => {}
            }
            continue;
        }
        value.push(c);
    }
    (value, text.len(), false)
}

/// Every token, comments included. Never fails, because the text may still be
/// being typed.
pub(crate) fn scan(text: &str) -> Vec<Token> {
    let mut out = Vec::new();
    let mut pos = 0;
    while let Some(c) = text[pos..].chars().next() {
        let rest = &text[pos..];
        let next = rest[c.len_utf8()..].chars().next();
        let (tok, end) = if c.is_ascii_whitespace() {
            pos += 1;
            continue;
        } else if rest.starts_with("//") {
            (Tok::Comment, pos + rest.find('\n').unwrap_or(rest.len()))
        } else if c == '"' || c == '\'' {
            let (value, end, closed) = string(text, pos, false);
            (Tok::Str { value, closed }, end)
        } else if c == '@' && matches!(next, Some('"' | '\'')) {
            let (value, end, closed) = string(text, pos + 1, true);
            (Tok::Str { value, closed }, end)
        } else if c == '[' && matches!(next, Some('"' | '\'')) {
            let (value, end, closed) = string(text, pos + 1, false);
            if closed && text[end..].starts_with(']') {
                (Tok::Quoted(value), end + 1)
            } else {
                (Tok::Other, end)
            }
        } else if c.is_ascii_digit() {
            let n = rest.find(|c| !is_word(c)).unwrap_or(rest.len());
            (Tok::Number(rest[..n].to_string()), pos + n)
        } else if is_word(c)
            || (c == '!' && next.is_some_and(|n| is_word(n) && !n.is_ascii_digit()))
        {
            let body = &rest[1..];
            let mut n = 1 + body.find(|c| !is_word(c)).unwrap_or(body.len());
            if matches!(&rest[..n], "in" | "!in") && rest[n..].starts_with('~') {
                n += 1;
            }
            (Tok::Word(rest[..n].to_string()), pos + n)
        } else if let Some(p) = PUNCTUATION.iter().find(|p| rest.starts_with(**p)) {
            (Tok::Punct(p), pos + p.len())
        } else {
            (Tok::Other, pos + c.len_utf8())
        };
        out.push(Token {
            tok,
            span: pos..end,
        });
        pos = end;
    }
    out
}

/// The operators after the table, each as its tokens without the `|`.
pub(crate) fn operators(tokens: &[Token]) -> impl Iterator<Item = &[Token]> {
    tokens.split(|t| t.is("|")).skip(1)
}

/// Whether an operator can give `name` a new meaning. Only `extend` and
/// `project` compute columns outside totals. An item that could is one that
/// names its result `name`, or an unnamed one that computes something from it,
/// such as `bin(id, 10)`, which KQL also calls `id`.
pub(crate) fn redefines(op: &[Token], name: &str) -> bool {
    let Some((first, items)) = op.split_first() else {
        return false;
    };
    if !matches!(first.word(), Some("extend" | "project")) {
        return false;
    }
    let mut depth = 0i32;
    items
        .split(|t| {
            depth += i32::from(t.is("(")) - i32::from(t.is(")"));
            depth == 0 && t.is(",")
        })
        .any(|item| match item {
            [_] => false,
            [n, eq, ..] if eq.is("=") => n.name() == Some(name),
            _ => item
                .iter()
                .enumerate()
                .any(|(i, t)| t.name() == Some(name) && !(i > 0 && item[i - 1].is("."))),
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words(text: &str) -> Vec<String> {
        scan(text)
            .into_iter()
            .map(|t| text[t.span].to_string())
            .collect()
    }

    #[test]
    fn text_names_and_comments_hide_their_pipes() {
        let q = r#"Events | where text == 'a | \' b' and ['x|y'] !in~ (@"c:\", 1.5h) // z | count"#;
        assert_eq!(
            words(q),
            [
                "Events",
                "|",
                "where",
                "text",
                "==",
                r"'a | \' b'",
                "and",
                "['x|y']",
                "!in~",
                "(",
                r#"@"c:\""#,
                ",",
                "1",
                ".",
                "5h",
                ")",
                "// z | count"
            ]
        );
        assert_eq!(operators(&scan(q)).count(), 1);
        let t = scan("x == 'it\\'s é");
        assert_eq!(
            t.last().unwrap().tok,
            Tok::Str {
                value: "it's é".into(),
                closed: false
            }
        );
    }

    #[test]
    fn a_column_keeps_its_meaning_unless_an_item_computes_it() {
        let redefined = |q: &str| operators(&scan(q)).any(|op| redefines(op, "id"));
        for q in [
            "Events | project ts, id",
            "Events | extend next = id + 1, bin(ts, 1h)",
            "Events | where id == 5 | project id, input.id",
            "Events | extend x = iff(tool == 'a', 1, id)",
        ] {
            assert!(!redefined(q), "{q}");
        }
        for q in [
            "Events | extend id = 5",
            "Events | project ts, id = line",
            "Events | extend ['id'] = line",
            "Events | project ts, bin(id, 10)",
        ] {
            assert!(redefined(q), "{q}");
        }
    }
}
