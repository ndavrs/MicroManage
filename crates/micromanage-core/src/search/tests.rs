use super::*;
use crate::index::tests::indexed_fixtures;

type Range = Option<(Ts, Ts)>;

const LONG: Duration = Duration::from_secs(60);

fn q(s: &str) -> Query {
    q_in(s, None)
}

fn q_in(s: &str, range: Range) -> Query {
    Query::new(s, range).unwrap_or_else(|e| panic!("{s}: {e:?}"))
}

fn search(index: &mut Index) -> Search<'_> {
    index.start_search(Arc::default(), LONG).unwrap()
}

/// The number of events a predicate keeps.
fn total(index: &mut Index, predicate: &str) -> u64 {
    let q = q(&format!("Events | where {predicate}"));
    search(index).summary(&q).unwrap().rows
}

fn all(index: &mut Index, q: &Query) -> Vec<Row> {
    search(index).rows(q, &[], 100_000).unwrap()
}

/// One column of every row, as text.
fn column(index: &mut Index, query: &str, name: &str) -> Vec<String> {
    let q = q(query);
    let i = q.columns().iter().position(|c| c.name == name).unwrap();
    all(index, &q)
        .into_iter()
        .map(|r| match &r.cells[i] {
            Cell::Text(s) | Cell::Json(s) => s.clone(),
            c => format!("{c:?}"),
        })
        .collect()
}

fn time(q: &Query, row: &Row) -> Ts {
    let i = q.columns().iter().position(|c| c.name == "ts").unwrap();
    match row.cells[i] {
        Cell::Time(ts) => ts,
        ref c => panic!("{c:?}"),
    }
}

/// One session with a failed Bash call the user approved, a long Write, and
/// a version and branch change on its last line.
fn indexed_session() -> (tempfile::TempDir, Index) {
    let line = |n: u32, typ: &str, ts: &str, version: &str, branch: &str, body: &str| {
        format!(
            r#"{{"type":"{typ}","uuid":"u{n}","timestamp":"2026-11-05T09:00:{ts}.000Z","cwd":"/w","sessionId":"s-t","version":"{version}","gitBranch":"{branch}",{body}}}"#
        )
    };
    let usage = |out: u32| {
        format!(
            r#""usage":{{"input_tokens":3,"cache_creation_input_tokens":40,"cache_read_input_tokens":500,"output_tokens":{out},"output_tokens_details":{{"thinking_tokens":7}}}}"#
        )
    };
    let long = "x".repeat(5000);
    let lines = [
        line(
            1,
            "user",
            "00",
            "2.1.317",
            "main",
            r#""message":{"role":"user","content":"Run the tests"},"origin":{"kind":"human"}"#,
        ),
        line(
            2,
            "assistant",
            "01",
            "2.1.317",
            "main",
            &format!(
                r#""message":{{"model":"m-1","id":"msg_a","role":"assistant","content":[{{"type":"tool_use","id":"t1","name":"Bash","input":{{"command":"cargo test -p core","timeout":5000,"run_in_background":false}}}}],"stop_reason":"tool_use",{}}}"#,
                usage(90)
            ),
        ),
        line(
            3,
            "user",
            "04",
            "2.1.317",
            "main",
            r#""message":{"role":"user","content":[{"type":"tool_result","tool_use_id":"t1","content":"error: 3 failed","is_error":true}]},"permissionDecision":{"decision":"accept","source":"user_temporary"}"#,
        ),
        line(
            4,
            "assistant",
            "05",
            "2.1.317",
            "main",
            &format!(
                r#""message":{{"model":"m-1","id":"msg_b","role":"assistant","content":[{{"type":"tool_use","id":"t2","name":"Write","input":{{"file_path":"/w/src/parse_x.rs","content":"{long}"}}}}],"stop_reason":"tool_use",{}}}"#,
                usage(4000)
            ),
        ),
        line(
            5,
            "user",
            "06",
            "2.1.317",
            "main",
            r#""message":{"role":"user","content":[{"type":"tool_result","tool_use_id":"t2","content":"ok"}]},"permissionDecision":{"decision":"accept","source":"config"}"#,
        ),
        line(
            6,
            "assistant",
            "40",
            "2.1.318",
            "dev",
            &format!(
                r#""message":{{"model":"m-1","id":"msg_c","role":"assistant","content":[{{"type":"text","text":"Three tests fail."}}],"stop_reason":"end_turn",{}}}"#,
                usage(150)
            ),
        ),
    ];
    let dir = tempfile::tempdir().unwrap();
    let project = dir.path().join("projects").join("-w");
    std::fs::create_dir_all(&project).unwrap();
    std::fs::write(project.join("s-t.jsonl"), lines.join("\n")).unwrap();
    let mut index = Index::open_in_memory().unwrap();
    index
        .update(
            &dir.path().join("projects"),
            &std::sync::atomic::AtomicBool::new(false),
            &|_| {},
        )
        .unwrap();
    (dir, index)
}

