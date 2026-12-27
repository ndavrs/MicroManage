//! The silent tools for one agent group across its runs: its history, why some
//! runs differ, two versions of its definition, and its tool outputs.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::time::Duration;

use micromanage_core::deltas::{AttrValue, event_deltas};
use micromanage_core::history::{self, CLAUDE_MD, Metric, RunRow};
use micromanage_core::index::StoredOutput;
use micromanage_core::tool_rollup::{Share, ToolRow, covered, progress, rollup};
use micromanage_core::version::{DefVersion, definition_diff};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::data::{Data, Result, Snapshot};
use crate::json::{cut, split, time, tokens, version};
use crate::read::{MOST, known_project, page, text};

/// How long a call waits for tool outputs to be summarised.
const SUMMARISING: Duration = Duration::from_secs(20);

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

/// One agent's part of a run.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
pub struct AgentRun {
    /// The run's session id.
    pub session: String,
    /// The agent's number in the run, 0 for the top-level agent.
    #[serde(default)]
    pub agent: usize,
}

#[derive(Debug, Default, Deserialize, JsonSchema)]
pub struct ExplainDifference {
    /// The agent group that the runs are in.
    pub group: String,
    /// A project's `id` from `status`.
    pub project: Option<String>,
    /// The runs to explain, such as the slow ones, from `agent_history`.
    pub runs: Vec<AgentRun>,
    /// How many attribute values to return, 20 unless given, at most 500.
    pub limit: Option<usize>,
}

#[derive(Debug, Default, Deserialize, JsonSchema)]
pub struct CompareVersions {
    /// A project's `id` from `status`.
    pub project: String,
    /// The agent group.
    pub group: String,
    /// The definition file, such as `.claude/agents/code-reviewer.md` or
    /// `CLAUDE.md`. The group's own definition unless given.
    pub file: Option<String>,
    /// The commit of the earlier version, or its first characters. The last
    /// two versions are compared unless both are given.
    pub before: Option<String>,
    /// The commit of the later version, or its first characters.
    pub after: Option<String>,
}

#[derive(Debug, Default, Deserialize, JsonSchema)]
pub struct ToolOutputs {
    /// The agent group. Every agent unless given.
    pub group: Option<String>,
    /// A project's `id` from `status`.
    pub project: Option<String>,
    /// Also list this tool's fields, weeks and outputs. The full tool name.
    pub tool: Option<String>,
    /// How many outputs and fields to return, 20 unless given, at most 500.
    pub limit: Option<usize>,
    /// How many to skip.
    #[serde(default)]
    pub offset: usize,
}

fn stats(rows: &[&RunRow], m: Metric) -> Value {
    let values: Vec<f64> = rows.iter().map(|r| r.metric(m)).collect();
    history::stats(&values).map_or(
        Value::Null,
        |s| json!({ "runs": s.n, "median": s.median, "p90": s.p90, "min": s.min, "max": s.max }),
    )
}

fn weekly(rows: &[&RunRow], m: Metric) -> Value {
    let points = history::weekly_trend(rows, m).into_iter().map(|w| {
        json!({
            "week_from": time(w.week_start),
            "runs": w.stats.n,
            "median": w.stats.median,
            "p90": w.stats.p90,
        })
    });
    points.collect()
}

/// The group's runs, or a message when it has none.
fn rows_of<'a>(snap: &'a Snapshot, project: Option<&str>, group: &str) -> Result<Vec<&'a RunRow>> {
    let rows: Vec<&RunRow> = (snap.history.iter())
        .filter(|r| r.group == group && project.is_none_or(|p| r.project == p))
        .collect();
    match rows.is_empty() {
        true => Err(format!(
            "No run is in the group {group}. Call agent_history without a group to list them."
        )),
        false => Ok(rows),
    }
}

