# MCP server — Design

Date: 2026-12-27 · Status: built

## Intent

The user's own agent can use MicroManage in two ways. With **silent access** it gets data and the window does not change. In **show mode** it changes the page in the open window, so it can point at something while it explains it in its own chat.

## How it fits

```mermaid
flowchart LR
  A[User's agent] -->|stdin, stdout| M["micromanage mcp"]
  M -->|reads| I[(its own index)]
  M -->|show_* over a local socket| W[Open window]
  W -->|reads| J[(the app's index)]
```

- **One executable.** `micromanage mcp` starts the server without a window, so releases do not change.
- **The protocol comes from `rmcp`,** the official SDK, without its HTTP transports. The 2026-07-28 revision of MCP has no `initialize` request, and `rmcp` speaks both it and the older ones.
- **The server has its own index,** one per transcript folder. An index update removes files that are not in its folder. An agent started with another `CLAUDE_CONFIG_DIR` would therefore empty the index under an open window. The cost is disk space and one slow first call.
- **The socket** is `micromanage/show.sock` in the cache directory, or a named pipe on Windows. When two windows are open, the first one answers.

## Rules

- A tool returns core's numbers and computes none. Results name transcript files and lines, so numbers can be traced.
- Findings keep the app's ranking. Runs are listed by time, never by consumption.
- An unparsed run gives an error with its version and reason.
- `read_lines` and `show_lines` accept only indexed transcripts.
- Cut text says how many characters are missing.
- `show_*` checks its arguments first, so a wrong id gives the agent an error and leaves the window alone. The window then reads changed transcripts, because the agent can point at a newer chat than it shows.
- The app shows no text from the agent. A caption written by a model would break the rule against generated text.

## Not covered

- The Tool outputs view and Before / after have no data tools. `show_page` opens Before / after without choosing versions.
- The agent cannot see which page the user is on.