#[test]
fn call_result_and_response_facts() {
    let (_dir, mut index) = indexed_session();
    let i = &mut index;
    assert_eq!(total(i, "kind == 'response'"), 3, "the session parsed");
    // Call facts sit on the call's row and its result's row.
    assert_eq!(total(i, "is_error == 'true'"), 2);
    let failed = "is_error == 'true' and kind == 'tool_use' and tool == 'Bash'";
    assert_eq!(total(i, failed), 1);
    assert_eq!(total(i, "is_error == 'false'"), 2);
    assert_eq!(total(i, "permission == 'user'"), 2);
    assert_eq!(total(i, "permission == 'config' and tool == 'Write'"), 2);
    assert_eq!(total(i, "stop_reason == 'end_turn'"), 1);
    assert_eq!(total(i, "stop_reason == 'tool_use'"), 2);
    assert_eq!(total(i, "version == '2.1.318'"), 1);
    assert_eq!(total(i, "branch == 'dev'"), 1);
    assert_eq!(total(i, "branch == 'main'"), total(i, "id > 0") - 1);
}

#[test]
fn numbers_and_durations() {
    let (_dir, mut index) = indexed_session();
    let i = &mut index;
    assert_eq!(total(i, "duration >= 3s and kind == 'tool_use'"), 1);
    assert_eq!(total(i, "duration == 3s"), 2);
    assert_eq!(total(i, "duration < 2s"), 2, "the Write and its result");
    assert_eq!(total(i, "result_chars > 10"), 2);
    assert_eq!(total(i, "result_chars == 2 and kind == 'tool_result'"), 1);
    assert_eq!(total(i, "usage_output >= 4000"), 1);
    assert_eq!(total(i, "usage_output > 100"), 2);
    assert_eq!(total(i, "usage_cache_read == 500"), 3);
    assert_eq!(total(i, "usage_thinking == 7"), 3);
    assert_eq!(total(i, "usage_input < 3"), 0);
    let slow = q("Events | where kind == 'tool_use' | top 1 by duration | project tool, duration");
    assert_eq!(
        all(i, &slow)[0].cells,
        [Cell::Text("Bash".into()), Cell::Span(3_000_000)]
    );
}

#[test]
fn input_paths_and_clipping() {
    let (_dir, mut index) = indexed_session();
    let i = &mut index;
    assert_eq!(total(i, "input.command contains 'CARGO'"), 1);
    assert_eq!(total(i, "input.command startswith_cs 'cargo'"), 1);
    assert_eq!(total(i, "input.command startswith_cs 'Cargo'"), 0);
    assert_eq!(total(i, "input.command == 'cargo'"), 0, "the whole value");
    assert_eq!(total(i, "input['command'] == 'cargo test -p core'"), 1);
    assert_eq!(total(i, "tolong(input.timeout) > 4000"), 1);
    assert_eq!(total(i, "input.run_in_background == false"), 1);
    assert_eq!(total(i, "input.content startswith 'x'"), 1);
    assert_eq!(total(i, "isnull(input.nothing)"), total(i, "id > 0"));
    let long = "Events | where tool == 'Write' and kind == 'tool_use'
        | project n = strlen(tostring(input.content))";
    assert_eq!(all(i, &q(long))[0].cells, [Cell::Long(2000)], "clipped");
    let json = column(i, "Events | where tool == 'Bash' | project input", "input");
    // The order of the keys follows a feature of serde_json that the app turns on.
    let input: serde_json::Value = serde_json::from_str(&json[0]).unwrap();
    assert_eq!(
        input,
        serde_json::json!({"command": "cargo test -p core", "run_in_background": false, "timeout": 5000})
    );
}