pub fn agent_history(data: &mut Data, a: AgentHistory) -> Result<Value> {
    known_project(data, a.project.as_deref())?;
    let snap = data.snapshot()?;
    let Some(group) = a.group else {
        let scoped: Vec<RunRow> = (snap.history.iter())
            .filter(|r| a.project.as_ref().is_none_or(|p| r.project == *p))
            .cloned()
            .collect();
        let groups: Vec<Value> = history::keys(&scoped)
            .into_iter()
            .map(|(name, runs)| json!({ "group": name, "runs": runs }))
            .collect();
        return Ok(json!({ "groups": groups }));
    };
    let mut rows = rows_of(&snap, a.project.as_deref(), &group)?;
    rows.sort_by(|x, y| (y.start, &x.session_id, x.agent).cmp(&(x.start, &y.session_id, y.agent)));
    let summary = json!({
        "wall_ms": stats(&rows, Metric::WallMs),
        "total_tokens": stats(&rows, Metric::TotalTokens),
        "output_tokens": stats(&rows, Metric::OutputTokens),
        "tool_calls": stats(&rows, Metric::ToolCalls),
    });
    let total = rows.len();
    let runs: Vec<Value> = page(rows.clone(), a.offset, a.limit, 20)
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
        "weekly_wall_ms": weekly(&rows, Metric::WallMs),
        "weekly_total_tokens": weekly(&rows, Metric::TotalTokens),
        "runs": runs,
    }))
}

/// The runs asked for, which must all be in `rows`.
pub fn check_runs(rows: &[&RunRow], wanted: &[AgentRun]) -> Result<HashSet<(String, usize)>> {
    if wanted.is_empty() {
        return Err("Give at least one run.".into());
    }
    for w in wanted {
        let known = (rows.iter()).any(|r| r.session_id == w.session && r.agent == w.agent);
        if !known {
            return Err(format!(
                "Agent {} of run {} is not in this group.",
                w.agent, w.session
            ));
        }
    }
    Ok(wanted
        .iter()
        .map(|w| (w.session.clone(), w.agent))
        .collect())
}

/// Checks the runs of a group, with the messages of the silent tools.
pub fn check_group(
    data: &mut Data,
    project: Option<&str>,
    group: &str,
    runs: &[AgentRun],
) -> Result<()> {
    known_project(data, project)?;
    let snap = data.snapshot()?;
    let rows = rows_of(&snap, project, group)?;
    if !runs.is_empty() {
        check_runs(&rows, runs)?;
    }
    Ok(())
}

pub fn explain_difference(data: &mut Data, a: ExplainDifference) -> Result<Value> {
    known_project(data, a.project.as_deref())?;
    let snap = data.snapshot()?;
    let rows = rows_of(&snap, a.project.as_deref(), &a.group)?;
    let selected = check_runs(&rows, &a.runs)?;
    if selected.len() == rows.len() {
        return Err("These are all the runs of the group, so there is no rest to compare.".into());
    }
    let (deltas, cuts) = event_deltas(&rows, &selected);
    let total = deltas.len();
    let deltas: Vec<Value> = page(deltas, 0, a.limit, 20)
        .into_iter()
        .map(|d| {
            let value = match &d.value {
                AttrValue::Text(t) => json!(t),
                AttrValue::Bucket { index, low, high } => {
                    json!({ "quarter": index + 1, "low": low, "high": high })
                }
            };
            json!({
                "attribute": d.attribute,
                "value": value,
                "selected_with_it": d.selected,
                "selected_share": d.selected_share(),
                "rest_with_it": d.rest,
                "rest_share": d.rest_share(),
            })
        })
        .collect();
    let cuts: BTreeMap<String, [f64; 3]> =
        cuts.into_iter().map(|q| (q.attribute, q.cuts)).collect();
    Ok(json!({
        "selected_runs": selected.len(),
        "other_runs": rows.len() - selected.len(),
        "order": "largest gap between the two shares first",
        "note": "These are counts. A gap does not prove a cause.",
        "total": total,
        "differences": deltas,
        "quartile_cuts": cuts,
    }))
}

/// Two versions of a definition file, chosen from those that the group ran.
pub struct Versions {
    pub file: String,
    /// By commit time, each with its number of runs.
    pub commits: Vec<(i64, String, usize)>,
    /// `None` when the group ran fewer than two known versions.
    pub pair: Option<[String; 2]>,
}

