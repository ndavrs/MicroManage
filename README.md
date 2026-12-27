# MicroManage

MicroManage is a desktop app for exploring Claude Code runs, tool calls and
delegations from local transcripts.

## Search

Queries are written in KQL, the Kusto Query Language.
[KayCue](https://github.com/ndavrs/KayCue) checks them and translates them for
the local index. A query names the table `Events`, then lists steps after `|`:

```kusto
Events | where tool == 'Bash' and duration > 30s | sort by duration
```

The bar starts with `Events | `. Suggestions appear while you type: steps,
columns, functions, and values and input keys from the index. Use Up and Down
to highlight one, and Tab or Enter to accept it. With no highlight, Tab accepts
the first one and Enter runs the search. Down also asks for suggestions, and
Esc dismisses them.

Errors are underlined. Point at one to read it, or at any word to see what it
means. A search stops after 30 seconds, or when you start another one.

### Steps

KayCue supports `where`, `project`, `extend`, `summarize`, `sort`, `top`,
`take`, `count` and `distinct`. It reports an error for anything else. Without a
`sort` or `top`, events come in order of time.

| Query | Result |
|---|---|
| `Events \| where kind == 'tool_use' \| top 20 by duration` | the 20 slowest calls |
| `Events \| where tool in ('Read', 'Grep') and target contains 'main'` | reads and searches of `main` |
| `Events \| project id, ts, tool, input.command` | only these columns |
| `Events \| summarize calls = count() by tool` | the number of events per tool |
| `Events \| summarize sum(usage_output) by bin(ts, 1d), model` | output tokens per UTC day and model |

The table shows the columns that the query returns. Click a row to open its
transcript line. This needs the event's own `id` in the result, so a row does
nothing after a `project` without `id`. Totals, from `summarize`, `distinct` or
`count`, stand for many lines and open none.

### Columns

Each row is a user message, a tool call (`kind == 'tool_use'`), its result
(`kind == 'tool_result'`) or an API response (`kind == 'response'`).

| Column | Type | Rows |
|---|---|---|
| `ts` | datetime | all |
| `id`, `line` | number | all |
| `path`, `project`, `session`, `agent_type`, `branch`, `version` | text | all |
| `agent_id` | text | subagents |
| `kind`, `tool`, `model`, `origin` | text | where present |
| `target` | text | calls and their results |
| `text` | text | messages and responses |
| `duration` | timespan, call to result | calls and their results |
| `is_error` (`'true'`, `'false'`), `permission` (`'user'`, `'config'`) | text | calls and their results |
| `result_chars` | number | calls and their results |
| `stop_reason` | text | responses |
| `usage_input`, `usage_output`, `usage_cache_read`, `usage_cache_write`, `usage_thinking` | number, counted once per message | responses |
| `input` | JSON | calls |

### Text

`==` matches the whole value with case, and `=~` without case. `contains`,
`startswith` and `endswith` ignore case, and `contains_cs` and the others with
`_cs` do not. `in` takes a list. Put `!` before a word to reverse it, as in
`!contains`. There are no `*` wildcards: combine two conditions instead, such as
`target contains 'parse' and target endswith '.rs'`.

A missing value is not equal to anything, so `tool != 'Read'` also keeps events
without a tool. `isnotempty(tool)` leaves them out.

### Numbers and times

Durations take `ms`, `s`, `m`, `h` or `d`: `duration > 1500ms`. Times compare
with `ago(7d)` or `datetime(2026-11-05)`, in UTC. The time range beside the bar
applies before the first step.

### Tool input

`input.command` reads a field of the call's input. Use `input['file-path']` for
other names and `[0]` for list items, as in
`input.edits[0].old_string contains 'fn'`. Convert numbers first:
`tolong(input.timeout) > 60000`. Typing `input.` suggests the keys of the tool
that the query names with `tool ==`, or of every tool. Strings longer than 2,000
characters are indexed only up to that length, so file contents in Write and
Edit calls match only near their start.

### Filter by field

The sidebar counts values in the matches. Click a value to add a `where` step to
the query, or Alt-click to exclude it. Each field lists its six most frequent
values; "Show all" lists up to 1,000. Values that responses carry also show
the output tokens of those responses. The list stays sorted by count.

The histogram and the sidebar describe events, so they are not available when a
query returns totals or drops `ts`.

## Use it from your agent

`micromanage mcp` is an [MCP](https://modelcontextprotocol.io) server, so your
own agent can read MicroManage. In Claude Code, add it once:

```sh
claude mcp add --scope user micromanage -- micromanage mcp
```

Use the full path of the executable when it is not on your `PATH`.

There are two kinds of tools. **Silent** tools give your agent data and leave
the window as it is. They also work while MicroManage is closed. **Show** tools
open a page in the open window and bring it to the front. **Back to your page**
returns you to where you were, with your filters and selections.

| To learn about | Silent | Show |
|---|---|---|
| Projects and runs | `status`, `list_runs`, `get_run` | `show_page`, `show_run` |
| Recoverable waste, with its proof | `list_findings`, `get_finding` | `show_finding` |
| An agent's context: steps, flags, items and what was used of them | `get_context`, `get_item` | `show_context` |
| What a brief or a handback passed on, and what was read again | `get_handoff` | `show_handoff` |
| One agent over many runs: trend, tool outputs, why some runs differ | `agent_history`, `tool_outputs`, `explain_difference` | `show_agents` |
| Two versions of an agent's definition | `compare_versions` | `show_comparison` |
| Any event or transcript line | `search`, `read_lines` | `show_search`, `show_lines` |

Ask, for example, "what did the reviewer's brief leave out?" for an answer in
the chat, or "show me the most expensive finding" to have it opened in the window.

**What leaves your machine:** MicroManage itself still opens no network
connection. However, whatever a tool returns goes to your agent, and your agent
sends it to its model provider. That includes prompts, commands and tool results
from any indexed chat, not only the current one. The server runs only when you
have added it to an agent.

The server keeps an index of its own beside the app's, so the first call reads
every transcript and takes longer. Later calls read only changed files, at most
every 30 seconds.

## Install

Choose an archive matching your system and CPU from
[GitHub Releases](https://github.com/ndavrs/MicroManage/releases).
Windows uses ZIP. macOS and Linux use tar.gz. Compare the download's SHA-256
digest with the entry in `SHA256SUMS`, then extract it. Run `micromanage.exe`
on Windows or `./micromanage` on macOS and Linux. Keep the two font license
files with the executable when redistributing it.

The archives contain one native executable with embedded fonts and UI strings.
The builds have no publisher signature or macOS notarization. Linux requires
a graphical session (X11 or Wayland), graphics drivers and system libraries
compatible with the Ubuntu 24.04 build.

## Install with Cargo

Use stable Rust 1.100 or newer and your platform's native build tools
(MSVC on Windows, Xcode command line tools on macOS). On Ubuntu 24.04 install
the build dependencies first.

```sh
sudo apt-get update
sudo apt-get install -y build-essential pkg-config libxkbcommon-dev libxkbcommon-x11-dev \
  libwayland-dev libvulkan-dev libx11-xcb-dev libxcb1-dev libfontconfig-dev libasound2-dev
```

For a tagged release, substitute a tag from GitHub Releases for `v0.1.0`.
Cargo builds the app and its local core dependency from the same checkout.

```sh
cargo install --locked --git https://github.com/ndavrs/MicroManage.git --tag v0.1.0 micromanage-app
micromanage --version
```

From the root of a local checkout, including before the first release, use
`cargo install --locked --path crates/micromanage-app`.

## Make a release

1. Set the workspace version in `Cargo.toml`, run `cargo test --workspace`,
   and commit the release sources with the updated `Cargo.lock`.
2. Run **Actions → Release → Run workflow** on that revision to build and
   inspect the three native packages without publishing. Each archive name
   includes the Rust host triple. Test the extracted app with `--smoke` on
   a graphical desktop. It should open a window and quit after two frames.
3. Once ready to publish, push a matching stable tag such as `v0.1.0`.
   The workflow checks each installed binary's version against the tag.
   After all three builds succeed it creates a GitHub Release with the
   archives, SHA-256 checksums and generated release notes.

To reproduce the native archive locally, run these commands from the
workspace root with Python 3.9+ available. Output goes to `target/dist`.

```sh
cargo install --locked --path crates/micromanage-app --bin micromanage --root target/install
python scripts/package.py
```
