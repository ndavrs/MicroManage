# Search query language: research notes (T-41)

Status: built with KayCue in T-63 to T-67. See [As built](#as-built-t-63-to-t-67). The rest of this file is the research from before that.

## Why

Two questions Search can't answer today:

1. Which subagent tool calls took longest, and what input did each have?
2. Which responses took too long, and what came just before each one?

Both rank by a duration, then show content stored somewhere other than the row being ranked.

## What the transcripts contain

Each Claude Code transcript is JSONL. Every conversation line has an envelope (`type`, `uuid`, `parentUuid`, `timestamp`, `sessionId`, `version`, `cwd`, `gitBranch`, `isSidechain`, `userType`, `entrypoint`, `agentId` in subagent files) and a body that depends on its type.

- `assistant`: one content block per line (`text`, `tool_use {id, name, input}`, `thinking`), plus `message.id`, `message.model`, `message.stop_reason` and `message.usage`. One API response spans several lines. Each line repeats `usage`, and the counts grow.
- `user`: `message.content` is a string or a list of `text` and `tool_result {tool_use_id, content, is_error}` blocks. The line also carries `toolUseResult`, whose shape depends on the tool (Read: `file.filePath`; Bash: `stdout`, `stderr`, `interrupted`; Agent: `agentId`, `prompt`, `status`, `resolvedModel`, `isAsync`), plus `permissionDecision`, `origin.kind` and `isMeta`.
- `system` (for example `subtype: turn_duration` with `durationMs`) and `attachment`.
- About 28 metadata types, such as `api-request` (request `params` only), `custom-title`, `summary` and `file-history-snapshot`.

## What the index keeps

| Layer | Contents |
|---|---|
| `events` (searchable) | Four kinds (`user`, `tool_use`, `tool_result`, `response`); nine query fields; `duration_ms` (call to result, tool calls only); text cut to 2,000 characters; file and line |
| `files.outcome` (JSON, not searchable) | The whole parsed `Transcript`: the full tool `input`, usage, `stop_reason`, result character counts, `is_error`, permission, agent launches, `git_branch`, `versions` |
| Discarded at parse | Tool result text, most of `toolUseResult`, thinking text, `system` and attachment contents, `api-request` params, `parentUuid` |

## Typical queries and what each needs

| Question | Needs |
|---|---|
| Files read most, per subagent; Grep patterns; coordinator messages; runs by model; a bare term | Works today. Grouping with counts was requested on top |
| Slowest subagent Bash commands and their input | Numeric comparison and sort on `duration`; `input.*` |
| Failed calls, permission prompts, huge results, `max_tokens` stops, cache misses, heavy thinking, subagent prompts, branch, version | Already parsed; copy them into `events` |
| Responses over a minute; what came just before | Derived response duration (line before → the response's last line, matching model time in attribution); a "preceded by" link |
| Error text in tool output, stderr, interrupted calls | Content discarded at parse; costs the most storage |

The pattern: most questions need comparisons, sorting and grouping. Most fields are already parsed. Only tool result text requires storing more.

## Language options

Direction (D-21): a KQL-style language replaces the `field:value` syntax. This is deferred to T-42.

| Option | Finding |
|---|---|
| Kusto.Language (Microsoft, C#, Apache-2.0) | Parses, type-checks against a declared schema, completes, highlights. **Never emits SQL or runs a query.** A managed DLL: calling it from Rust needs either a NativeAOT shim (the .NET SDK in every build, native library size unmeasured) or a hosted .NET runtime on users' machines |
| kql-language-tools (Rust) | Bindings to Kusto.Language through DNNE, so users need .NET 8+ installed. Exposes validation, completion and classification, but not the syntax tree |
| kqlparser / rust-kql (Rust, `nom`, 0.0.x) | Parses only; the DataFusion planner doesn't support `dynamic` |
| PRQL (Rust, compiles to SQLite) | Pipe style, but different keywords. `input.command` fails ("Unknown name"); JSON needs s-strings or a helper that compiles to `json_extract`. `30seconds` compiles to `INTERVAL 30 SECOND`, which SQLite rejects. Tested with prqlc 0.13.14 |
| runreveal/pql (Go) | A KQL subset compiled to SQL. A design to model on, not a dependency |
| ES\|QL, OpenSearch PPL, Splunk SPL | Similar syntax; can't be embedded |

Leaning for T-42: our own parser for a KQL subset that compiles to SQLite SQL with values bound. Dot paths map to `json_extract(col, '$.a.b[0]')`. Unsupported operators fail with a clear message.

## Other agents' logs

Codex 0.179 session logs share the concept but no field paths. Lines are `{timestamp, type, ordinal, payload}`. Each item is its own line. Usage sits on separate cumulative lines (`token_count`, `token_usage_record`). Tool arguments are JSON strings, and most calls go through one `exec` tool. Items carry explicit `started_at_ms` and `completed_at_ms`. Turns carry `duration_ms` and `time_to_first_token_ms`. Base instructions are logged. Subagents link through `parent_thread_id`. Raw dot paths would therefore be source-specific. Normalised event fields (`kind`, `tool`, `duration`, tokens, `input.*`) would carry across sources.

## Index growth for tool input (T-47)

Measured with `examples/index_bench` on a local projects folder of 503 transcript files (83,000 events), before and after T-43 to T-47:

| | Before | After |
|---|---|---|
| Index file | 132.9 MB | 156.8 MB (+18%) |
| `events` table | 49.3 MB | 71.0 MB |
| Tool input stored | none | 13.7 MB (every string clipped to 2,000 characters) |

Bash inputs are the largest share (6.3 MB), then Write (2.3 MB) and Edit (1.1 MB). Clipping strings keeps every key searchable while capping file contents in Write and Edit calls, so no key is left out.

## As built (T-63 to T-67)

Search takes KQL through the crate `kaycue` 0.2.0 (D-21, D-39), and the `field:value` parser is gone. The code is in `micromanage-core/src/search`:

| File | Holds |
|---|---|
| `schema.rs` | The table `Events` as KayCue sees it, and the view it reads |
| `query.rs` | One search: the checked text, the time range and what the result can do |
| `mod.rs` | Running it: rows, totals, histogram, field counts, stopping |
| `suggest.rs` | KayCue's completions and hover text, plus values and input keys from the index |
| `scan.rs` | Tokens, to find the steps of a query and what is at the cursor. KayCue alone decides what is valid. |

### How a search runs

- KayCue checks the user's text first, so errors have positions in that text.
- `| where ts between (...)` and `| sort by ts asc, id asc` then go right after the table name. The range uses the `events_ts` index. The fixed order makes `take` keep the same rows for the results and for every number around them.
- The row count, histogram, field counts and next page are steps added after the user's query.
- The table reads a temporary view that leaves out copied messages, so no query counts a message twice. The index itself did not change.
- A new search, or 30 seconds, stops a query through SQLite's progress handler. That ends it like `sqlite3_interrupt`, but cannot hit the indexing that shares the connection.

### Decisions made while building

- **Bars:** the histogram has at most 60 bars, with round widths, because KQL's `bin` starts at fixed times. The first and last bar can reach past the time range. Dragging stays inside it.
- **Paging:** events in the default order continue after the last row's `ts` and `id`. Other results are read again up to the new end, because KQL has no step that skips rows.
- **`id` that is not the event's:** after `extend id = ...` or `project id = line`, rows open nothing. Otherwise they would open the wrong line. The same check applies to `ts` and `session`.
- **An unfinished last step** (`Events | `) is ignored, so the text that the bar starts with runs and is not an error.

### Differences from the plan

- D-40 maps some wildcards to `matches regex`. KayCue 0.2.0 does not support it, nor `has`. `contains`, `startswith` and `endswith` cover a `*` at the ends, and two conditions cover most others. The order of the parts cannot be checked.
- `tostring()` of a whole object makes a query fail, so the old `input:*text*` over the whole input has no replacement. Name the field instead.
- A bare word is now `text contains '...' or target contains '...'`.
- Counts have no `k` or `M` units.

### Speed

Measured with `examples/index_bench` on 264,800 generated events, reading everything that the page shows:

| Query | Before | After |
|---|---|---|
| Every event | 1.05 s | 1.19 s |
| One tool | 0.54 s | 0.52 s |
| Text or input contains | 1.07 s | 1.58 s |

### Waiting for KayCue

- Booleans stored as text: `is_error` stays text until then (D-42).
- A key column carried through the query: rows without `id` open nothing until then (D-46).
- Text search in a whole JSON value: `input contains 'x'` and `tostring(input) contains 'x'` fail until then. See the [request](2026-12-26-kaycue-requirements.md#text-search-in-a-whole-json-value-requested-2026-12-27).
