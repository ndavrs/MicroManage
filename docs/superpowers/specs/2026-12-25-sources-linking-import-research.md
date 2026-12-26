# Multiple sources, linked sessions and custom scripts: research notes (F-55)

Date: 2026-12-25 · Status: research only. No design has been approved.

The developer wants three things before going to market:

1. A canonical model, so sources other than Claude Code can be read.
2. Links between separate sessions, for people who start new instances as subagents or run software factories in CI.
3. Possibly an SDK, for custom scripts that call an LLM API.

## Findings in short

- **Canonical model:** `transcript.rs` is already close to source-neutral. The Claude Code assumptions sit around it: discovery, tool names, raw-line readers and ids.
- **Linking:** Claude Code 2.1.352 records the parent of a `claude -p` run started inside a session. No setup is needed. Sessions started by a plain script or CI job have no recorded parent.
- **Custom scripts:** ATIF 2.0, published 2026-12-18, fits what MicroManage needs and has a Python package. Importing it replaces an SDK of our own.

This changes the v1 non-goals in `2026-12-20-micromanage-design.md`, which exclude Codex and SDK instrumentation. The hard rules stay: no network, no model calls, exact matching only, and every number opens its lines.

## 1. Canonical model

### Where core assumes Claude Code

| Assumption | Where |
|---|---|
| One `projects` folder, with its slug and `subagents/` layout | `discovery.rs`, `Index::update` (takes one folder), `settings.rs` (`folder`) |
| Spawn, handback and message tools by name | `run.rs`, `attribution.rs`, `detect.rs`, `findings.rs`, `page_flags.rs`, `handoff.rs`, `parse/gate.rs` |
| File, search and shell tools by name, and their input fields | `detect.rs` (`call_key`, `touched_file`), `findings.rs` |
| Raw Claude Code JSON read outside the parser | `line_detail.rs`, `source.rs` (`line_kind`), `item_text.rs`, `context.rs`, `lifetime.rs`, `handoff.rs`, `references.rs` |
| Agent definitions in `.claude/agents/*.md` and `CLAUDE.md` | `version.rs`, `history.rs`, `compare.rs` |
| Session ids unique without saying which source | `files`, `events` and `signoff` tables |
| "Claude Code" in UI text | `strings.yml`, about 9 strings |

### Approaches

| Approach | Trade-off |
|---|---|
| **Keep `Transcript` as the canonical model, with one adapter per source** (recommended) | Smallest change. Keeps line references and Claude Code's request data. The existing tests show whether any number moved |
| Convert everything to ATIF 2.0 first | A shared standard, but one week old. It has no place for Claude Code's recorded requests, which Lifetime needs, and numbers would trace to converted lines, not the original ones |
| A separate path per source | Fast for the second source. Every metric is then written more than once |

Each adapter should say what its source records (request contents, cache position, permission prompts), so a view can say "not recorded by this source".

### Codex, checked on 29 local rollouts (0.174 to 0.180)

- Files are `~/.codex/sessions/YYYY/MM/DD/rollout-*.jsonl`. Lines are `{timestamp, type, payload}`, starting with `session_meta`.
- **Subagents are separate files.** All 9 child files had `parent_thread_id`, and their `session_id` was the parent's. The file's own id is `id`. Four were spawned agents. Five were automatic approval reviews (`thread_source: guardian_review`), which should not look like delegated work.
- **Input tokens include cached tokens.** Claude Code's do not. The adapter must subtract, or input is counted twice.
- **Usage appears twice** (`token_usage_record` and `token_count`). `token_usage_record` has a `response_id` and model, so count that one.
- **Most tool calls are wrapped.** 759 of 868 calls were one generic `exec` tool. The real commands and file changes are in `item_completed` events (`CommandExecution`, `FileChange`, `McpToolCall`), which also have start and end times.
- Reasoning is encrypted. Its token count is available.
- The format is undocumented, so it needs the same version gate as Claude Code.

### Other sources

OpenCode uses SQLite, Cursor CLI uses an undocumented SQLite store, and reports of Gemini CLI's layout disagree. None was checked. agentsview already lists more than 50 agents, so the number of sources is not where MicroManage can stand out. Delegation analysis is.

