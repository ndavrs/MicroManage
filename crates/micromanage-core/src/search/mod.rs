//! Search across every indexed event, in the style of Kibana Discover: the rows
//! a KQL query returns, a histogram over time and value counts per field.
//! KayCue checks the query and translates it to SQL. Copies of a message owned
//! by another file are left out, as they are from token totals.
//!
//! Every number around the rows is made by KQL steps added after the user's
//! query, so it describes exactly the rows that the query returns.

mod query;
mod scan;
mod schema;
mod suggest;

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

pub use kaycue::{Diagnostic, ResultColumn, ScalarType};
use rusqlite::types::ValueRef;
use rusqlite::{OptionalExtension, Row as SqlRow};

pub use query::{Query, START, check, finished, literal, with_filter};
pub use schema::TABLE;
pub(crate) use schema::prepare;
pub use suggest::{Hover, Lookup, Suggestion, Suggestions, complete, hover, lookup};

use crate::index::{Index, IndexError};
use crate::time::Ts;
use query::datetime;

/// How often SQLite asks whether to stop, in steps of its virtual machine. A
/// thousand steps take well under a millisecond.
const STOP_CHECK: i32 = 1_000;

#[derive(Debug)]
pub enum SearchError {
    /// The query with the steps added to it is not one KayCue accepts, for
    /// example because it is too long.
    Query(Vec<Diagnostic>),
    /// A newer search replaced this one.
    Stopped,
    TimedOut,
    /// A value could not be converted, or a number does not fit in 64 bits.
    /// KayCue has one error for both.
    Value,
    Index(IndexError),
}

impl std::fmt::Display for SearchError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SearchError::Query(errors) => match errors.first() {
                Some(e) => write!(f, "{}", e.message),
                None => write!(f, "invalid query"),
            },
            SearchError::Stopped => write!(f, "the search was replaced"),
            SearchError::TimedOut => write!(f, "the search took too long"),
            SearchError::Value => write!(f, "a value could not be converted"),
            SearchError::Index(e) => write!(f, "{e}"),
        }
    }
}

impl std::error::Error for SearchError {}

pub type Result<T> = std::result::Result<T, SearchError>;

/// One value of a result.
#[derive(Debug, Clone, PartialEq)]
pub enum Cell {
    Null,
    Bool(bool),
    Long(i64),
    Real(f64),
    Text(String),
    Time(Ts),
    /// A duration in microseconds.
    Span(i64),
    /// JSON text.
    Json(String),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Row {
    /// One cell per column of [`Query::columns`].
    pub cells: Vec<Cell>,
    /// The event behind the row, when the result still says which one it is.
    pub event: Option<i64>,
}

/// What a query's whole result holds, not only the rows read so far.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Summary {
    pub rows: u64,
    /// Different sessions, when the result still has `session`.
    pub runs: Option<u64>,
    /// The first and last time, when the result has `ts` and any rows.
    pub span: Option<(Ts, Ts)>,
}

/// Event counts in equal slices of time.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Histogram {
    pub step: i64,
    /// Each slice's start and count, without gaps. Slices start at multiples of
    /// the step, as KQL's `bin` defines them.
    pub bars: Vec<(Ts, u64)>,
}

/// One value in a field's counts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FacetValue {
    pub value: String,
    pub count: u64,
    /// Output tokens of the matching responses with this value, counted once
    /// per message. Zero for values no response carries.
    pub output_tokens: u64,
}

/// Where an event is in the transcripts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EventLine {
    pub session: String,
    pub file: String,
    pub line: u32,
}

/// Widths a histogram slice can have, in milliseconds. Longer ones double.
const STEPS: [i64; 29] = [
    1,
    2,
    5,
    10,
    20,
    50,
    100,
    200,
    500,
    1_000,
    2_000,
    5_000,
    10_000,
    15_000,
    30_000,
    60_000,
    2 * 60_000,
    5 * 60_000,
    10 * 60_000,
    15 * 60_000,
    30 * 60_000,
    3_600_000,
    2 * 3_600_000,
    3 * 3_600_000,
    6 * 3_600_000,
    12 * 3_600_000,
    86_400_000,
    2 * 86_400_000,
    7 * 86_400_000,
];

/// 0001-01-01, where `bin` starts to count.
const BIN_ORIGIN: Ts = -62_135_596_800_000;

fn bin(ts: Ts, step: i64) -> Ts {
    ts - (ts - BIN_ORIGIN).rem_euclid(step)
}

/// The narrowest step that covers the span with at most `max` slices, and how
/// many slices that takes.
fn slices((from, to): (Ts, Ts), max: usize) -> (i64, usize) {
    let count = |step: i64| ((bin(to, step) - bin(from, step)) / step + 1) as usize;
    let longer = std::iter::successors(STEPS.last().copied(), |s| s.checked_mul(2)).skip(1);
    let step = STEPS
        .into_iter()
        .chain(longer)
        .find(|s| count(*s) <= max.max(2))
        .unwrap_or(1);
    (step, count(step))
}

