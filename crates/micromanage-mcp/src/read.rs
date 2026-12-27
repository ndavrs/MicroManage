//! The silent tools for runs, findings, search and transcript lines. Each one reads the server's own index and returns core's
//! numbers. Nothing here can change what the app's window shows.

use std::sync::Arc;
use std::time::Duration;

use micromanage_core::breakdown::{Call, Lane, breakdown};
use micromanage_core::prices::default_table;
use micromanage_core::run::Session;
use micromanage_core::search::{Query, ScalarType};
use micromanage_core::source::read_lines;
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::data::{Data, Result};
use crate::finding::{Found, find, member_id, rollup_id};
use crate::json::{cell, cut, estimate, finding, measures, ratios, sources, split, time, tokens};

/// The time one search has, as in the app.
const SEARCH_LIMIT: Duration = Duration::from_secs(30);
/// The most rows or lines one call returns.
pub const MOST: usize = 500;
/// Matches shown with each finding in a list. `get_finding` gives them all.
const MATCHES: usize = 2;

#[derive(Debug, Default, Deserialize, JsonSchema)]
pub struct Status {
    /// Read changed transcripts now. Otherwise the folder is checked at most
    /// every 30 seconds, so the newest lines of a running chat can be missing.
    #[serde(default)]
    pub refresh: bool,
}

#[derive(Debug, Default, Deserialize, JsonSchema)]
pub struct ListRuns {
    /// A project's `id` from `status`.
    pub project: Option<String>,
    /// How many to return, 20 unless given, at most 500.
    pub limit: Option<usize>,
    /// How many to skip.
    #[serde(default)]
    pub offset: usize,
}

#[derive(Debug, Default, Deserialize, JsonSchema)]
pub struct GetRun {
    /// The run's session id.
    pub session: String,
    /// Also list this agent's turns and tool calls. 0 is the top-level agent;
    /// the others are numbered in the result's `agents`.
    pub agent: Option<usize>,
    /// How many of the agent's calls to return, 100 unless given, at most 500.
    pub limit: Option<usize>,
    /// How many of the agent's calls to skip.
    #[serde(default)]
    pub offset: usize,
    /// Give the transcript lines behind each time and token number.
    #[serde(default)]
    pub sources: bool,
}

#[derive(Debug, Default, Deserialize, JsonSchema)]
pub struct ListFindings {
    /// A project's `id` from `status`.
    pub project: Option<String>,
    /// An agent type in that project. Needs `project`.
    pub agent: Option<String>,
    /// How many to return, 20 unless given, at most 500.
    pub limit: Option<usize>,
    /// How many to skip.
    #[serde(default)]
    pub offset: usize,
}

#[derive(Debug, Default, Deserialize, JsonSchema)]
pub struct GetFinding {
    /// A finding's `id` from `list_findings` or `get_run`.
    pub id: String,
    /// How many matches to return, 50 unless given, at most 500.
    pub limit: Option<usize>,
    /// How many matches to skip.
    #[serde(default)]
    pub offset: usize,
}

#[derive(Debug, Default, Deserialize, JsonSchema)]
pub struct SearchEvents {
    /// KQL over the table `Events`, such as
    /// `Events | where tool == 'Bash' and duration > 30s | sort by duration`.
    pub query: String,
    /// How many rows to return, 50 unless given, at most 500.
    pub limit: Option<usize>,
    /// How many rows to skip.
    #[serde(default)]
    pub offset: usize,
    /// Characters kept of each text value, 500 unless given.
    pub max_chars: Option<usize>,
}

#[derive(Debug, Default, Deserialize, JsonSchema)]
pub struct ReadLines {
    /// A transcript file, as the other tools name it.
    pub file: String,
    /// The first line, counted from 1.
    pub from: u32,
    /// The last line. `from` alone gives one line.
    pub to: Option<u32>,
    /// Characters kept of each line, 4,000 unless given.
    pub max_chars: Option<usize>,
}

