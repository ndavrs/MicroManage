use std::path::{Path, PathBuf};

use micromanage_core::findings::Groups;

use super::*;

fn fixtures(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../micromanage-core/tests/fixtures/claude")
        .join(name)
        .canonicalize()
        .unwrap()
}

fn config(folder: &str, cache: &Path) -> Config {
    let folder = fixtures(folder);
    Config {
        cache: cache.to_path_buf(),
        folder: Box::new(move || Some(folder.clone())),
        groups: Box::new(|| Ok(Groups::default())),
    }
}

fn data(folder: &str, cache: &Path) -> Data {
    Data::new(config(folder, cache))
}

fn args<T: serde::de::DeserializeOwned>(v: Value) -> T {
    serde_json::from_value(v).unwrap()
}

fn list(v: &Value) -> &Vec<Value> {
    v.as_array().unwrap()
}

#[test]
fn silent_tools_give_the_documented_numbers() {
    let cache = tempfile::tempdir().unwrap();
    let d = &mut data("projects", cache.path());
    let status = read::status(d, args(json!({}))).unwrap();
    assert_eq!(status["unparsed_runs"], 2);
    // The worktree is grouped under its parent project.
    assert_eq!(list(&status["projects"]).len(), 1);

    let runs = read::list_runs(d, args(json!({ "limit": 3 }))).unwrap();
    assert_eq!(runs["total"], status["runs"]);
    assert_eq!(list(&runs["runs"]).len(), 3);

    // The totals in the fixtures' README.
    let run = json!({ "session": "s-orchestrator", "agent": 0, "sources": true });
    let run = read::get_run(d, args(run)).unwrap();
    assert_eq!(run["tokens"]["total"], 23_644);
    assert_eq!(run["tokens"]["output"], 1_590);
    assert_eq!(list(&run["agents"]).len(), 3);
    assert!(!list(&run["token_sources"]).is_empty());
    let calls = &run["selected_agent"];
    assert_eq!(calls["calls_total"], list(&calls["calls"]).len());
    // Without an agent, the findings are those of every agent.
    let run = read::get_run(d, args(json!({ "session": "s-orchestrator" }))).unwrap();
    let kinds: Vec<&str> = (list(&run["findings"]).iter())
        .map(|f| f["kind"].as_str().unwrap())
        .collect();
    for kind in ["rediscovery", "sibling_overlap", "repeated_work"] {
        assert!(kinds.contains(&kind), "{kind} in {kinds:?}");
    }

    let reads = json!({ "query": "Events | where kind == 'tool_use' and tool == 'Read'" });
    let reads = read::search(d, args(reads)).unwrap();
    assert_eq!(reads["total"], 7);
    assert_eq!(list(&reads["rows"]).len(), 7);

    let groups = read::agent_history(d, args(json!({}))).unwrap();
    assert!(
        list(&groups["groups"])
            .iter()
            .any(|g| g["group"] == "code-reviewer")
    );
    let group = read::agent_history(d, args(json!({ "group": "code-reviewer" }))).unwrap();
    assert_eq!(group["total"], group["summary"]["wall_ms"]["runs"]);
    let found = read::list_findings(d, args(json!({}))).unwrap();
    assert!(found["total"].as_u64().unwrap() > 0);
}

#[test]
fn context_lists_steps_and_what_they_held() {
    let cache = tempfile::tempdir().unwrap();
    let d = &mut data("lifetime/projects", cache.path());
    let steps = read::context(d, args(json!({ "session": "l-refs" }))).unwrap();
    assert_eq!(steps["steps_total"], 5);
    assert_eq!(steps["steps"][4]["after_compaction"], true);
    let at = read::context(d, args(json!({ "session": "l-refs", "step": 2 }))).unwrap();
    let chars: u64 = (list(&at["items"]).iter())
        .map(|i| i["chars"].as_u64().unwrap())
        .sum();
    assert_eq!(at["context_chars"], chars);
    let e = read::context(d, args(json!({ "session": "l-refs", "step": 6 }))).unwrap_err();
    assert_eq!(e, "The agent has the steps 1 to 5.");
}

#[test]
fn mistakes_are_explained() {
    let cache = tempfile::tempdir().unwrap();
    let d = &mut data("projects", cache.path());
    let e = read::get_run(d, args(json!({ "session": "nope" }))).unwrap_err();
    assert!(e.contains("nope"), "{e}");
    let e = read::get_run(d, args(json!({ "session": "s-unknown-format" }))).unwrap_err();
    assert!(e.contains("unparsed (version 9.0.0)"), "{e}");
    let e = read::search(d, args(json!({ "query": "Events | wher x" }))).unwrap_err();
    assert!(e.starts_with("The query is not valid"), "{e}");
    let e = read::list_runs(d, args(json!({ "project": "typo" }))).unwrap_err();
    assert!(e.contains("typo"), "{e}");
}

