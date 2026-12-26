//! The one table a query can name, `Events`, as KayCue sees it.
//!
//! KayCue checks and translates every query. This module only describes the
//! index to it.

use std::sync::OnceLock;

use kaycue::{
    AccessPolicy, Column, CompiledQuery, Diagnostic, Dialect, ScalarType, Schema, Storage, Table,
    TimeUnit, Translator,
};
use rusqlite::Connection;

/// The table's name in a query.
pub const TABLE: &str = "Events";

/// `events` without the copies of a message that another file owns, so no query
/// can count a message twice. A view keeps the rule out of the query text, and
/// SQLite merges it into the query, so the `events_ts` index still applies.
const VIEW: &str = "CREATE TEMP VIEW search_events AS SELECT * FROM main.events e
    WHERE NOT EXISTS (SELECT 1 FROM main.copies c
                      WHERE c.message_id = e.message_id AND c.path = e.path)";

/// Prepares a connection for searches.
pub(crate) fn prepare(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute_batch(Dialect::Sqlite.session_setup())?;
    conn.execute_batch(VIEW)
}

/// The columns, in the order a plain query shows them.
fn events() -> Table {
    use ScalarType::{DateTime, Dynamic, Long, String as Text, Timespan};
    let ms = Storage::Integer(TimeUnit::Milliseconds);
    Table::new(TABLE)
        .source(["temp", "search_events"])
        .add(Column::new("ts", DateTime).stored_as(ms))
        .column("agent_type", Text)
        .column("kind", Text)
        .column("tool", Text)
        .column("target", Text)
        .add(
            Column::new("duration", Timespan)
                .source("duration_ms")
                .stored_as(ms),
        )
        .column("text", Text)
        .add(
            Column::new("input", Dynamic)
                .known_path("command", Text)
                .known_path("description", Text)
                .known_path("file_path", Text)
                .known_path("pattern", Text)
                .known_path("prompt", Text)
                .known_path("subagent_type", Text),
        )
        // Text 'true' or 'false' until KayCue can read such a column as a Boolean (D-42).
        .column("is_error", Text)
        .column("permission", Text)
        .column("result_chars", Long)
        .column("model", Text)
        .column("stop_reason", Text)
        .column("usage_input", Long)
        .column("usage_output", Long)
        .column("usage_cache_read", Long)
        .column("usage_cache_write", Long)
        .column("usage_thinking", Long)
        .column("project", Text)
        .add(Column::new("session", Text).source("session_id"))
        .column("agent_id", Text)
        .column("origin", Text)
        .column("branch", Text)
        .column("version", Text)
        .column("id", Long)
        .column("path", Text)
        .column("line", Long)
}

/// The `events` column behind a text column, for value suggestions.
pub(crate) fn text_source(name: &str) -> Option<&'static str> {
    Some(match name {
        "agent_type" => "agent_type",
        "kind" => "kind",
        "tool" => "tool",
        "target" => "target",
        "text" => "text",
        "is_error" => "is_error",
        "permission" => "permission",
        "model" => "model",
        "stop_reason" => "stop_reason",
        "project" => "project",
        "session" => "session_id",
        "agent_id" => "agent_id",
        "origin" => "origin",
        "branch" => "branch",
        "version" => "version",
        "path" => "path",
        _ => return None,
    })
}

pub(crate) fn translator() -> Translator<'static> {
    static CONFIG: OnceLock<(Schema, AccessPolicy)> = OnceLock::new();
    let (schema, policy) = CONFIG.get_or_init(|| {
        let schema = Schema::new([events()]).expect("the Events table is valid");
        (schema, AccessPolicy::new().allow_all_rows(TABLE))
    });
    Translator::new(schema, policy).expect("the policy names only the Events table")
}

pub(crate) fn compile(query: &str) -> Result<CompiledQuery, Vec<Diagnostic>> {
    translator().compile(query, Dialect::Sqlite)
}