fn versions(rows: &[&RunRow], a: &CompareVersions) -> Result<Versions> {
    let mut files: Vec<String> = rows.iter().map(|r| r.definition()).collect();
    files.push(CLAUDE_MD.into());
    files.sort();
    files.dedup();
    let file = match &a.file {
        Some(f) if files.contains(f) => f.clone(),
        Some(f) => {
            return Err(format!(
                "The group does not use {f}. Its files are {}.",
                files.join(", ")
            ));
        }
        None => {
            let own: Vec<&String> = files.iter().filter(|f| *f != CLAUDE_MD).collect();
            match own[..] {
                [] => CLAUDE_MD.into(),
                [one] => one.clone(),
                _ => return Err(format!("Give one of the files {}.", files.join(", "))),
            }
        }
    };
    let mut commits: BTreeMap<(i64, &str), usize> = BTreeMap::new();
    for v in rows.iter().filter_map(|r| r.version_of(&file)) {
        if let DefVersion::Commit { hash, time } = v {
            *commits.entry((*time, hash)).or_default() += 1;
        }
    }
    let commits: Vec<(i64, String, usize)> = (commits.into_iter())
        .map(|((time, hash), n)| (time, hash.to_string(), n))
        .collect();
    let named = |start: &str| {
        let mut found = commits.iter().filter(|(_, h, _)| h.starts_with(start));
        match (found.next(), found.next()) {
            (Some((_, h, _)), None) if !start.is_empty() => Ok(h.clone()),
            _ => Err(format!("{start} is not one version that the group ran.")),
        }
    };
    let pair = match (&a.before, &a.after) {
        (Some(b), Some(c)) => {
            let pair = [named(b)?, named(c)?];
            if pair[0] == pair[1] {
                return Err("Give two different versions.".into());
            }
            Some(pair)
        }
        (None, None) => match &commits[..] {
            [.., b, c] => Some([b.1.clone(), c.1.clone()]),
            _ => None,
        },
        _ => return Err("Give both versions, or none.".into()),
    };
    Ok(Versions {
        file,
        commits,
        pair,
    })
}

pub fn check_versions(data: &mut Data, a: &CompareVersions) -> Result<Versions> {
    known_project(data, Some(&a.project))?;
    let snap = data.snapshot()?;
    versions(&rows_of(&snap, Some(&a.project), &a.group)?, a)
}

pub fn compare_versions(data: &mut Data, a: CompareVersions) -> Result<Value> {
    known_project(data, Some(&a.project))?;
    let snap = data.snapshot()?;
    let rows = rows_of(&snap, Some(&a.project), &a.group)?;
    let v = versions(&rows, &a)?;
    let unknown = (rows.iter())
        .filter(|r| r.version_of(&v.file).is_some_and(|v| v.hash().is_none()))
        .count();
    let commits: Vec<Value> = (v.commits.iter())
        .map(|(at, hash, n)| json!({ "commit": hash, "time": time(*at), "runs": n }))
        .collect();
    let mut out = json!({
        "file": v.file,
        "versions": commits,
        "runs_of_unknown_version": unknown,
        "note": "Versions are matched by commit time. The numbers are not a verdict.",
    });
    let Some([before, after]) = v.pair else {
        return Ok(out);
    };
    let side = |hash: &str| -> Vec<&RunRow> {
        let of = |r: &&RunRow| r.version_of(&v.file).and_then(DefVersion::hash) == Some(hash);
        rows.iter().copied().filter(of).collect()
    };
    let sides = [side(&before), side(&after)];
    let both = |m: Metric| json!({ "before": stats(&sides[0], m), "after": stats(&sides[1], m) });
    out["before"] = before.clone().into();
    out["after"] = after.clone().into();
    out["wall_ms"] = both(Metric::WallMs);
    out["total_tokens"] = both(Metric::TotalTokens);
    out["output_tokens"] = both(Metric::OutputTokens);
    out["tool_calls"] = both(Metric::ToolCalls);
    // Null when the repository is gone or no longer has the commits.
    out["diff"] = (sides.iter().flatten())
        .find_map(|r| r.cwd.as_deref())
        .and_then(|dir| definition_diff(dir, &v.file, &before, &after))
        .map(|d| cut(&d, 20_000))
        .into();
    Ok(out)
}