pub fn page<T>(all: Vec<T>, offset: usize, limit: Option<usize>, default: usize) -> Vec<T> {
    let limit = limit.unwrap_or(default).min(MOST);
    all.into_iter().skip(offset).take(limit).collect()
}

pub fn text(e: impl std::fmt::Display) -> String {
    e.to_string()
}

pub fn status(data: &mut Data, a: Status) -> Result<Value> {
    if a.refresh {
        data.refresh()?;
    }
    let folder = data.folder()?;
    let files = data.index()?.counts().map_err(text)?.files;
    let snap = data.snapshot()?;
    let mut projects: std::collections::BTreeMap<&str, (&str, usize)> = Default::default();
    for r in &snap.runs {
        let p = projects
            .entry(&r.session.project)
            .or_insert((&r.session.project_name, 0));
        p.1 += 1;
    }
    let projects: Vec<Value> = projects
        .into_iter()
        .map(|(id, (name, runs))| json!({ "id": id, "name": name, "runs": runs }))
        .collect();
    Ok(json!({
        "micromanage": micromanage_core::version(),
        "folder": folder,
        "files": files,
        "runs": snap.runs.len(),
        "unparsed_runs": snap.counts.unparsed,
        "agent_runs_of_unknown_version": snap.counts.unknown_version,
        "projects": projects,
    }))
}

/// Fails for a project id that no run has, so a typo is not an empty answer.
pub fn known_project(data: &mut Data, id: Option<&str>) -> Result<()> {
    let Some(id) = id else { return Ok(()) };
    let snap = data.snapshot()?;
    match snap.runs.iter().any(|r| r.session.project == id) {
        true => Ok(()),
        false => Err(format!("No project has the id {id}. See status.")),
    }
}

pub fn list_runs(data: &mut Data, a: ListRuns) -> Result<Value> {
    known_project(data, a.project.as_deref())?;
    let snap = data.snapshot()?;
    let runs: Vec<_> = snap
        .runs
        .iter()
        .filter(|r| a.project.as_ref().is_none_or(|p| r.session.project == *p))
        .collect();
    let total = runs.len();
    let rows: Vec<Value> = page(runs, a.offset, a.limit, 20)
        .into_iter()
        .map(|r| {
            let s = &r.session;
            let unparsed = s.unparsed.first().map(|u| {
                json!({ "version": s.unparsed_version(), "reason": u.reason, "file": &*u.file, "line": u.line })
            });
            json!({
                "session": s.session_id,
                "project": s.project,
                "project_name": s.project_name,
                "worktree_branch": s.worktree_branch,
                "file": s.file.as_deref(),
                "first_prompt": s.first_prompt.as_ref().map(|p| cut(&p.value, 300)),
                "started": s.started.as_ref().map(|t| time(t.value)),
                "last_line": s.last_line.as_ref().map(|t| time(t.value)),
                "wall_ms": r.split.as_ref().map(|t| t.value.wall_ms),
                "tokens": r.tokens.as_ref().map(|t| t.value.total()),
                "subagents": s.subagents.iter().map(|a| &a.agent_type).collect::<Vec<_>>(),
                "unparsed": unparsed,
            })
        })
        .collect();
    Ok(json!({ "total": total, "order": "newest first", "runs": rows }))
}

pub fn call(c: &Call) -> Value {
    json!({
        "id": c.id,
        "tool": c.name,
        "target": cut(&c.target, 500),
        "start": time(c.start),
        // Without a result there is no duration to report.
        "ms": c.has_result.then(|| c.ms()),
        "is_error": c.is_error,
        "asked_user": c.asked_user,
        "sources": sources(&c.sources),
    })
}

fn lane(l: &Lane, with_sources: bool) -> Value {
    let time_split = micromanage_core::attribution::time_split(&l.bars);
    let mut out = json!({
        "agent": l.agent,
        "agent_type": l.agent_type,
        "number_of_its_type": l.ordinal,
        "parent": l.parent,
        "models": l.models,
        "start": time(l.span.0),
        "end": time(l.span.1),
        "time": split(&time_split.value),
        "tokens": tokens(&l.tokens.value),
        "cost": estimate(&l.estimate),
        "tool_calls": l.tools.iter().map(|t| (t.name.clone(), json!(t.count)))
            .collect::<serde_json::Map<_, _>>(),
        "unfinished": l.unfinished.is_some(),
    });
    if with_sources {
        out["time_sources"] = sources(&time_split.sources);
        out["token_sources"] = sources(&l.tokens.sources);
    }
    out
}