## 2. Linked sessions

### What is recorded

Tested by running `claude -p` from a Bash call inside a 2.1.352 session. Line 2 of the child's transcript was:

```json
{"type":"derived-from","v":1,"sessionId":"<child>","sessions":[{"type":"claude_code_session","id":"<parent>","via":"subprocess","started":"<uuid>"}]}
```

- The parser skips this line today (`KNOWN_METADATA`).
- Other `via` values seen: `resume`, `compact` and `launch` (with no parent id). Only `subprocess` means one session started another.
- `started` matched nothing in the parent's transcript. Its meaning is unknown, so don't use it.
- Eight older non-interactive sessions (2.1.276 and 2.1.286) had no such line, and nothing else tied them to a parent. The first version that writes it is not known.
- Not tested: a script between the two sessions, a parent in a container, or Claude Code started by Codex.

### Which call started the child

The line names the session, not the call. Two exact rules, in order:

1. The child's session id appears in a tool result. `claude -p --output-format json` prints `session_id`, and `codex exec --json` is reported to print `thread_id`.
2. Exactly one shell call was open in the parent when the child started.

If neither holds, show the parent without a call. Never guess.

### CI and software factories

- When a workflow or script starts each session, the sessions are siblings and nothing in them says so.
- The files are on the runner, and disappear with it unless saved. The Claude Code GitHub Action outputs `session_id` and `execution_file`.
- MicroManage makes no network calls, so the user brings the files: save `~/.claude/projects` as a CI artifact, download it, add the folder.
- Grouping has to be declared. Simplest: one added folder is one pipeline run. `claude -p --name` could also carry a run name.

### Approaches

| Approach | Trade-off |
|---|---|
| **Put the child inside the parent's run as another agent** (recommended) | Timeline, Lifetime and the delegation flags then work across sessions. Totals must count the child once |
| Links to click between separate runs | Much less work, but no shared timeline and no flags across sessions |

## 3. Custom scripts

- **Claude Agent SDK scripts already work.** The SDK writes normal transcripts to `~/.claude/projects` by default.
- **Scripts that call an API directly** leave no record, so something has to write one.

| Approach | Trade-off |
|---|---|
| **Import ATIF 2.0 files** (recommended) | An open format with one JSON object per line. It has start and end times for steps and calls, cache-read and cache-write tokens, parent links, and normalised tool names. Python package `atif` 2.0.0 (Apache-2.0). Published 2026-12-18, so it may still change |
| Our own SDK | Full control, but a package per language to maintain, and nobody has it installed |
| Import OpenTelemetry files | Many libraries already emit it. The GenAI agent conventions and the OTLP file format are both still marked Development |

- ATIF has two document types: `.atif-e.jsonl` (events, appended as the script runs) and `.atif.jsonl` (finished trajectories). ATIF 1.x is one JSON document, so its numbers can't open a line.
- ATIF input tokens include cache reads and writes, as Codex's do for cached tokens. Omitted fields mean unknown, not zero.
- The npm package named `atif` is unrelated. TypeScript scripts would write the lines themselves.

## Sources

- [Claude Code environment variables](https://code.claude.com/docs/en/env-vars), [CLI reference](https://code.claude.com/docs/en/cli-reference), [Agent SDK sessions](https://code.claude.com/docs/en/agent-sdk/sessions), [Claude Code Action](https://github.com/anthropics/claude-code-action)
- [ATIF 2.0 RFC](https://github.com/harbor-framework/harbor/blob/main/rfcs/0004-trajectory-format-v2.md), [announcement](https://opensource.googleblog.com/2026/12/one-open-format-for-ai-agent-trajectories-why-were-building-atif-v2-0-with-harbor.html), [Python package](https://pypi.org/project/atif/)
- [OpenTelemetry GenAI agent spans](https://github.com/open-telemetry/semantic-conventions-genai/blob/main/docs/gen-ai/invoke-agent.md), [OTLP file format](https://opentelemetry.io/docs/specs/otel/protocol/file-exporter/)
- [agentsview](https://github.com/kenn-io/agentsview), [headless Claude Code and Codex](https://aq.dev/guides/headless-claude-code-and-codex/)
