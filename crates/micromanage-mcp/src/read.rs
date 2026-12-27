//! The silent tools. Each one reads the server's own index and returns core's
//! numbers. Nothing here can change what the app's window shows.

use std::sync::Arc;
use std::time::Duration;

use micromanage_core::breakdown::{Call, Lane, breakdown};
use micromanage_core::context::NotRecorded;
use micromanage_core::history::{self, Metric, RunRow};
use micromanage_core::lifetime_page::{Kind, LifetimePage, Name, Row, load_page};
use micromanage_core::prices::default_table;
use micromanage_core::run::Session;
use micromanage_core::search::{Query, ScalarType};
use micromanage_core::source::read_lines;
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::data::{Data, Result};
use crate::json::{cell, cut, estimate, finding, sources, split, time, tokens, version};

/// The time one search has, as in the app.
const SEARCH_LIMIT: Duration = Duration::from_secs(30);
/// The most rows or lines one call returns.
const MOST: usize = 500;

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
pub struct AgentHistory {
    /// The agent group. Leave it out to list the groups.
    pub group: Option<String>,
    /// A project's `id` from `status`.
    pub project: Option<String>,
    /// How many runs to return, 20 unless given, at most 500.
    pub limit: Option<usize>,
    /// How many runs to skip.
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

#[derive(Debug, Default, Deserialize, JsonSchema)]
pub struct GetContext {
    /// The run's session id.
    pub session: String,
    /// The agent's number in `get_run`. 0 is the top-level agent.
    #[serde(default)]
    pub agent: usize,
    /// List what was in the context at this step, counted from 1. Without it,
    /// the result lists the steps.
    pub step: Option<usize>,
    /// How many steps or items to return, 100 unless given, at most 500.
    pub limit: Option<usize>,
    /// How many to skip.
    #[serde(default)]
    pub offset: usize,
}

fn page<T>(all: Vec<T>, offset: usize, limit: Option<usize>, default: usize) -> Vec<T> {
    let limit = limit.unwrap_or(default).min(MOST);
    all.into_iter().skip(offset).take(limit).collect()
}

fn text(e: impl std::fmt::Display) -> String {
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

fn call(c: &Call) -> Value {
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
            let mut v = finding(f);
            v["agent"] = m.index.into();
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
        "agents": b.lanes.iter().map(|l| lane(l, a.sources)).collect::<Vec<_>>(),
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
            let mut v = finding(&r.finding);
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

fn stats(rows: &[&RunRow], m: Metric) -> Value {
    let values: Vec<f64> = rows.iter().map(|r| r.metric(m)).collect();
    history::stats(&values).map_or(
        Value::Null,
        |s| json!({ "runs": s.n, "median": s.median, "p90": s.p90, "min": s.min, "max": s.max }),
    )
}

pub fn agent_history(data: &mut Data, a: AgentHistory) -> Result<Value> {
    known_project(data, a.project.as_deref())?;
    let snap = data.snapshot()?;
    let scoped: Vec<RunRow> = snap
        .history
        .iter()
        .filter(|r| a.project.as_ref().is_none_or(|p| r.project == *p))
        .cloned()
        .collect();
    let Some(group) = a.group else {
        let groups: Vec<Value> = history::keys(&scoped)
            .into_iter()
            .map(|(name, runs)| json!({ "group": name, "runs": runs }))
            .collect();
        return Ok(json!({ "groups": groups }));
    };
    let mut rows: Vec<&RunRow> = history::group_rows(&scoped, Some(&group))
        .map(|(_, r)| r)
        .collect();
    if rows.is_empty() {
        return Err(format!(
            "No run is in the group {group}. Call agent_history without a group to list them."
        ));
    }
    rows.sort_by(|x, y| (y.start, &x.session_id, x.agent).cmp(&(x.start, &y.session_id, y.agent)));
    let summary = json!({
        "wall_ms": stats(&rows, Metric::WallMs),
        "total_tokens": stats(&rows, Metric::TotalTokens),
        "output_tokens": stats(&rows, Metric::OutputTokens),
        "tool_calls": stats(&rows, Metric::ToolCalls),
    });
    let total = rows.len();
    let runs: Vec<Value> = page(rows, a.offset, a.limit, 20)
        .into_iter()
        .map(|r| {
            json!({
                "session": r.session_id,
                "agent": r.agent,
                "agent_type": r.agent_type,
                "project": r.project,
                "file": r.file,
                "start": time(r.start),
                "time": split(&r.split),
                "tokens": tokens(&r.tokens),
                "tool_calls": r.tool_counts,
                "model": r.model,
                "brief_chars": r.brief_chars,
                "definition_version": version(&r.version),
                "claude_md_version": version(&r.claude_md),
                "claude_code": r.claude_code,
            })
        })
        .collect();
    Ok(json!({
        "group": group,
        "total": total,
        "order": "newest first",
        "summary": summary,
        "runs": runs,
    }))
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
    let search = data
        .index()?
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

fn kind_name(k: Kind) -> &'static str {
    match k {
        Kind::System => "system_prompt",
        Kind::Tools => "tool_definitions",
        Kind::Message => "message",
        Kind::Output => "agent_output",
        Kind::Result => "tool_result",
        Kind::Started => "subagent_started",
        Kind::Handback => "handback",
        Kind::Note => "note",
    }
}

fn item_name(n: &Name) -> Value {
    match n {
        Name::System => json!("system prompt"),
        Name::Tools => json!("tool definitions"),
        Name::Call { tool, target } => json!({ "tool": tool, "target": cut(target, 300) }),
        Name::Brief { from } => json!({ "brief_from_agent": from }),
        Name::FollowUp { from } => json!({ "message_from_agent": from }),
        Name::Handback { from } => json!({ "handback_from_agent": from }),
        Name::Started { agent } => json!({ "started_agent": agent }),
        Name::User => json!("user message"),
        Name::Output { step } => json!({ "output_of_step": step.map(|s| s + 1) }),
        Name::Text(s) => json!(cut(s, 300)),
    }
}

fn item(r: &Row, step: usize) -> Value {
    json!({
        "kind": kind_name(r.kind),
        "name": item_name(&r.name),
        "chars": r.chars,
        "arrived_at_step": r.first + 1,
        "referenced_at_steps": r.marks.iter().map(|s| s + 1).collect::<Vec<_>>(),
        "no_later_reference_seen": r.is_pale(step),
        "sources": sources(&r.sources),
    })
}

fn step(p: &LifetimePage, i: usize) -> Value {
    let s = &p.life.steps[i];
    json!({
        "step": i + 1,
        "start": time(s.start.ts),
        "model": s.model,
        "context_chars": s.context.as_ref().ok().map(|c| c.chars.value),
        "prompt_tokens": s.cache.prompt,
        "cache_read_tokens": s.cache.read,
        "cache_cut_short": s.cache.cut,
        "after_compaction": !s.compactions.is_empty(),
        "calls": s.tool_uses.iter().map(|u| json!({ "id": u.id, "tool": u.name }))
            .collect::<Vec<_>>(),
        "sources": sources(&s.usage.sources),
    })
}

fn not_recorded(why: &NotRecorded) -> String {
    let why = match why {
        NotRecorded::NoReference => {
            "its response names no request, as in Claude Code versions before 2.1.317".to_string()
        }
        NotRecorded::NoRequest => "a request it builds on is missing".to_string(),
        NotRecorded::NoMessage { .. } => "a message it refers to is missing".to_string(),
        NotRecorded::NoShape => "its system prompt and tools are missing".to_string(),
        NotRecorded::UnknownFormat { line, reason } => {
            format!("line {} has an unknown format: {reason}", line.line)
        }
    };
    format!("The transcript does not record the context of this step: {why}.")
}

pub fn context(data: &mut Data, a: GetContext) -> Result<Value> {
    let session = data.session(&a.session)?;
    if a.agent >= session.agents.len() {
        return Err(no_agent(&session, a.agent));
    }
    let p = load_page(&session, a.agent).map_err(text)?;
    let total = p.life.steps.len();
    let Some(n) = a.step else {
        let steps = page((0..total).collect(), a.offset, a.limit, 100);
        return Ok(json!({
            "session": a.session,
            "agent": a.agent,
            "steps_total": total,
            "peak_context_chars": p.peak.as_ref().map(|c| c.value),
            "steps": steps.into_iter().map(|i| step(&p, i)).collect::<Vec<_>>(),
        }));
    };
    let i = n
        .checked_sub(1)
        .filter(|i| *i < total)
        .ok_or_else(|| format!("The agent has the steps 1 to {total}."))?;
    let context = p.life.steps[i].context.as_ref().map_err(not_recorded)?;
    let mut items: Vec<&Row> = context.items.iter().map(|&i| &p.rows[i]).collect();
    // Stable, so equal sizes keep their order in the prompt.
    items.sort_by_key(|r| std::cmp::Reverse(r.chars));
    let items_total = items.len();
    let items = page(items, a.offset, a.limit, 100);
    let mut out = step(&p, i);
    out["session"] = a.session.into();
    out["agent"] = a.agent.into();
    out["items_total"] = items_total.into();
    out["order"] = "largest first".into();
    out["items"] = items.into_iter().map(|r| item(r, i)).collect();
    Ok(out)
}
