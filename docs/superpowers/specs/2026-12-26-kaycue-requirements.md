# What MicroManage needs from KayCue (T-62)

Date: 2026-12-26 · Status: 1 and 2 are built in KayCue 0.2.0. Booleans stored as text, a key column, and text search in a whole JSON value are still open.

MicroManage's Search will take KQL through KayCue (D-21, D-40). Two features are missing in KayCue:

1. A JSON value type, for fields inside stored JSON.
2. Datetime and timespan columns that the database stores as plain integers.

Both are built in the KayCue repository, under its own rules. In particular, every feature must give the same results on Postgres, MySQL and SQLite, or be rejected on all three (requirement 9). They must also go through `binder` → `plan` → `sql` and keep the core platform-independent. MicroManage needs only SQLite, but that does not relax those rules.

## How MicroManage stores the data

One table, `events`. These columns matter here:

| Column | SQLite type | Holds | Example query today |
|---|---|---|---|
| `input` | `TEXT` | the tool call's input as JSON | `input.command:*cargo*`, `input.a.b[0]:x` |
| `ts` | `INTEGER` | when the line was written, in milliseconds since 1970-01-01 UTC | the histogram, time ranges |
| `duration_ms` | `INTEGER` | how long a tool call took, in milliseconds | `duration:>30s` |

The other columns are plain text and integers, and KayCue's existing types cover them.

## 1. JSON values (`dynamic`)

### Must have

- **A column type for JSON.** In KQL this type is called `dynamic`. On SQLite the column is `TEXT` holding JSON; on Postgres it is `json` or `jsonb`; on MySQL it is `JSON`. Add the type to the protocol's column types in `PROTOCOL.md`.
- **Reading inside a value:**
  - `input.command`, `input['command']` and `input.a.b[0]`, nested to any depth;
  - names that are not identifiers, such as `input['file-path']`;
  - a negative array index, if every database supports it; otherwise reject it.
  - Reading a key that does not exist gives null, as in Kusto. It is not an error.
- **Conversions:** `tostring`, `tolong`, `toreal`/`todouble` and `tobool` on a dynamic value.
  - A value that does not convert gives null.
  - `tostring` of an object or array gives its JSON text. Kusto's output and each database's must agree byte for byte, or `tostring` of a non-scalar value must be rejected.
- **Using a dynamic value where a scalar is needed:**
  - Follow Kusto. Where Kusto converts a value without being asked, do the same. Where it requires a conversion, report an error that names the conversion function to use.
  - `tools/kql-conformance` checks this against Microsoft's analyzer.
- **Grouping and sorting:** `summarize ... by` and `sort by` on a dynamic value are rejected with an error that says to use `tostring()` or another conversion, as in Kusto.
- **In results:**
  - A dynamic result column comes back as JSON text.
  - Its result type is `dynamic`, so the application can show it as JSON.
  - The JSON text is identical on every database: same key order, no added whitespace. If that cannot be guaranteed, document exactly what differs.
- **Text operators work after `tostring`:** `contains`, `startswith`, `endswith`, `has` and `matches regex`, with the same case rules as on strings. MicroManage's wildcards map onto these.
- **`isnull`, `isnotnull`, `isempty` and `isnotempty`** work on dynamic values, following Kusto for an empty array and an empty object.
- **`parse_json` / `todynamic`** on a string column, if all three databases can do it exactly; otherwise leave them rejected. MicroManage stores real JSON columns, so it does not need them.
- **Access rules:**
  - Hiding a dynamic column hides it completely, in completion and hover too.
  - A row filter on a dynamic column is a configuration error, unless KayCue can give it exact semantics on every database.
- **Fixed limits,** like the existing ones:
  - the depth of a path;
  - the length of a key.
  - They must not depend on the database's own JSON limits.

### Autocomplete and hover

- The application can declare known paths for a dynamic column, each with a type. For MicroManage these include `command`, `pattern`, `file_path`, `prompt`, `description` and `subagent_type`.
- Completion offers those paths after `input.`. Hover shows the path's declared type.
- Declared paths are hints only. A path that isn't declared is still valid and still gives null when missing.

### MicroManage notes, not KayCue requirements

- `usage.input` and the other `usage.*` fields are separate integer columns in MicroManage today (`usage_input` and so on). T-62 decides whether to show them as `usage_input` or build a `usage` JSON value. KayCue needs nothing more for this.

## 2. Datetimes and timespans stored as integers

### Must have

- **A storage form for datetime columns.** The application can declare that a datetime column holds an integer count since 1970-01-01 UTC.
  - The unit is one of seconds, milliseconds or microseconds.
  - The default stays as now: ISO 8601 text on SQLite and native types elsewhere.
  - MicroManage declares `ts` as milliseconds.