#[test]
fn only_transcripts_can_be_read() {
    let cache = tempfile::tempdir().unwrap();
    let d = &mut data("projects", cache.path());
    let manifest = concat!(env!("CARGO_MANIFEST_DIR"), "/Cargo.toml");
    let e = read::lines(d, args(json!({ "file": manifest, "from": 1 }))).unwrap_err();
    assert!(e.contains("not an indexed transcript"), "{e}");

    let file = read::list_runs(d, args(json!({}))).unwrap()["runs"][0]["file"].clone();
    let got = read::lines(d, args(json!({ "file": file, "from": 1, "to": 2 }))).unwrap();
    assert_eq!(list(&got["lines"]).len(), 2);
    let e = check_lines(d, args(json!({ "file": file, "lines": [1, 99_999] }))).unwrap_err();
    assert!(e.starts_with("The file has the lines 1 to"), "{e}");
}

/// The silent tools must not write where the app reads.
#[test]
fn the_apps_index_is_left_alone() {
    let cache = tempfile::tempdir().unwrap();
    let d = &mut data("projects", cache.path());
    read::status(d, args(json!({ "refresh": true }))).unwrap();
    let app = micromanage_core::index::default_index_path(cache.path());
    assert!(!app.exists());
}

#[test]
fn a_page_is_checked_before_the_window_is_asked() {
    let cache = tempfile::tempdir().unwrap();
    let d = &mut data("projects", cache.path());
    let no = |r: Checked<Show>| r.unwrap_err();
    check_page(d, args(json!({ "page": "findings" }))).unwrap();
    check_page(
        d,
        args(json!({ "page": "agents", "project": "-work-alpha", "agent": "code-reviewer" })),
    )
    .unwrap();
    no(check_page(
        d,
        args(json!({ "page": "agents", "agent": "code-reviewer" })),
    ));
    no(check_page(
        d,
        args(json!({ "page": "compare", "project": "-work-alpha" })),
    ));
    no(check_page(
        d,
        args(json!({ "page": "findings", "project": "-work-alpha", "agent": "typo" })),
    ));

    check_agent(d, "s-solo", Some(0), None).unwrap();
    check_agent(d, "s-solo", Some(1), None).unwrap_err();
    check_agent(d, "s-solo", Some(0), Some("typo")).unwrap_err();
    // Steps count from 1 for the agent and from 0 for the window.
    let show = check_context(d, args(json!({ "session": "s-solo", "step": 1 }))).unwrap();
    assert!(matches!(show, Show::Context { step: Some(0), .. }));
    no(check_context(
        d,
        args(json!({ "session": "s-solo", "step": 0 })),
    ));
    let e = point(d, &show).unwrap_err();
    assert!(e.starts_with("MicroManage is not open"), "{e}");
}

/// A client that starts, calls a tool and leaves.
#[test]
fn a_session_runs_from_the_handshake_to_the_end() {
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
    let cache = tempfile::tempdir().unwrap();
    let (server, client) = tokio::io::duplex(1024 * 1024);
    let agent = std::thread::spawn(move || {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        runtime.block_on(async {
            let mut client = BufReader::new(client);
            let mut answers = Vec::new();
            for (ask, answered) in [
                (
                    json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {
                        "protocolVersion": "2025-06-18", "capabilities": {},
                        "clientInfo": { "name": "test", "version": "0" } } }),
                    true,
                ),
                (
                    json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }),
                    false,
                ),
                (
                    json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/call", "params": {
                        "name": "get_run", "arguments": { "session": "s-solo" } } }),
                    true,
                ),
            ] {
                let line = format!("{ask}\n");
                client.get_mut().write_all(line.as_bytes()).await.unwrap();
                if answered {
                    let mut line = String::new();
                    client.read_line(&mut line).await.unwrap();
                    answers.push(serde_json::from_str::<Value>(&line).unwrap());
                }
            }
            answers
        })
    });
    serve_on(config("projects", cache.path()), || {
        tokio::io::split(server)
    })
    .unwrap();
    let answers = agent.join().unwrap();
    assert_eq!(answers[0]["result"]["serverInfo"]["name"], "micromanage");
    let text = answers[1]["result"]["content"][0]["text"].as_str().unwrap();
    let run: Value = serde_json::from_str(text).unwrap();
    assert_eq!(run["tokens"]["total"], 3_904);
}

/// Agents choose by these hints whether a call needs the user's approval.
#[test]
fn only_show_tools_say_they_change_something() {
    let tools = Server::tool_router().list_all();
    assert_eq!(tools.len(), 13);
    for t in tools {
        let hints = t.annotations.unwrap();
        let shows = t.name.starts_with("show_");
        assert_eq!(hints.read_only_hint, Some(!shows), "{}", t.name);
        assert_eq!(hints.open_world_hint, Some(false), "{}", t.name);
        assert_eq!(t.description.unwrap().contains("Silent."), !shows);
    }
}