pub fn get_run(data: &mut Data, a: GetRun) -> Result<Value> {
    let session = data.session(&a.session)?;
    let b = breakdown(&session, &default_table()).ok_or("This run has no lines with a time.")?;
    let snap = data.snapshot()?;
    let s = &b.session;
    let findings: Vec<Value> = snap
        .findings
        .ranked(&a.session)
        .into_iter()
        .filter(|(m, _)| a.agent.is_none_or(|i| m.index == i))
        .map(|(m, f)| {
            let mut v = finding(f, 0, MATCHES);
            v["id"] = member_id(m, f).into();
            v["agent"] = m.index.into();
            v
        })
        .collect();
    let agents: Vec<Value> = (b.lanes.iter())
        .map(|l| {
            let mut v = lane(l, a.sources);
            let mut members = snap.findings.members.iter();
            if let Some(m) = members.find(|m| m.session == a.session && m.index == l.agent) {
                v["group"] = m.group.clone().into();
                v["ratios"] = ratios(&snap.findings, m);
                v["measures"] = measures(m);
            }
            v
        })
        .collect();
    let mut out = json!({
        "session": s.session_id,
        "project": s.project,
        "project_name": s.project_name,
        "branch": b.branch,
        "file": s.file.as_deref(),
        "first_prompt": s.first_prompt.as_ref().map(|p| cut(&p.value, 2000)),
        "start": time(b.start),
        "end": time(b.end),
        "time": split(&b.split.value),
        "tokens": tokens(&b.tokens.value),
        "cost": estimate(&b.estimate),
        "tool_calls": b.calls,
        "agents": agents,
        "findings": findings,
    });
    if a.sources {
        out["time_sources"] = sources(&b.split.sources);
        out["token_sources"] = sources(&b.tokens.sources);
    }
    if let Some(i) = a.agent {
        let l = b.lanes.iter().find(|l| l.agent == i);
        let l = l.ok_or_else(|| no_agent(&session, i))?;
        let turns = l.turns.iter().map(|t| {
            let mut v = json!({
                "turn": t.number,
                "start": time(t.start),
                "tools": t.tools,
                "tokens": tokens(&t.tokens.value),
            });
            if a.sources {
                v["token_sources"] = sources(&t.tokens.sources);
            }
            v
        });
        out["selected_agent"] = json!({
            "agent": i,
            "turns": turns.collect::<Vec<_>>(),
            "calls_total": l.calls.len(),
            "calls": page(l.calls.iter().collect(), a.offset, a.limit, 100)
                .into_iter().map(call).collect::<Vec<_>>(),
        });
    }
    Ok(out)
}

pub fn no_agent(session: &Session, agent: usize) -> String {
    format!(
        "The run has no agent {agent}. Its agents are 0 to {}. See get_run.",
        session.agents.len().saturating_sub(1)
    )
}

pub fn list_findings(data: &mut Data, a: ListFindings) -> Result<Value> {
    if a.agent.is_some() && a.project.is_none() {
        return Err("Give the project that the agent type is in.".into());
    }
    known_project(data, a.project.as_deref())?;
    let snap = data.snapshot()?;
    let ranking = snap
        .findings
        .ranking(a.project.as_deref(), a.agent.as_deref());
    let rows: Vec<Value> = page(ranking.iter().collect(), a.offset, a.limit, 20)
        .into_iter()
        .map(|r| {
            let mut v = finding(&r.finding, 0, MATCHES);
            v["id"] = rollup_id(a.project.as_deref(), a.agent.as_deref(), r).into();
            v["group"] = r.group.clone().into();
            v["affected_runs"] = r.affected.into();
            v["runs_of_group"] = r.total.into();
            v
        })
        .collect();
    Ok(json!({
        "total": ranking.len(),
        "order": "cost in time, then modelled cache rewrites by tokens",
        "note": "One call can appear under several kinds, so the costs must not be added up.",
        "findings": rows,
    }))
}