- **Timespan columns.** Today `Table` rejects them. Allow a timespan column stored as an integer, with the unit declared the same way. MicroManage declares `duration_ms` as milliseconds. The column's KQL name can differ from its database name, so users can write `duration > 30s` against `duration_ms`. If renaming is out of scope, MicroManage keeps the name `duration_ms`, and `duration_ms > 30s` must still work.
- **Exact results.**
  - A stored value converts to KayCue's microseconds without loss.
  - A comparison with a constant gives exactly the same answer as converting the column. This includes constants that aren't whole units: `ts > datetime(... .0005)` on a millisecond column, and `>`, `>=`, `<`, `<=`, `==` and `!=` at each boundary.
  - The tests cover boundary values on all three databases.
- **The index can still be used.** When a stored column is compared with a constant, convert the constant to the column's unit and leave the column bare, so the database can use an index on it. MicroManage's `events_ts` index and its time ranges depend on this. The generated SQL must show it, and the golden test must lock it in.
- **Same output whatever the storage.** A datetime result column comes back in the same form as any other datetime column; on SQLite that is ISO 8601 text. A timespan result column is a whole number of microseconds, as today. The application should not be able to tell from the results how the column is stored.
- **Everything else works:**
  - `ago`, `now`, `bin(ts, 1h)` and `between`;
  - datetime plus or minus timespan, and datetime minus datetime;
  - `min`, `max`, `sum` and `avg` of timespans;
  - `sort` and `summarize by bin(...)`;
  - null stays null.
- **Overflow is reported.** Converting a large stored integer to microseconds can overflow. It must fail the same way as other integer overflow in KayCue (on SQLite, through `checked`), never wrap or give an approximate value.
- **Protocol and wrappers:**
  - Add the storage form to the column description in `PROTOCOL.md`.
  - `kaycue-wasm` and every wrapper must reject a storage form they do not know, instead of treating the column as ISO text. Misreading the storage gives wrong rows without an error.
  - Add cases to `cases.json`.

### Not needed by MicroManage

- Stored datetimes in nanoseconds or Kusto ticks.
- Datetime columns stored as `REAL`.

## Booleans stored as text (requested 2026-12-27)

Status: 1 and 2 are in KayCue 0.2.0. This one is not.

MicroManage stores `is_error` as `TEXT` holding `'true'` or `'false'`. A KayCue `Bool` on SQLite must be an `INTEGER` holding 0 or 1, so for now Search declares `is_error` a string and users write `is_error == 'true'` (D-42).

- **A storage form for `Bool` columns:** text holding `'true'` or `'false'`, declared the same way as integer time storage.
- Any other stored value makes the query fail, instead of reading as false.
- Results come back like any other `Bool` column, so the application cannot tell how it is stored.
- A comparison with a constant uses the bare stored column, so an index on it still works.

When KayCue has this, Search declares `is_error` as `Bool`, and users write `where is_error`.

## A key column carried through the query (requested 2026-12-27)

Status: not in KayCue yet.

A Search result row opens its transcript line through `events.id`. A user's `project` can drop `id`, and MicroManage cannot add it back without rewriting the query text, which only KayCue's parser can do exactly.

- **An option on `Translator`, such as `key_column("id")`:** KayCue carries that column through `project`, `project-away`, `project-rename`, `extend`, `sort`, `take` and `top`, even when the query drops it.
- The column is not shown to the user, and the result marks which column it is.
- At `summarize`, `distinct` and `count` the rows become totals, so the column is dropped, and the result says there is no key.
- A user column with the same name does not replace it.

Until KayCue has this, Search opens a row only when `id` is still in the result, and does nothing for rows without it (D-46). Totals open nothing (D-40).

## Text search in a whole JSON value (requested 2026-12-27)

Status: not in KayCue yet. KayCue 0.2.0 makes `tostring()` of an object or array fail on purpose, because each database writes the same JSON as different text.

All three of these must work, as they do in Kusto. Today only the first does:

| Query | KayCue 0.2.0 |
|---|---|
| `where tostring(input.command) contains 'cargo'` | works |
| `where tostring(input) contains 'cargo'` | passes `check`, then fails with "integer overflow" when it runs |
| `where input contains 'cargo'` | the same |

- The same applies to an object or array inside the value, such as `input.edits`, and to `startswith`, `endswith` and their variants.
- KayCue decides how to keep the results the same on every database, for example with one fixed text form for JSON, or how to document what differs.
- If a form of this stays unsupported, `check` reports it where it can, instead of letting the query fail in the database.

MicroManage does not work around this with a second text column for the input. Until KayCue has it, users name the field, such as `input.command contains 'cargo'`.