#[test]
fn text_operators_take_the_place_of_wildcards() {
    let (_dir, mut index) = indexed_session();
    let i = &mut index;
    let ends = "target contains 'PARSE' and target endswith '.RS'";
    assert_eq!(total(i, ends), 2, "without case");
    assert_eq!(total(i, "target contains_cs 'PARSE'"), 0, "with case");
    assert_eq!(total(i, "target contains 'parse%x'"), 0, "% is literal");
    assert_eq!(total(i, "target startswith '/w/'"), 2);
    assert_eq!(total(i, "tool startswith_cs 'b'"), 0);
    assert_eq!(
        total(i, "text contains 'tests' or target contains 'tests'"),
        2
    );
    assert_eq!(total(i, "target == '/w/src/parse_x.rs'"), 2);
    assert_eq!(total(i, "target =~ '/W/src/parse_x.rs'"), 2);
}

#[test]
fn a_missing_value_is_not_equal_to_any() {
    let mut index = indexed_fixtures();
    let i = &mut index;
    let every = total(i, "id > 0");
    let reads = total(i, "tool == 'Read'");
    assert!(reads > 0 && total(i, "isnull(tool)") > 0);
    assert_eq!(total(i, "tool != 'Read'"), every - reads);
    assert_eq!(total(i, "tool == 'read'"), 0, "values match with case");
    assert_eq!(total(i, "tool == 'Read' and kind == 'tool_use'"), 7);
    assert_eq!(
        total(
            i,
            "agent_type == 'code-reviewer' and kind == 'tool_use' and tool == 'Read'"
        ),
        2
    );
    assert_eq!(total(i, "origin == 'coordinator'"), 1);
    assert_eq!(
        total(
            i,
            "project == '-work-alpha' and session == 's-worktree' and kind == 'response'"
        ),
        3
    );
}

/// The SQL for a query, on one line, with its parameters.
fn sql(q: &Query) -> (String, Vec<kaycue::Value>) {
    let c = schema::compile(&q.then("| project id | take 3")).unwrap();
    (c.sql, c.params)
}