fn sql_error(e: rusqlite::Error) -> SearchError {
    let rusqlite::Error::SqliteFailure(code, message) = &e else {
        return SearchError::Index(e.into());
    };
    match code.code {
        rusqlite::ErrorCode::OperationInterrupted => SearchError::Stopped,
        _ if message.as_deref() == Some("integer overflow") => SearchError::Value,
        _ => SearchError::Index(e.into()),
    }
}

fn wrong_type(col: usize, name: &str, value: ValueRef) -> rusqlite::Error {
    rusqlite::Error::InvalidColumnType(col, name.to_string(), value.data_type())
}

/// Reads a value as the type KayCue says its column has.
fn cell(row: &SqlRow, col: usize, column: &ResultColumn) -> rusqlite::Result<Cell> {
    let value = row.get_ref(col)?;
    let wrong = || wrong_type(col, &column.name, value);
    Ok(match (column.ty, value) {
        (_, ValueRef::Null) => Cell::Null,
        (ScalarType::Bool, ValueRef::Integer(n)) => Cell::Bool(n != 0),
        (ScalarType::Long, ValueRef::Integer(n)) => Cell::Long(n),
        (ScalarType::Timespan, ValueRef::Integer(n)) => Cell::Span(n),
        (ScalarType::Real, ValueRef::Real(n)) => Cell::Real(n),
        (ScalarType::DateTime, ValueRef::Text(_)) => {
            let time = chrono::DateTime::parse_from_rfc3339(value.as_str()?);
            Cell::Time(time.map_err(|_| wrong())?.timestamp_millis())
        }
        (ScalarType::Dynamic, ValueRef::Text(_)) => Cell::Json(value.as_str()?.to_string()),
        (ScalarType::String, ValueRef::Text(_)) => Cell::Text(value.as_str()?.to_string()),
        _ => return Err(wrong()),
    })
}

/// Reads the index for one search. A new search or the time limit stops it, even
/// in the middle of a slow query.
pub struct Search<'a> {
    index: &'a mut Index,
    /// Why to stop now, if anything says so.
    ended: Arc<dyn Fn() -> Option<SearchError> + Send + Sync>,
}

impl Drop for Search<'_> {
    fn drop(&mut self) {
        // The connection also writes the index, which nothing here may stop.
        let _ = self.index.conn.progress_handler(0, None::<fn() -> bool>);
    }
}

impl Index {
    /// Starts a search. Setting `stop` ends it with [`SearchError::Stopped`], and
    /// `limit` is the time for all of its queries together.
    pub fn start_search(&mut self, stop: Arc<AtomicBool>, limit: Duration) -> Result<Search<'_>> {
        let started = Instant::now();
        let ended = Arc::new(move || {
            if stop.load(Ordering::Relaxed) {
                Some(SearchError::Stopped)
            } else if started.elapsed() >= limit {
                Some(SearchError::TimedOut)
            } else {
                None
            }
        });
        let check = ended.clone();
        self.conn
            .progress_handler(STOP_CHECK, Some(move || check().is_some()))
            .map_err(sql_error)?;
        Ok(Search { index: self, ended })
    }

    /// The transcript line of an event, by the `id` of a result row.
    pub fn event_line(&self, id: i64) -> crate::index::Result<Option<EventLine>> {
        Ok(self
            .conn
            .query_row(
                "SELECT session_id, path, line FROM events WHERE id = ?1",
                [id],
                |r| {
                    Ok(EventLine {
                        session: r.get(0)?,
                        file: r.get(1)?,
                        line: r.get(2)?,
                    })
                },
            )
            .optional()?)
    }
}