fn share(s: Share) -> Value {
    match s {
        Share::Known(s) => json!(s),
        Share::NothingNew => json!("nothing new to trace"),
        Share::NotKnown => json!("not known"),
    }
}

fn tool(r: &ToolRow) -> Value {
    json!({
        "tool": r.tool,
        "outputs": r.outputs.len(),
        "chars": r.chars,
        "median_chars": r.median_chars,
        "largest_chars": r.largest_chars,
        "new_values": r.new_values,
        "values_referenced": r.referenced,
        "referenced_share": share(r.share()),
        "outcomes": {
            "referenced": r.outcomes.referenced,
            "no_visible_reference": r.outcomes.no_reference,
            "nothing_new_to_trace": r.outcomes.nothing_new,
            "not_known": r.outcomes.not_known,
        },
    })
}

pub fn tool_outputs(data: &mut Data, a: ToolOutputs) -> Result<Value> {
    known_project(data, a.project.as_deref())?;
    let snap = data.snapshot()?;
    let runs: Vec<&RunRow> = match &a.group {
        Some(g) => rows_of(&snap, a.project.as_deref(), g)?,
        None => (snap.history.iter())
            .filter(|r| a.project.as_ref().is_none_or(|p| r.project == *p))
            .collect(),
    };
    data.summarise_outputs(SUMMARISING)?;
    let (all, status) = {
        let index = data.index()?;
        (
            index.tool_outputs().map_err(text)?,
            index.output_status().map_err(text)?,
        )
    };
    let by_file: HashMap<&str, &RunRow> = runs.iter().map(|r| (r.file.as_str(), *r)).collect();
    let r = rollup(&all, |o| by_file.contains_key(o.path.as_str()));
    let (done, total) = covered(&status, &runs);
    let failed: Vec<Value> = (progress(&status, a.project.as_deref()).failed.into_iter())
        .filter(|(path, _)| by_file.contains_key(path.as_str()))
        .map(|(path, why)| json!({ "file": path, "why": why }))
        .collect();
    let mut out = json!({
        "transcripts": total,
        "transcripts_summarised": done,
        "complete": done == total,
        "failed": failed,
        "note": "A value counts as referenced when the agent writes it again later. An agent \
            can use something without quoting it, so this is a hint.",
    });
    let Some(name) = &a.tool else {
        out["all_tools"] = tool(&r.all);
        out["tools"] = r.tools.iter().map(tool).collect();
        return Ok(out);
    };
    let row = (r.tools.iter())
        .find(|t| t.tool.as_ref() == Some(name))
        .ok_or_else(|| format!("No summarised output is from the tool {name}."))?;
    let output = |o: &StoredOutput| {
        let s = &o.summary;
        json!({
            "session": o.session_id,
            "agent": by_file.get(o.path.as_str()).map(|r| r.agent),
            "call": s.tool_use_id,
            "arrived_at_step": s.step + 1,
            "time": time(s.ts),
            "chars": s.chars,
            "new_values": s.new_values,
            "values_referenced": s.referenced,
            "outcome": s.outcome.name(),
            "file": o.path,
            "line": s.line,
        })
    };
    let limit = a.limit.unwrap_or(20).min(MOST);
    out["tool"] = tool(row);
    out["weeks"] = (row.weeks.iter())
        .map(|w| {
            json!({
                "week_from": time(w.start),
                "outputs": w.outputs.len(),
                "referenced_share": w.share(),
            })
        })
        .collect();
    out["fields_total"] = row.fields.len().into();
    out["fields"] = (row.fields.iter().skip(a.offset).take(limit))
        .map(|f| {
            json!({
                "field": f.field,
                "outputs": f.outputs.len(),
                "new_values": f.new_values,
                "values_referenced": f.referenced,
                "referenced_share": f.share(),
            })
        })
        .collect();
    out["outputs_order"] = "newest first".into();
    out["outputs"] = (row.outputs.iter().skip(a.offset).take(limit))
        .map(|&i| output(&all[i]))
        .collect();
    Ok(out)
}