#[test]
fn golden_sql() {
    let (text, params) = sql(&q_in(
        "Events | where tool == 'Read' and duration > 1500ms",
        Some((1_000, 2_000)),
    ));
    // The time range and the duration compare the stored integers.
    for part in [
        r#"FROM "temp"."search_events" AS t"#,
        "WHERE (c0 BETWEEN CAST(? AS INTEGER) AND CAST(? AS INTEGER))",
        "ORDER BY s1_0 ASC NULLS FIRST, s1_1 ASC NULLS FIRST LIMIT ?",
    ] {
        assert!(text.contains(part), "{part}\n{text}");
    }
    use kaycue::Value::{Long, String as Text};
    assert_eq!(
        params,
        [
            Long(1_000),
            Long(2_000),
            Text("Read".into()),
            Long(1_500),
            Long(3)
        ]
    );
    let c = schema::compile("Events | summarize n = count() by tool").unwrap();
    assert!(c.sql.contains("GROUP BY c3"), "{}", c.sql);
    assert!(
        c.sql
            .ends_with(r#"SELECT c3 AS "tool", c29 AS "n" FROM kaycue_q1 AS q1"#),
        "{}",
        c.sql
    );
}

#[test]
fn the_range_and_the_order_use_the_time_index() {
    let index = indexed_fixtures();
    let plan = |q: &Query| {
        let (text, params) = sql(q);
        let params = params.into_iter().map(|p| match p {
            kaycue::Value::Long(n) => rusqlite::types::Value::Integer(n),
            kaycue::Value::String(s) => rusqlite::types::Value::Text(s),
            p => panic!("{p:?}"),
        });
        let mut stmt = index
            .conn
            .prepare(&format!("EXPLAIN QUERY PLAN {text}"))
            .unwrap();
        stmt.query_map(rusqlite::params_from_iter(params), |r| {
            r.get::<_, String>(3)
        })
        .unwrap()
        .collect::<rusqlite::Result<Vec<_>>>()
        .unwrap()
        .join("\n")
    };
    let ranged = plan(&q_in("Events | where tool == 'Read'", Some((0, 1))));
    assert!(ranged.contains("events_ts (ts>? AND ts<?)"), "{ranged}");
    let every = plan(&q("Events | where tool == 'Read'"));
    assert!(every.contains("INDEX events_ts"), "{every}");
    for p in [ranged, every] {
        assert!(!p.contains("TEMP B-TREE"), "rows are read in order: {p}");
    }
}

#[test]
fn copied_messages_are_left_out() {
    let mut index = indexed_fixtures();
    let count = |sql: &str| -> i64 { index.conn.query_row(sql, [], |r| r.get(0)).unwrap() };
    let stored = count("SELECT COUNT(*) FROM events");
    let copied = count("SELECT COUNT(*) FROM events JOIN copies USING (message_id, path)");
    assert!(copied > 0);
    let q = q("Events");
    let summary = search(&mut index).summary(&q).unwrap();
    assert_eq!(summary.rows as i64, stored - copied);
}

#[test]
fn rows_open_their_lines() {
    let mut index = indexed_fixtures();
    let q = q("Events | where tool == 'Read' and kind == 'tool_use' | project id, x = tool");
    let rows = all(&mut index, &q);
    assert_eq!(rows.len(), 7);
    for row in rows {
        let at = index.event_line(row.event.unwrap()).unwrap().unwrap();
        let text = std::fs::read_to_string(&at.file).unwrap();
        let line = text.lines().nth(at.line as usize - 1).unwrap();
        assert!(line.contains(r#""name":"Read""#), "{line}");
        assert!(line.contains(&at.session) || !at.session.is_empty());
    }
    assert!(index.event_line(-1).unwrap().is_none());
    for query in [
        "Events | project tool",
        "Events | project id = line",
        "Events | distinct id",
    ] {
        let rows = all(&mut index, &super::Query::new(query, None).unwrap());
        assert!(
            !rows.is_empty() && rows.iter().all(|r| r.event.is_none()),
            "{query}"
        );
    }
}

#[test]
fn every_way_of_paging_gives_the_whole_result() {
    let mut index = indexed_fixtures();
    let every = all(&mut index, &q("Events"));
    let q0 = q("Events");
    assert!(
        every
            .windows(2)
            .any(|w| time(&q0, &w[0]) == time(&q0, &w[1]))
    );
    let range = Some((time(&q0, &every[1]), time(&q0, &every[every.len() - 2])));
    for query in [
        "Events | where kind != 'user'",
        "Events | take 20",
        "Events | sort by tool asc",
        "Events | top 20 by duration",
        "Events | project tool, ts",
        "Events | summarize count() by tool, kind",
    ] {
        let q = q_in(query, range);
        let expected = all(&mut index, &q);
        let mut read: Vec<Row> = Vec::new();
        loop {
            let more = search(&mut index).rows(&q, &read, 7).unwrap();
            if more.is_empty() {
                break;
            }
            read.extend(more);
        }
        assert_eq!(read, expected, "{query}");
        let rows = search(&mut index).summary(&q).unwrap().rows;
        assert_eq!(rows, expected.len() as u64, "{query}");
    }
}

#[test]
fn the_numbers_around_the_rows_agree_with_them() {
    let mut index = indexed_fixtures();
    let q0 = q("Events");
    let every = all(&mut index, &q0);
    let span = (time(&q0, &every[0]), time(&q0, &every[every.len() / 2]));
    for query in [
        "Events",
        "Events | where kind == 'tool_use'",
        "Events | take 12",
        "Events | top 9 by duration",
    ] {
        let q = q_in(query, Some(span));
        let rows = all(&mut index, &q);
        assert!(
            rows.iter()
                .all(|r| (span.0..=span.1).contains(&time(&q, r)))
        );
        let s = search(&mut index);
        let summary = s.summary(&q).unwrap();
        assert_eq!(summary.rows, rows.len() as u64);
        let first = rows.iter().map(|r| time(&q, r)).min().unwrap();
        assert_eq!(summary.span.unwrap().0, first);
        let h = s.histogram(&q, span, 10).unwrap().unwrap();
        assert!(h.bars.len() <= 10 && h.bars[0].0 <= span.0);
        assert!(h.bars.last().unwrap().0 + h.step > span.1);
        assert!(h.bars.windows(2).all(|w| w[1].0 - w[0].0 == h.step));
        assert_eq!(h.bars.iter().map(|b| b.1).sum::<u64>(), summary.rows);
        let runs = s.facet(&q, "session", 1000).unwrap().unwrap();
        assert_eq!(runs.iter().map(|v| v.count).sum::<u64>(), summary.rows);
        assert_eq!(Some(runs.len() as u64), summary.runs);
        assert_eq!(s.distinct(&q, "session").unwrap(), summary.runs);
    }
}

#[test]
fn totals_have_no_histogram_or_field_counts() {
    let mut index = indexed_fixtures();
    let s = search(&mut index);
    for query in [
        "Events | summarize count() by tool",
        "Events | summarize count() by ts, tool, session",
        "Events | distinct tool, ts",
        "Events | count",
        "Events | project tool, session",
        "Events | extend ts = now()",
    ] {
        let q = q(query);
        assert_eq!(s.histogram(&q, (0, 1), 10).unwrap(), None, "{query}");
        assert_eq!(s.facet(&q, "tool", 5).unwrap(), None, "{query}");
        assert_eq!(s.distinct(&q, "tool").unwrap(), None, "{query}");
        let summary = s.summary(&q).unwrap();
        assert_eq!(summary.span, None);
        assert_eq!(summary.runs.is_none(), q.totals(), "{query}");
    }
    // A column the query dropped or changed to another type cannot be counted.
    let q = q("Events | project ts, id, tool, kind = line");
    assert!(s.facet(&q, "tool", 5).unwrap().is_some());
    assert_eq!(s.facet(&q, "kind", 5).unwrap(), None);
    assert_eq!(s.facet(&q, "model", 5).unwrap(), None);
}

#[test]
fn no_match_has_no_span() {
    let mut index = indexed_fixtures();
    let q = q("Events | where tool == 'NoSuchTool'");
    let s = search(&mut index);
    let empty = Summary {
        rows: 0,
        runs: Some(0),
        span: None,
    };
    assert_eq!(s.summary(&q).unwrap(), empty);
    let h = s.histogram(&q, (0, 1), 10).unwrap().unwrap();
    assert!(h.bars.len() >= 2 && h.bars.iter().all(|b| b.1 == 0));
    assert_eq!(s.facet(&q, "tool", 5).unwrap(), Some(Vec::new()));
}

#[test]
fn slices_are_round_and_cover_the_span() {
    let day = 86_400_000;
    assert_eq!(slices((0, 0), 48), (1, 1));
    assert_eq!(slices((0, 47), 48), (1, 48));
    assert_eq!(slices((0, 48), 48), (2, 25));
    assert_eq!(slices((0, day - 1), 48), (30 * 60_000, 48));
    assert_eq!(slices((0, 7 * day), 48).0, 6 * 3_600_000);
    assert_eq!(slices((0, 5000 * day), 48).0, 112 * day);
    // 0001-01-01 was a Monday, so a week starts on one.
    assert_eq!(bin(3 * day, 7 * day), -3 * day);
    assert_eq!(bin(4 * day, 7 * day), 4 * day);
}

#[test]
fn facets_carry_output_tokens_but_sort_by_count() {
    let (_dir, mut index) = indexed_session();
    let s = search(&mut index);
    let every = q("Events");
    let facet = |column, limit| s.facet(&every, column, limit).unwrap().unwrap();
    assert_eq!(
        facet("model", 10),
        [FacetValue {
            value: "m-1".into(),
            count: 5,
            output_tokens: 90 + 4000 + 150
        }]
    );
    let kinds = facet("kind", 10);
    assert_eq!(
        kinds.iter().map(|v| v.value.as_str()).collect::<Vec<_>>(),
        ["response", "tool_result", "tool_use", "user"]
    );
    assert_eq!(kinds[0].output_tokens, 4240);
    assert_eq!(kinds[1].output_tokens, 0);
    assert_eq!(facet("target", 1).len(), 1);
    assert_eq!(s.distinct(&every, "target").unwrap(), Some(2));
    let fewer = q("Events | project ts, model");
    assert_eq!(
        s.facet(&fewer, "model", 5).unwrap().unwrap()[0].output_tokens,
        0
    );
}

/// Counts for minutes unless it is stopped.
const SLOW: &str = "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n
    WHERE i < 10000000000) SELECT COUNT(*) FROM n";

#[test]
fn a_new_search_or_the_limit_stops_a_slow_query() {
    let mut index = indexed_fixtures();
    let run = |s: &Search| {
        let r = s.index.conn.query_row(SLOW, [], |r| r.get::<_, i64>(0));
        s.error(r.unwrap_err())
    };
    let stop = Arc::new(AtomicBool::new(false));
    let later = stop.clone();
    let newer = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(50));
        later.store(true, Ordering::Relaxed);
    });
    let s = index.start_search(stop, LONG).unwrap();
    assert!(matches!(run(&s), SearchError::Stopped));
    newer.join().unwrap();
    // Nothing else of the stopped search runs.
    let r = s.rows(&q("Events"), &[], 1);
    assert!(matches!(r, Err(SearchError::Stopped)), "{r:?}");
    drop(s);
    let s = index
        .start_search(Arc::default(), Duration::from_millis(50))
        .unwrap();
    assert!(matches!(run(&s), SearchError::TimedOut));
    let r = s.rows(&q("Events"), &[], 1);
    assert!(matches!(r, Err(SearchError::TimedOut)), "{r:?}");
    drop(s);
    // The connection is free again for everything else.
    let n: i64 = index
        .conn
        .query_row(&SLOW.replace("10000000000", "100000"), [], |r| r.get(0))
        .unwrap();
    assert_eq!(n, 100_000);
}

