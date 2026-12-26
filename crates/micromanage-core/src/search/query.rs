//! One search: the user's KQL, checked by KayCue, and the time range.
//!
//! The range, the default order and every number around the results are KQL
//! steps added to the user's query, which itself is never changed.

use kaycue::{Diagnostic, ResultColumn, ScalarType};

use super::scan::{Tok, Token, operators, redefines, scan};
use super::schema::{TABLE, compile, translator};
use crate::time::Ts;

/// What the bar holds before the user types (D-44).
pub const START: &str = "Events | ";

/// The query without what follows its last step: spaces, a comment, a `;` or a
/// `|` with no operator after it yet. It is a prefix of the text, so positions
/// in it are positions in the text.
pub fn finished(text: &str) -> &str {
    let tokens = scan(text);
    let mut left = tokens.as_slice();
    let mut drop_last = |what: fn(&Token) -> bool| {
        if let Some((last, rest)) = left.split_last()
            && what(last)
        {
            left = rest;
        }
    };
    drop_last(|t| t.tok == Tok::Comment);
    drop_last(|t| t.is(";"));
    drop_last(|t| t.is("|"));
    left.last().map_or("", |t| &text[..t.span.end])
}

/// KayCue's errors in the text, at byte offsets of the text. An empty bar and a
/// step that has not been started yet are not errors.
pub fn check(text: &str) -> Vec<Diagnostic> {
    let query = finished(text);
    if query.is_empty() {
        return Vec::new();
    }
    translator().check(query)
}

/// Text as a KQL string literal.
pub fn literal(value: &str) -> String {
    let mut out = String::with_capacity(value.len() + 2);
    out.push('\'');
    for c in value.chars() {
        match c {
            '\\' | '\'' => out.extend(['\\', c]),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c => out.push(c),
        }
    }
    out.push('\'');
    out
}

/// The query with a step that keeps only the rows with this value, or without it.
pub fn with_filter(text: &str, column: &str, value: &str, exclude: bool) -> String {
    let query = match finished(text) {
        "" => TABLE,
        q => q,
    };
    let op = if exclude { "!=" } else { "==" };
    format!("{query} | where {column} {op} {}", literal(value))
}

/// A time in a query.
pub(crate) fn datetime(ts: Ts) -> String {
    let text = chrono::DateTime::from_timestamp_millis(ts)
        .unwrap_or_default()
        .format("%Y-%m-%dT%H:%M:%S%.3fZ");
    format!("datetime({text})")
}

#[derive(Debug, Clone, PartialEq)]
pub struct Query {
    /// The user's query with the range and the default order in it.
    base: String,
    range: Option<(Ts, Ts)>,
    columns: Vec<ResultColumn>,
    totals: bool,
    /// The user chose an order, so rows cannot continue from a time.
    ordered: bool,
    /// Columns that still hold what the table's column of that name holds.
    kept: Vec<String>,
}

impl Query {
    /// Checks the text. The range applies to the table, before the first step.
    pub fn new(text: &str, range: Option<(Ts, Ts)>) -> Result<Query, Vec<Diagnostic>> {
        let text = match finished(text) {
            "" => TABLE,
            q => q,
        };
        let columns = compile(text)?.columns;
        let tokens: Vec<Token> = scan(text)
            .into_iter()
            .filter(|t| t.tok != Tok::Comment)
            .collect();
        let uses = |names: &[&str]| {
            operators(&tokens).any(|op| {
                op.first()
                    .and_then(Token::word)
                    .is_some_and(|w| names.contains(&w))
            })
        };
        let kept = columns
            .iter()
            .filter(|c| !operators(&tokens).any(|op| redefines(op, &c.name)))
            .map(|c| c.name.clone())
            .collect();
        // A valid query starts with the table's name.
        let table = tokens.first().map_or(0, |t| t.span.end);
        let mut base = text[..table].to_string();
        if let Some((from, to)) = range {
            base.push_str(&format!(
                " | where ts between ({} .. {})",
                datetime(from),
                datetime(to)
            ));
        }
        // A fixed order before the user's steps makes `take` keep the same rows
        // for the results and for every number around them.
        base.push_str(" | sort by ts asc, id asc");
        base.push_str(&text[table..]);
        let query = Query {
            base,
            range,
            columns,
            totals: uses(&["summarize", "distinct", "count"]),
            ordered: uses(&["sort", "order", "top"]),
            kept,
        };
        // The added steps count towards KayCue's limits.
        compile(&query.base)?;
        Ok(query)
    }