impl Search<'_> {
    /// Runs a KQL query and reads its rows, without the first `skip`.
    fn run(&self, kql: &str, skip: usize) -> Result<(Vec<ResultColumn>, Vec<Vec<Cell>>)> {
        if let Some(e) = (self.ended)() {
            return Err(e);
        }
        let compiled = schema::compile(kql).map_err(SearchError::Query)?;
        let columns = compiled.columns;
        let params = compiled.params.into_iter().map(|p| match p {
            kaycue::Value::Bool(v) => rusqlite::types::Value::Integer(v.into()),
            kaycue::Value::Long(v) => rusqlite::types::Value::Integer(v),
            kaycue::Value::Real(v) => rusqlite::types::Value::Real(v),
            kaycue::Value::String(v) => rusqlite::types::Value::Text(v),
        });
        let read = || -> rusqlite::Result<Vec<Vec<Cell>>> {
            let mut stmt = self.index.conn.prepare(&compiled.sql)?;
            let mut rows = stmt.query(rusqlite::params_from_iter(params))?;
            let mut out = Vec::new();
            let mut n = 0;
            while let Some(row) = rows.next()? {
                n += 1;
                if n > skip {
                    out.push(
                        columns
                            .iter()
                            .enumerate()
                            .map(|(i, c)| cell(row, i, c))
                            .collect::<rusqlite::Result<_>>()?,
                    );
                }
            }
            Ok(out)
        };
        let rows = read().map_err(|e| self.error(e))?;
        Ok((columns, rows))
    }

    fn error(&self, e: rusqlite::Error) -> SearchError {
        match sql_error(e) {
            SearchError::Stopped => (self.ended)().unwrap_or(SearchError::Stopped),
            e => e,
        }
    }

    /// The next `limit` rows after those already read. Events without an order
    /// of the user's own continue from the last one's time and id. Any other
    /// result is read again up to the new end, because KQL has no step that
    /// skips rows.
    pub fn rows(&self, q: &Query, read: &[Row], limit: usize) -> Result<Vec<Row>> {
        let col = |name: &str| q.columns().iter().position(|c| c.name == name);
        let id = col("id").filter(|_| q.opens());
        let last = read.last().filter(|_| q.continues()).and_then(|row| {
            match (&row.cells[col("ts")?], row.event) {
                (Cell::Time(ts), Some(id)) => Some((datetime(*ts), id)),
                _ => None,
            }
        });
        let (steps, skip) = match last {
            Some((ts, id)) => (
                format!("| where ts >= {ts} and (ts > {ts} or id > {id})\n| take {limit}"),
                0,
            ),
            None => (format!("| take {}", read.len() + limit), read.len()),
        };
        let (_, rows) = self.run(&q.then(&steps), skip)?;
        Ok(rows
            .into_iter()
            .map(|cells| Row {
                event: id.and_then(|i| match cells[i] {
                    Cell::Long(n) => Some(n),
                    _ => None,
                }),
                cells,
            })
            .collect())
    }

    pub fn summary(&self, q: &Query) -> Result<Summary> {
        let runs = q.keeps("session");
        let time = q.has_time();
        let mut step = String::from("| summarize rows = count()");
        if runs {
            step.push_str(", runs = dcount(session)");
        }
        if time {
            step.push_str(", first_ts = min(ts), last_ts = max(ts)");
        }
        let (_, rows) = self.run(&q.then(&step), 0)?;
        let cells = rows.first().map_or(&[][..], |r| &r[..]);
        let count = |i: usize| match cells.get(i) {
            Some(Cell::Long(n)) => *n as u64,
            _ => 0,
        };
        let at = 1 + usize::from(runs);
        Ok(Summary {
            rows: count(0),
            runs: runs.then(|| count(1)),
            span: match (time, cells.get(at), cells.get(at + 1)) {
                (true, Some(Cell::Time(a)), Some(Cell::Time(b))) => Some((*a, *b)),
                _ => None,
            },
        })
    }

    /// Counts over `span` in at most `max` slices. `None` when the result has no
    /// events with a time to count.
    pub fn histogram(&self, q: &Query, span: (Ts, Ts), max: usize) -> Result<Option<Histogram>> {
        if !q.has_time() {
            return Ok(None);
        }
        let (step, n) = slices(span, max);
        let first = bin(span.0, step);
        let mut bars: Vec<(Ts, u64)> = (0..n).map(|i| (first + i as i64 * step, 0)).collect();
        let (_, rows) = self.run(
            &q.then(&format!(
                "| summarize events = count() by slice = bin(ts, {step}ms)"
            )),
            0,
        )?;
        for row in rows {
            if let [Cell::Time(ts), Cell::Long(count)] = row[..]
                && let Some(bar) = bars.get_mut(((ts - first) / step) as usize)
            {
                bar.1 += count as u64;
            }
        }
        Ok(Some(Histogram { step, bars }))
    }

    /// Each value of a text column in the result, with its count and the output
    /// tokens of the responses that carry it. Sorted by count, then by value,
    /// never by tokens. `None` when the result cannot be counted by the column.
    pub fn facet(&self, q: &Query, column: &str, limit: usize) -> Result<Option<Vec<FacetValue>>> {
        if !q.has_field(column) {
            return Ok(None);
        }
        let tokens = if q.keeps("usage_output") {
            ", output_tokens = sum(usage_output)"
        } else {
            ""
        };
        let (_, rows) = self.run(
            &q.then(&format!(
                "| where isnotnull({column})\n\
                 | summarize events = count(){tokens} by {column}\n\
                 | sort by events desc, {column} asc\n| take {limit}"
            )),
            0,
        )?;
        Ok(Some(
            rows.into_iter()
                .filter_map(|row| match (&row[0], &row[1], row.get(2)) {
                    (Cell::Text(value), Cell::Long(count), tokens) => Some(FacetValue {
                        value: value.clone(),
                        count: *count as u64,
                        output_tokens: match tokens {
                            Some(Cell::Long(n)) => *n as u64,
                            _ => 0,
                        },
                    }),
                    _ => None,
                })
                .collect(),
        ))
    }

    /// How many different values a text column has in the result.
    pub fn distinct(&self, q: &Query, column: &str) -> Result<Option<u64>> {
        if !q.has_field(column) {
            return Ok(None);
        }
        let (_, rows) = self.run(
            &q.then(&format!("| summarize different = dcount({column})")),
            0,
        )?;
        Ok(match rows.first().map(|r| &r[..]) {
            Some([Cell::Long(n)]) => Some(*n as u64),
            _ => None,
        })
    }
}

#[cfg(test)]
mod tests;