#[test]
fn a_value_that_cannot_be_converted_is_named() {
    let mut index = indexed_fixtures();
    let q = q("Events | project x = tostring(input)");
    let r = search(&mut index).rows(&q, &[], 1_000);
    assert!(matches!(r, Err(SearchError::Value)), "{r:?}");
}

/// The suggestions at the `|` that `^` marks.
fn suggest(index: &mut Index, marked: &str, range: Range) -> Vec<String> {
    let at = marked.find('^').unwrap();
    let text = marked.replace('^', "");
    let Some(l) = lookup(&text, at) else {
        return Vec::new();
    };
    let found = search(index).suggest(&l, range).unwrap();
    found
        .items
        .into_iter()
        .map(|i| {
            let mut text = text.clone();
            text.replace_range(found.replace.clone(), &i.insert);
            text
        })
        .collect()
}

#[test]
fn values_complete_after_a_comparison() {
    let mut index = indexed_fixtures();
    let i = &mut index;
    for (typed, expected) in [
        (
            "Events | where tool == 'rea^",
            "Events | where tool == 'Read'",
        ),
        ("Events | where tool == ^", "Events | where tool == 'Agent'"),
        (
            "Events | where tool == 'Re^x' | count",
            "Events | where tool == 'Read' | count",
        ),
        (
            "Events | where tool == \"Re^ and kind == \"x\"",
            "Events | where tool == 'Read' and kind == \"x\"",
        ),
        (
            "Events | where kind in ('response', 'tool_u^",
            "Events | where kind in ('response', 'tool_use'",
        ),
        (
            "Events | where kind !in (^",
            "Events | where kind !in ('response'",
        ),
        (
            "Events | where ['kind'] startswith 'tool_u^",
            "Events | where ['kind'] startswith 'tool_use'",
        ),
    ] {
        let found = suggest(i, typed, None);
        assert_eq!(
            found.first().map(String::as_str),
            Some(expected),
            "{typed}: {found:?}"
        );
    }
    for typed in [
        "Events | where tool == '%^",
        "Events | where line == ^",
        "Events | where strlen(^",
        "Events | where nope == '^",
        "Events | where tool == 'Read'^",
        "Events // tool == '^",
        "^",
    ] {
        assert!(suggest(i, typed, None).is_empty(), "{typed}");
    }
    let old = Some((0, 1));
    assert!(suggest(i, "Events | where tool == '^", old).is_empty());
    assert!(!suggest(i, "Events | where session == '^", None).is_empty());
}

