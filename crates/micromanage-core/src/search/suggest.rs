//! What the query bar suggests: KayCue's completions and hover text, plus the
//! values and input keys that the index holds.

use std::ops::Range;

use kaycue::CompletionKind;
use rusqlite::types::Value;

use super::query::{literal, with_filter};
use super::scan::{Tok, Token, scan};
use super::schema::{text_source, translator};
use super::{Result, Search};
use crate::time::Ts;

/// Values offered at once.
const VALUES: usize = 8;
/// A longer value is no use as a suggestion.
const VALUE_CHARS: usize = 96;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Suggestion {
    pub label: String,
    /// The text that replaces [`Suggestions::replace`].
    pub insert: String,
    /// A type or a signature, or empty.
    pub detail: String,
}

/// Suggestions at one position of the query.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Suggestions {
    /// The bytes of the query that a suggestion replaces.
    pub replace: Range<usize>,
    pub items: Vec<Suggestion>,
}

/// What a word of the query means.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hover {
    pub span: Range<usize>,
    pub title: String,
    /// Can be empty.
    pub text: String,
}

/// Suggestions that need the index.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Lookup {
    replace: Range<usize>,
    prefix: String,
    what: What,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum What {
    /// Values of a text column.
    Column(&'static str),
    /// Text values at a path of the tool input: as SQLite and as KQL write it.
    Input { json: String, kql: String },
    /// Keys below a path of the tool input.
    Keys {
        json: String,
        kql: String,
        tool: Option<String>,
    },
}

impl Suggestions {
    /// The bytes that suggestion `i` replaces and the text it puts there. What
    /// the text already has after them is not added twice.
    pub fn edit(&self, text: &str, i: usize) -> Option<(Range<usize>, String)> {
        let mut insert = self.items.get(i)?.insert.clone();
        let after = text.get(self.replace.end..)?;
        if insert.ends_with('(') && after.starts_with('(')
            || insert.ends_with(' ') && after.starts_with(' ')
        {
            insert.pop();
        }
        Some((self.replace.clone(), insert))
    }

    /// Adds the values or keys from the index. Values come before KayCue's
    /// columns and functions, and keys after the paths KayCue knows.
    pub fn with_index(self, found: Suggestions, values: bool) -> Suggestions {
        if self.items.is_empty() || self.replace != found.replace {
            return found;
        }
        let (mut items, more) = if values {
            (found.items, self.items)
        } else {
            (self.items, found.items)
        };
        for item in more {
            if !items.iter().any(|i| i.label == item.label) {
                items.push(item);
            }
        }
        Suggestions {
            replace: self.replace,
            items,
        }
    }
}

impl Lookup {
    /// Values rather than input keys.
    pub fn is_value(&self) -> bool {
        !matches!(self.what, What::Keys { .. })
    }
}

/// KayCue's suggestions: the table, operators, columns, functions and keywords,
/// each with what always comes after it.
pub fn complete(text: &str, cursor: usize) -> Suggestions {
    let c = translator().complete(text, cursor);
    Suggestions {
        replace: c.replace.start..c.replace.end,
        items: c
            .items
            .into_iter()
            .map(|i| {
                let after = match i.kind {
                    CompletionKind::Table => " | ",
                    CompletionKind::Operator | CompletionKind::Keyword => " ",
                    CompletionKind::Function | CompletionKind::Aggregate
                        if i.detail.starts_with(&format!("{}()", i.label)) =>
                    {
                        "()"
                    }
                    CompletionKind::Function | CompletionKind::Aggregate => "(",
                    _ => "",
                };
                Suggestion {
                    label: i.label,
                    insert: i.insert_text + after,
                    detail: i.detail,
                }
            })
            .collect(),
    }
}

pub fn hover(text: &str, at: usize) -> Option<Hover> {
    translator().hover(text, at).map(|h| Hover {
        span: h.span.start..h.span.end,
        title: h.title,
        text: h.documentation,
    })
}

/// Comparisons whose other side can be a value of the column.
fn compares(t: &Token) -> bool {
    match &t.tok {
        Tok::Punct(p) => matches!(*p, "==" | "!=" | "=~" | "!~"),
        Tok::Word(w) => matches!(
            w.trim_start_matches('!'),
            "contains"
                | "contains_cs"
                | "startswith"
                | "startswith_cs"
                | "endswith"
                | "endswith_cs"
        ),
        _ => false,
    }
}

fn is_in(t: &Token) -> bool {
    matches!(t.word(), Some("in" | "in~" | "!in" | "!in~"))
}

/// A word that a column can follow, so `where ['a']` is not a path into `where`.
fn is_keyword(t: &Token) -> bool {
    matches!(
        t.word(),
        Some("where" | "filter" | "and" | "or" | "by" | "project" | "extend" | "distinct")
    )
}

/// The tokens before a comparison, when a value comes next: `x ==`, or
/// `x in ('a',`.
fn compared(tokens: &[Token]) -> Option<&[Token]> {
    let (last, rest) = tokens.split_last()?;
    if compares(last) {
        return Some(rest);
    }
    let open = tokens
        .iter()
        .rposition(|t| !t.is(",") && !matches!(t.tok, Tok::Str { closed: true, .. }))?;
    if !tokens[open].is("(") || matches!(last.tok, Tok::Str { .. }) {
        return None;
    }
    let (word, rest) = tokens[..open].split_last()?;
    is_in(word).then_some(rest)
}

/// The column at the end of the tokens and the path into it, written for SQLite
/// and for KQL: `input.a['b'][0]` is `$."a"."b"[0]`.
fn path(tokens: &[Token]) -> Option<(&str, String, String)> {
    let mut json = String::new();
    let mut kql = String::new();
    let mut end = tokens.len();
    loop {
        let last = tokens.get(end.checked_sub(1)?)?;
        let before = end.checked_sub(2).map(|i| &tokens[i]);
        let (step, start) = match (&last.tok, before) {
            (Tok::Word(key), Some(dot)) if dot.is(".") => (key_path(key)?, end - 2),
            (Tok::Quoted(key), Some(dot)) if dot.is(".") => (key_path(key)?, end - 2),
            (Tok::Quoted(key), Some(b))
                if b.is("]") || b.name().is_some() && !is_keyword(b) && !compares(b) =>
            {
                (key_path(key)?, end - 1)
            }
            (
                Tok::Punct("]"),
                Some(Token {
                    tok: Tok::Number(n),
                    ..
                }),
            ) if end >= 3 => {
                let n: u32 = n.parse().ok()?;
                (format!("[{n}]"), end - 3)
            }
            _ => {
                return Some((
                    last.name()?,
                    format!("${json}"),
                    format!("{}{kql}", last.name()?),
                ));
            }
        };
        json.insert_str(0, &step);
        kql.insert_str(
            0,
            &match last.name() {
                Some(key) => format!("[{}]", literal(key)),
                None => step,
            },
        );
        end = start;
    }
}

fn key_path(key: &str) -> Option<String> {
    (!key.contains(['"', '\\'])).then(|| format!(".\"{key}\""))
}

/// The tool that the query compares with `==`, if any.
fn named_tool(tokens: &[Token]) -> Option<String> {
    tokens
        .windows(3)
        .find_map(|w| match (w[0].name(), &w[2].tok) {
            (
                Some("tool"),
                Tok::Str {
                    value,
                    closed: true,
                },
            ) if w[1].is("==") => Some(value.clone()),
            _ => None,
        })
}

/// What the index can suggest at this position: values after a comparison, or
/// keys after `input.`.
pub fn lookup(text: &str, cursor: usize) -> Option<Lookup> {
    let all = scan(text);
    let tokens = scan(text.get(..cursor)?);
    let (last, before) = tokens.split_last()?;
    let at_end = last.span.end == cursor;
    if matches!(last.tok, Tok::Comment) {
        return None;
    }
    // A key being typed, or just the dot before it.
    let (typed, rest) = match &last.tok {
        Tok::Word(w) if at_end => (w.as_str(), before),
        _ => ("", &tokens[..]),
    };
    if let Some((dot, column)) = rest.split_last()
        && dot.is(".")
        && dot.span.end == cursor - typed.len()
    {
        let (name, json, kql) = path(column)?;
        return (name == "input").then(|| Lookup {
            replace: dot.span.end..cursor,
            prefix: typed.to_string(),
            what: What::Keys {
                json,
                kql,
                tool: named_tool(&all),
            },
        });
    }
    let (prefix, replace, rest) = match &last.tok {
        Tok::Str {
            value,
            closed: false,
        } => {
            // Take the rest of the text's last word and its quote along.
            let end = all
                .iter()
                .find(|t| t.span.start == last.span.start)
                .filter(|t| matches!(t.tok, Tok::Str { closed: true, .. }))
                .map(|t| t.span.end)
                .filter(|end| !text[cursor..*end].contains(char::is_whitespace))
                .unwrap_or(cursor);
            (value.clone(), last.span.start..end, before)
        }
        _ => (String::new(), cursor..cursor, &tokens[..]),
    };
    let (name, json, kql) = path(compared(rest)?)?;
    let what = if name == "input" {
        What::Input { json, kql }
    } else if json == "$" {
        What::Column(text_source(name)?)
    } else {
        return None;
    };
    Some(Lookup {
        replace,
        prefix,
        what,
    })
}

/// Escapes `%`, `_` and `\` for a LIKE pattern with `ESCAPE '\'`.
fn starts_with(prefix: &str) -> Value {
    let mut out = String::with_capacity(prefix.len() + 1);
    for c in prefix.chars() {
        if matches!(c, '%' | '_' | '\\') {
            out.push('\\');
        }
        out.push(c);
    }
    out.push('%');
    Value::Text(out)
}

impl Search<'_> {
    /// The values or keys in the time range that start with what was typed, most
    /// frequent first. They do not depend on the rest of the unfinished query.
    pub fn suggest(&self, at: &Lookup, range: Option<(Ts, Ts)>) -> Result<Suggestions> {
        let (from, to) = range.unwrap_or((Ts::MIN, Ts::MAX));
        let mut args = vec![Value::Integer(from), Value::Integer(to)];
        let sql = match &at.what {
            What::Column(column) => format!(
                "SELECT {column} AS v, COUNT(*) AS n FROM temp.search_events
                 WHERE ts BETWEEN ?1 AND ?2 AND v <> '' AND length(v) <= {VALUE_CHARS}
                 AND v LIKE ?3 ESCAPE '\\' GROUP BY v ORDER BY n DESC, v LIMIT 40"
            ),
            What::Input { json, .. } => {
                args.push(Value::Text(json.clone()));
                format!(
                    "SELECT json_extract(input, ?3) AS v, COUNT(*) AS n FROM temp.search_events
                     WHERE ts BETWEEN ?1 AND ?2 AND json_type(input, ?3) = 'text'
                     AND length(v) <= {VALUE_CHARS}
                     AND v LIKE ?4 ESCAPE '\\' GROUP BY v ORDER BY n DESC, v LIMIT 40"
                )
            }
            What::Keys { json, tool, .. } => {
                args.push(Value::Text(json.clone()));
                args.push(tool.clone().map_or(Value::Null, Value::Text));
                "SELECT j.key AS v, COUNT(*) AS n FROM temp.search_events e, json_each(e.input, ?3) j
                 WHERE e.ts BETWEEN ?1 AND ?2 AND e.kind = 'tool_use' AND (?4 IS NULL OR e.tool = ?4)
                 AND typeof(j.key) = 'text' AND v LIKE ?5 ESCAPE '\\'
                 GROUP BY v ORDER BY n DESC, v LIMIT 40"
                    .to_string()
            }
        };
        args.push(starts_with(&at.prefix));
        let values = (|| {
            let mut stmt = self.index.conn.prepare(&sql)?;
            stmt.query_map(rusqlite::params_from_iter(args), |r| r.get::<_, String>(0))?
                .collect::<rusqlite::Result<Vec<_>>>()
        })()
        .map_err(|e| self.error(e))?;
        let valid = |query: &str| translator().check(query).is_empty();
        let items = values
            .into_iter()
            .filter(|v| !v.contains(char::is_control))
            .filter_map(|v| {
                let insert = match &at.what {
                    What::Column(_) => literal(&v),
                    // KayCue rejects text that JSON could also mean as a number or a date.
                    What::Input { kql, .. } => {
                        valid(&with_filter("Events", kql, &v, false)).then(|| literal(&v))?
                    }
                    What::Keys { kql, .. } => [v.clone(), format!("[{}]", literal(&v))]
                        .into_iter()
                        .find(|key| valid(&format!("Events | project x = {kql}.{key}")))?,
                };
                Some(Suggestion {
                    label: v,
                    insert,
                    detail: String::new(),
                })
            })
            .take(VALUES)
            .collect();
        Ok(Suggestions {
            replace: at.replace.clone(),
            items,
        })
    }
}
