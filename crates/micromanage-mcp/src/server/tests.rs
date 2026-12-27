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

    let groups = agents::agent_history(d, args(json!({}))).unwrap();
    assert!(
        list(&groups["groups"])
            .iter()
            .any(|g| g["group"] == "code-reviewer")
    );
    let group = agents::agent_history(d, args(json!({ "group": "code-reviewer" }))).unwrap();
    assert_eq!(group["total"], group["summary"]["wall_ms"]["runs"]);
    let found = read::list_findings(d, args(json!({}))).unwrap();
    assert!(found["total"].as_u64().unwrap() > 0);
}

#[test]
fn context_lists_steps_and_what_they_held() {
    let cache = tempfile::tempdir().unwrap();
    let d = &mut data("lifetime/projects", cache.path());
    let steps = lifetime::context(d, args(json!({ "session": "l-refs" }))).unwrap();
    assert_eq!(steps["steps_total"], 5);
    assert_eq!(steps["steps"][4]["after_compaction"], true);
    let at = lifetime::context(d, args(json!({ "session": "l-refs", "step": 2 }))).unwrap();
    let chars: u64 = (list(&at["items"]).iter())
        .map(|i| i["chars"].as_u64().unwrap())
        .sum();
    assert_eq!(at["context_chars"], chars);
    let e = lifetime::context(d, args(json!({ "session": "l-refs", "step": 6 }))).unwrap_err();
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

#[test]
fn a_finding_can_be_opened_by_its_id() {
    let cache = tempfile::tempdir().unwrap();
    let d = &mut data("projects", cache.path());
    let scopes = [
        json!({}),
        json!({ "project": "-work-alpha" }),
        json!({ "project": "-work-alpha", "agent": "code-reviewer" }),
    ];
    let mut ids = Vec::new();
    for scope in scopes {
        for f in list(&read::list_findings(d, args(scope)).unwrap()["findings"]) {
            let got = read::get_finding(d, args(json!({ "id": f["id"] }))).unwrap();
            for key in ["kind", "target", "matches", "ms", "tokens", "group"] {
                assert_eq!(got[key], f[key], "{key}");
            }
            assert_eq!(got["matches"], list(&got["evidence"]).len());
            assert!(!got["target"].as_str().unwrap().contains(char::is_control));
            ids.push(f["id"].clone());
        }
    }
    let run = read::get_run(d, args(json!({ "session": "s-orchestrator" }))).unwrap();
    for f in list(&run["findings"]) {
        let got = read::get_finding(d, args(json!({ "id": f["id"] }))).unwrap();
        assert_eq!(
            (&got["agent"], &got["session"]),
            (&f["agent"], &run["session"])
        );
        ids.push(f["id"].clone());
    }
    let all = ids.len();
    ids.sort_by_key(Value::to_string);
    ids.dedup();
    assert_eq!(ids.len(), all, "each finding has an id of its own");

    let id = &ids[0];
    check_finding(d, args(json!({ "id": id }))).unwrap();
    check_finding(d, args(json!({ "id": id, "match": 0 }))).unwrap_err();
    check_finding(d, args(json!({ "id": id, "match": 9_999 }))).unwrap_err();
    check_finding(d, args(json!({ "id": "f_0" }))).unwrap_err();
}

#[test]
fn a_run_compares_each_agent_with_its_group() {
    let cache = tempfile::tempdir().unwrap();
    let d = &mut data("projects", cache.path());
    let run = read::get_run(d, args(json!({ "session": "s-orchestrator" }))).unwrap();
    let reviewer = &run["agents"][1];
    assert_eq!(reviewer["group"], "code-reviewer");
    let share = &reviewer["ratios"]["permission_wait_share_of_wall_time"];
    assert!(share["value"].as_f64().unwrap() > 0.5);
    assert_eq!(share["group_in_other_runs"]["runs"], 3);
    assert!(!list(&reviewer["measures"]).is_empty());
}

#[test]
fn an_item_says_what_was_used_of_it() {
    let cache = tempfile::tempdir().unwrap();
    let d = &mut data("lifetime/projects", cache.path());
    let life = lifetime::context(d, args(json!({ "session": "l-refs" }))).unwrap();
    // The MCP report's result, by its call.
    let call = (list(&life["steps"]).iter())
        .flat_map(|s| list(&s["calls"]))
        .find(|c| c["tool"] == "mcp__ci__report")
        .unwrap();
    let ask = json!({ "session": "l-refs", "call": call["id"] });
    let item = lifetime::get_item(d, args(ask)).unwrap();
    assert_eq!(item["is_json"], true);
    assert!(item["text"].as_str().unwrap().contains("src/limits.rs"));
    let used = (list(&item["values"]).iter())
        .filter(|v| !list(&v["written_again"]).is_empty())
        .count();
    assert_eq!(item["references"]["values_referenced"], used);
    assert!(used > 0);
    // The same item by its number.
    let ask = json!({ "session": "l-refs", "item": item["item"] });
    assert_eq!(lifetime::get_item(d, args(ask)).unwrap(), item);
    lifetime::get_item(d, args(json!({ "session": "l-refs" }))).unwrap_err();

    let n = &item["item"];
    let show = json!({ "session": "l-refs", "item": n, "open": true });
    let Show::Context { at, .. } = check_context(d, args(show)).unwrap() else {
        panic!("not a context");
    };
    assert_eq!(at.item, Some(n.as_u64().unwrap() as usize - 1));
    for wrong in [
        json!({ "session": "l-refs", "item": 9_999 }),
        json!({ "session": "l-refs", "flag": 1 }),
        json!({ "session": "l-refs", "open": true }),
        json!({ "session": "l-refs", "item": n, "call": call["id"] }),
    ] {
        check_context(d, args(wrong)).unwrap_err();
    }
}

#[test]
fn handoffs_and_flags_are_reported() {
    let cache = tempfile::tempdir().unwrap();
    let d = &mut data("projects", cache.path());
    let life = json!({ "session": "s-orchestrator", "agent": 1 });
    let life = lifetime::context(d, args(life)).unwrap();
    assert!((list(&life["flags"]).iter()).any(|f| f["kind"] == "rediscovery"));
    let show = json!({ "session": "s-orchestrator", "agent": 1, "flag": 1, "open": true });
    check_context(d, args(show)).unwrap();

    let all = json!({ "session": "s-background", "agent": 1 });
    let all = lifetime::get_handoff(d, args(all)).unwrap();
    let kinds: Vec<&Value> = list(&all["messages"])
        .iter()
        .map(|m| &m["message"])
        .collect();
    assert_eq!(kinds, ["brief", "follow_up", "handback", "handback"]);
    let brief = json!({ "session": "s-orchestrator", "agent": 1, "message": "brief" });
    let got = lifetime::get_handoff(d, args(brief.clone())).unwrap();
    assert!((list(&got["found_again"]).iter()).any(|a| a["flag"] == "rediscovery"));
    check_handoff(d, args(brief)).unwrap();
    let third = json!({
        "session": "s-background", "agent": 1, "message": "handback", "number": 3
    });
    check_handoff(d, args(third)).unwrap_err();
    // The top-level agent has no parent.
    let top = json!({ "session": "s-background", "agent": 0, "message": "brief" });
    check_handoff(d, args(top)).unwrap_err();
}

#[test]
fn tool_outputs_are_summarised_when_asked_for() {
    let cache = tempfile::tempdir().unwrap();
    let d = &mut data("lifetime/projects", cache.path());
    let all = agents::tool_outputs(d, args(json!({}))).unwrap();
    assert_eq!(all["complete"], true);
    let tool = json!({ "tool": "mcp__ci__report", "project": "-work-beta" });
    let one = agents::tool_outputs(d, args(tool)).unwrap();
    assert!((list(&one["fields"]).iter()).any(|f| f["field"] == "by_file.*"));
    assert_eq!(one["tool"]["outputs"], list(&one["outputs"]).len());
    agents::tool_outputs(d, args(json!({ "tool": "typo" }))).unwrap_err();
}

#[test]
fn differing_runs_are_counted_against_the_rest() {
    let cache = tempfile::tempdir().unwrap();
    let d = &mut data("projects", cache.path());
    let slow = json!([{ "session": "s-orchestrator", "agent": 1 }]);
    let ask = json!({ "group": "code-reviewer", "runs": slow });
    let got = agents::explain_difference(d, args(ask)).unwrap();
    assert_eq!(
        (&got["selected_runs"], &got["other_runs"]),
        (&json!(1), &json!(3))
    );
    assert_eq!(got["differences"][0]["selected_share"], 1.0);
    let ask = json!({ "group": "test-writer", "runs": slow });
    agents::explain_difference(d, args(ask)).unwrap_err();

    let ask = json!({ "project": "-work-alpha", "group": "code-reviewer" });
    let got = agents::compare_versions(d, args(ask)).unwrap();
    assert_eq!(got["file"], ".claude/agents/code-reviewer.md");
    // Every run is counted once, under its version or as unknown.
    let known: u64 = (list(&got["versions"]).iter())
        .map(|v| v["runs"].as_u64().unwrap())
        .sum();
    assert_eq!(known + got["runs_of_unknown_version"].as_u64().unwrap(), 4);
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
    let reviewer = json!({ "project": "-work-alpha", "agent": "code-reviewer" });
    let with = |more: Value| {
        let mut v = reviewer.clone();
        v.as_object_mut()
            .unwrap()
            .extend(more.as_object().unwrap().clone());
        v
    };
    check_page(d, args(with(json!({ "page": "findings" })))).unwrap();
    check_page(d, args(with(json!({ "page": "runs" })))).unwrap_err();
    check_page(
        d,
        args(with(json!({ "page": "findings", "agent": "typo" }))),
    )
    .unwrap_err();
    check_page(
        d,
        args(json!({ "page": "findings", "agent": "code-reviewer" })),
    )
    .unwrap_err();

    let group = json!({ "project": "-work-alpha", "group": "code-reviewer", "view": "heatmap" });
    check_agents(d, args(group.clone())).unwrap();
    let mut runs = group.clone();
    runs["runs"] = json!([{ "session": "s-orchestrator", "agent": 1 }]);
    check_agents(d, args(runs.clone())).unwrap();
    runs["runs"][0]["agent"] = 2.into();
    check_agents(d, args(runs)).unwrap_err();
    let mut tool = group.clone();
    tool["tool"] = "Read".into();
    check_agents(d, args(tool.clone())).unwrap_err();
    tool["view"] = "tool_outputs".into();
    check_agents(d, args(tool)).unwrap();

    check_agent(d, "s-solo", Some(0), None).unwrap();
    check_agent(d, "s-solo", Some(1), None).unwrap_err();
    check_agent(d, "s-solo", Some(0), Some("typo")).unwrap_err();
    // Steps count from 1 for the agent and from 0 for the window.
    let show = check_context(d, args(json!({ "session": "s-solo", "step": 1 }))).unwrap();
    let Show::Context { at, .. } = &show else {
        panic!("not a context");
    };
    assert_eq!(at.step, Some(0));
    check_context(d, args(json!({ "session": "s-solo", "step": 0 }))).unwrap_err();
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
    assert_eq!(tools.len(), 23);
    for t in tools {
        let hints = t.annotations.unwrap();
        let shows = t.name.starts_with("show_");
        assert_eq!(hints.read_only_hint, Some(!shows), "{}", t.name);
        assert_eq!(hints.open_world_hint, Some(false), "{}", t.name);
        assert_eq!(t.description.unwrap().contains("Silent."), !shows);
    }
}