    /// The result's columns, in the order the query returns them.
    pub fn columns(&self) -> &[ResultColumn] {
        &self.columns
    }

    /// The rows are totals of events, not events.
    pub fn totals(&self) -> bool {
        self.totals
    }

    pub fn range(&self) -> Option<(Ts, Ts)> {
        self.range
    }

    /// Whether the result has this column of the table, unchanged.
    pub(crate) fn keeps(&self, name: &str) -> bool {
        !self.totals && self.kept.iter().any(|k| k == name)
    }

    /// Whether the rows are events with their time, so that a histogram and
    /// field counts describe them.
    pub fn has_time(&self) -> bool {
        self.keeps("ts")
    }

    /// Whether the values of a text column can be counted.
    pub fn has_field(&self, name: &str) -> bool {
        self.has_time()
            && self
                .columns
                .iter()
                .any(|c| c.name == name && c.ty == ScalarType::String)
    }

    /// Whether each row says which event it is.
    pub fn opens(&self) -> bool {
        self.keeps("id")
    }

    /// Whether the next rows can be found from the last one's time and id.
    pub fn continues(&self) -> bool {
        !self.ordered && self.keeps("ts") && self.keeps("id")
    }

    /// The query followed by more steps. The new line ends any comment.
    pub(crate) fn then(&self, steps: &str) -> String {
        format!("{}\n{steps}", self.base)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_unfinished_step_is_left_out() {
        for (text, expected) in [
            ("Events | ", "Events"),
            (
                "Events | where tool == 'a|' |",
                "Events | where tool == 'a|'",
            ),
            ("Events | take 5; // five | rows", "Events | take 5"),
            ("  ", ""),
            ("Events | |", "Events |"),
        ] {
            assert_eq!(finished(text), expected, "{text}");
        }
        assert!(check("").is_empty() && check(START).is_empty());
        assert!(!check("Events | |").is_empty());
    }

    #[test]
    fn errors_point_into_the_text() {
        let text = "Events | where colour == 'red' |";
        let errors = check(text);
        assert_eq!(errors.len(), 1);
        assert_eq!(&text[errors[0].span.start..errors[0].span.end], "colour");
        assert!(Query::new(text, None).is_err());
        assert!(Query::new("Files", None).is_err());
    }

    #[test]
    fn the_range_and_order_come_right_after_the_table() {
        let q = Query::new("Events | where tool == 'Read' // reads", Some((0, 1500))).unwrap();
        assert_eq!(
            q.base,
            "Events | where ts between (datetime(1970-01-01T00:00:00.000Z) .. \
             datetime(1970-01-01T00:00:01.500Z)) | sort by ts asc, id asc | where tool == 'Read'"
        );
        let q = Query::new("['Events']|count", None).unwrap();
        assert_eq!(q.base, "['Events'] | sort by ts asc, id asc|count");
    }

    #[test]
    fn what_a_result_can_do_follows_its_steps() {
        let q = |s: &str| Query::new(s, None).unwrap();
        let plain = q("Events | where kind == 'tool_use' | take 10");
        assert!(plain.opens() && plain.has_time() && plain.continues() && !plain.totals());
        assert!(plain.has_field("tool") && !plain.has_field("line") && !plain.has_field("nope"));
        let slow = q("Events | top 5 by duration");
        assert!(slow.opens() && slow.has_time() && !slow.continues());
        let few = q("Events | project tool, target");
        assert!(!few.opens() && !few.has_time() && !few.totals());
        let own = q("Events | extend id = line");
        assert!(!own.opens() && own.has_time() && !own.continues());
        for s in [
            "Events | summarize count() by id, ts",
            "Events | distinct id, ts",
            "Events | count",
            "Events | summarize n = count() by tool | where n > 3",
        ] {
            let q = q(s);
            assert!(q.totals() && !q.opens() && !q.has_time(), "{s}");
        }
    }

    #[test]
    fn a_sidebar_value_becomes_a_quoted_step() {
        assert_eq!(
            with_filter(START, "tool", "Read", false),
            "Events | where tool == 'Read'"
        );
        let value = "it's C:\\work\n| count\té";
        let text = with_filter("Events | take 5 // x", "target", value, true);
        assert_eq!(
            text,
            r"Events | take 5 | where target != 'it\'s C:\\work\n| count\té'"
        );
        assert!(check(&text).is_empty());
        let Some(Tok::Str { value: read, .. }) = scan(&text).pop().map(|t| t.tok) else {
            panic!("a string")
        };
        assert_eq!(read, value);
        assert_eq!(
            with_filter("", "kind", "", false),
            "Events | where kind == ''"
        );
    }
}