#[test]
fn input_keys_and_values_complete() {
    let (_dir, mut index) = indexed_session();
    let i = &mut index;
    let e = |s: &str| format!("Events | where {s}");
    assert_eq!(
        suggest(i, "Events | where tool == 'Bash' and input.^", None),
        ["command", "run_in_background", "timeout"]
            .map(|k| format!("Events | where tool == 'Bash' and input.{k}"))
    );
    assert_eq!(
        suggest(i, "Events | where input.f^", None),
        [e("input.file_path")]
    );
    assert_eq!(
        suggest(i, "Events | where input.command == 'car^", None),
        [e("input.command == 'cargo test -p core'")]
    );
    assert_eq!(
        suggest(i, "Events | where input['command'] startswith ^", None),
        [e("input['command'] startswith 'cargo test -p core'")]
    );
    assert!(suggest(i, "Events | where text.^", None).is_empty());
    let l = lookup("Events | where input.a['b c'][0].d", 34).unwrap();
    assert!(format!("{l:?}").contains(r#"$.\"a\".\"b c\"[0]"#), "{l:?}");
}

#[test]
fn kaycue_completes_and_explains_the_rest() {
    let labels = |text: &str| -> Vec<String> {
        let s = complete(text, text.len());
        s.items.into_iter().map(|i| i.label).collect()
    };
    assert_eq!(labels(""), ["Events"]);
    assert!(labels(START).contains(&"where".to_string()));
    assert_eq!(labels("Events | where agent_t"), ["agent_type"]);
    assert_eq!(labels("Events | where input.comm"), ["command"]);
    let h = hover("Events | where duration > 1s", 17).unwrap();
    assert_eq!((h.span, h.title.as_str()), (15..23, "duration: timespan"));
    let h = hover("Events | where tool == 'x'", 10).unwrap();
    assert!(!h.text.is_empty());
}

#[test]
fn a_suggestion_brings_what_follows_it_once() {
    let accept = |marked: &str, label: &str| {
        let at = marked.find('^').unwrap();
        let mut text = marked.replace('^', "");
        let s = complete(&text, at);
        let i = s.items.iter().position(|i| i.label == label).unwrap();
        let (range, insert) = s.edit(&text, i).unwrap();
        text.replace_range(range, &insert);
        text
    };
    assert_eq!(accept("Ev^", "Events"), "Events | ");
    assert_eq!(accept("Events | wh^", "where"), "Events | where ");
    assert_eq!(accept("Events | wh^ x", "where"), "Events | where x");
    assert_eq!(
        accept("Events | where too^ == 'x'", "tool"),
        "Events | where tool == 'x'"
    );
    assert_eq!(accept("Events | where ag^", "ago"), "Events | where ago(");
    assert_eq!(
        accept("Events | summarize cou^", "count"),
        "Events | summarize count()"
    );
    assert_eq!(
        accept("Events | summarize ma^(ts)", "max"),
        "Events | summarize max(ts)"
    );
}

#[test]
fn index_suggestions_join_kaycues() {
    let (_dir, mut index) = indexed_session();
    let mut join = |text: &str| -> Vec<String> {
        let l = lookup(text, text.len()).unwrap();
        let found = search(&mut index).suggest(&l, None).unwrap();
        let all = complete(text, text.len()).with_index(found, l.is_value());
        all.items.into_iter().map(|i| i.label).collect()
    };
    let values = join("Events | where tool == ");
    assert_eq!(values[..2], ["Bash", "Write"]);
    assert!(values.contains(&"target".to_string()));
    assert_eq!(join("Events | where tool == 'B"), ["Bash"]);
    let keys = join("Events | where input.");
    assert_eq!(keys.iter().filter(|k| *k == "command").count(), 1);
    assert_eq!(keys[0], "command");
    assert!(keys.contains(&"timeout".to_string()));
}