pub fn get_finding(data: &mut Data, a: GetFinding) -> Result<Value> {
    let snap = data.snapshot()?;
    let found = find(&snap.findings, &a.id).ok_or_else(|| no_finding(&a.id))?;
    let mut v = finding(found.finding(), a.offset, a.limit.unwrap_or(50).min(MOST));
    v["id"] = a.id.into();
    v["sources"] = sources(&found.finding().sources);
    match found {
        Found::Rollup(r) => {
            v["group"] = r.group.clone().into();
            v["affected_runs"] = r.affected.into();
            v["runs_of_group"] = r.total.into();
        }
        Found::Member(m, _) => {
            v["session"] = m.session.clone().into();
            v["agent"] = m.index.into();
        }
    }
    Ok(v)
}

pub fn no_finding(id: &str) -> String {
    format!("No finding has the id {id}. Ids change when the findings do. See list_findings.")
}

fn type_name(t: ScalarType) -> &'static str {
    match t {
        ScalarType::Bool => "bool",
        ScalarType::Long => "number",
        ScalarType::Real => "number",
        ScalarType::DateTime => "datetime",
        ScalarType::Timespan => "duration in ms",
        ScalarType::String => "text",
        ScalarType::Dynamic => "JSON text",
        _ => "other",
    }
}

/// Checks a query, with KayCue's messages when it is wrong.
pub fn query(kql: &str) -> Result<Query> {
    Query::new(kql, None).map_err(|errors| {
        let list: Vec<String> = errors.iter().map(|e| format!("- {}", e.message)).collect();
        format!("The query is not valid:\n{}", list.join("\n"))
    })
}

pub fn search(data: &mut Data, a: SearchEvents) -> Result<Value> {
    let q = query(&a.query)?;
    let max = a.max_chars.unwrap_or(500);
    let limit = a.limit.unwrap_or(50).min(MOST);
    let mut index = data.index()?;
    let search = index
        .start_search(Arc::default(), SEARCH_LIMIT)
        .map_err(text)?;
    let total = search.summary(&q).map_err(text)?.rows;
    let rows = search
        .rows(&q, &[], a.offset.saturating_add(limit))
        .map_err(text)?;
    let columns: Vec<Value> = q
        .columns()
        .iter()
        .map(|c| json!({ "name": c.name, "type": type_name(c.ty) }))
        .collect();
    let rows: Vec<Vec<Value>> = rows
        .iter()
        .skip(a.offset)
        .map(|r| r.cells.iter().map(|c| cell(c, max)).collect())
        .collect();
    Ok(json!({ "total": total, "columns": columns, "rows": rows }))
}

/// Fails unless the file is one of the indexed transcripts, so the tools read
/// no other file.
pub fn known_file(data: &mut Data, file: &str) -> Result<()> {
    match data.index()?.has_file(file).map_err(text)? {
        true => Ok(()),
        false => Err(format!("{file} is not an indexed transcript.")),
    }
}

pub fn lines(data: &mut Data, a: ReadLines) -> Result<Value> {
    known_file(data, &a.file)?;
    let all = read_lines(a.file.as_ref()).map_err(text)?;
    let to = a.to.unwrap_or(a.from);
    if a.from == 0 || to < a.from || a.from as usize > all.len() {
        return Err(format!("The file has the lines 1 to {}.", all.len()));
    }
    let max = a.max_chars.unwrap_or(4000);
    let lines: Vec<Value> = all
        .iter()
        .enumerate()
        .take(to as usize)
        .skip(a.from as usize - 1)
        .take(MOST)
        .map(|(i, l)| json!({ "line": i + 1, "text": cut(l, max) }))
        .collect();
    Ok(json!({ "file": a.file, "lines_in_file": all.len(), "lines": lines }))
}
