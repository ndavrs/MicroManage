//! The silent tools for one agent's lifetime: its context step by step, one
//! item of it, and the messages between an agent and its subagent.
//!
//! Steps and items count from 1 in the tools, as steps do on the page.

use std::ops::Range;

use micromanage_core::breakdown::breakdown;
use micromanage_core::context::NotRecorded;
use micromanage_core::detect::FlagKind;
use micromanage_core::findings::matched_rule;
use micromanage_core::handoff::{
    Handoff, HandoffView, Where, Which, agent_handoffs, handoffs, load,
};
use micromanage_core::item_text::item_text;
use micromanage_core::lifetime::Reach;
use micromanage_core::lifetime_page::{Kind, LifetimePage, Name, Row, load_page};
use micromanage_core::page_flags::{PageFlag, page_flags};
use micromanage_core::prices::default_table;
use micromanage_core::references::{Outcome, Trace, Written};
use micromanage_core::run::Session;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::data::{Data, Result};
use crate::json::{cut, rule, sources, time};
use crate::read::{call, no_agent, page, text};

#[derive(Debug, Default, Deserialize, JsonSchema)]
pub struct GetContext {
    /// The run's session id.
    pub session: String,
    /// The agent's number in `get_run`. 0 is the top-level agent.
    #[serde(default)]
    pub agent: usize,
    /// List what was in the context at this step, counted from 1. Without it,
    /// the result has the agent's steps, flags and messages.
    pub step: Option<usize>,
    /// How many steps or items to return, 100 unless given, at most 500.
    pub limit: Option<usize>,
    /// How many to skip.
    #[serde(default)]
    pub offset: usize,
}

#[derive(Debug, Default, Deserialize, JsonSchema)]
pub struct GetItem {
    /// The run's session id.
    pub session: String,
    /// The agent whose context holds the item.
    #[serde(default)]
    pub agent: usize,
    /// The item's number from `get_context`. Give this or `call`.
    pub item: Option<usize>,
    /// The `id` of a tool call, for the item with its result.
    pub call: Option<String>,
    /// Characters kept of the item's text, 4,000 unless given.
    pub max_chars: Option<usize>,
    /// How many of its values to return, 100 unless given, at most 500.
    pub limit: Option<usize>,
    /// How many of its values to skip.
    #[serde(default)]
    pub offset: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Message {
    /// What the parent told the subagent when it started it.
    Brief,
    /// A later message from the parent.
    FollowUp,
    /// What the subagent reported back.
    Handback,
}

#[derive(Debug, Default, Deserialize, JsonSchema)]
pub struct GetHandoff {
    /// The run's session id.
    pub session: String,
    /// The subagent, by its number in `get_run`. The other side is its parent.
    pub agent: usize,
    /// Which message. Without it, the result lists the subagent's messages.
    pub message: Option<Message>,
    /// Which follow-up or handback, counted from 1. The first unless given.
    pub number: Option<usize>,
    /// Characters kept of the message, 4,000 unless given.
    pub max_chars: Option<usize>,
}

/// One agent's page, as the app's Lifetime page loads it.
struct Life {
    session: Session,
    page: LifetimePage,
    flags: Vec<PageFlag>,
}

fn life(data: &mut Data, session: &str, agent: usize) -> Result<Life> {
    let session = data.session(session)?;
    if agent >= session.agents.len() {
        return Err(no_agent(&session, agent));
    }
    let run = breakdown(&session, &default_table()).ok_or("This run has no lines with a time.")?;
    let page = load_page(&session, agent).map_err(text)?;
    let flags = page_flags(&session, &run, &page, agent);
    Ok(Life {
        session,
        page,
        flags,
    })
}

/// The number of an agent's steps and context items, and its flags' calls, for
/// the checks before a page is shown.
pub struct Bounds {
    pub steps: usize,
    pub items: usize,
    /// The flagged call, then the earlier one.
    pub flags: Vec<(String, String)>,
}

pub fn bounds(data: &mut Data, session: &str, agent: usize) -> Result<Bounds> {
    let l = life(data, session, agent)?;
    let ids = |f: &PageFlag| (f.flag.call.id.clone(), f.flag.other_call.id.clone());
    Ok(Bounds {
        steps: l.page.life.steps.len(),
        items: l.page.rows.len(),
        flags: l.flags.iter().map(ids).collect(),
    })
}

fn flag_name(k: FlagKind) -> &'static str {
    match k {
        FlagKind::Rediscovery => "rediscovery",
        FlagKind::SiblingOverlap => "sibling_overlap",
        FlagKind::RepeatedWork => "repeated_work",
    }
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

/// "Referenced" means that the agent wrote the value again later. An agent can
/// use something without quoting it, so none seen does not mean unused.
fn outcome(t: &Trace) -> Value {
    let (name, last) = match t.outcome() {
        Outcome::NothingNew => ("nothing_new_to_trace", None),
        Outcome::NoReference => ("no_visible_reference", None),
        Outcome::NotKnown => ("not_known", None),
        Outcome::Referenced { last } => ("referenced", Some(last + 1)),
    };
    json!({
        "outcome": name,
        "last_reference_at_step": last,
        "new_values": t.values.len(),
        "values_referenced": t.referenced(),
    })
}

fn item(p: &LifetimePage, row: usize) -> Value {
    let r = &p.rows[row];
    json!({
        "item": row + 1,
        "kind": kind_name(r.kind),
        "name": item_name(&r.name),
        "chars": r.chars,
        "arrived_at_step": r.first + 1,
        "references": p.trace(row).map(outcome),
        "sources": sources(&r.sources),
    })
}

fn step_range(r: &Range<usize>) -> String {
    match r.end - r.start {
        1 => r.end.to_string(),
        _ => format!("{}-{}", r.start + 1, r.end),
    }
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
        "cache_reached_end_of_step": match s.cache.reach {
            Reach::Through { step, .. } => Some(step + 1),
            _ => None,
        },
        "cache_cut_short": s.cache.cut,
        "system_prompt_or_tools_changed": s.cache.shape_changed,
        "after_compaction": !s.compactions.is_empty(),
        "output_tokens": s.usage.value.output,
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

fn flag(l: &Life, n: usize, f: &PageFlag) -> Value {
    let side = |(agent, c): &(usize, micromanage_core::breakdown::Call)| {
        let mut v = call(c);
        v["agent"] = (*agent).into();
        v
    };
    json!({
        "flag": n + 1,
        "kind": flag_name(f.flag.kind),
        "why": rule(matched_rule(&f.flag, &l.session)),
        "step": f.step + 1,
        "earlier_call": side(&f.calls[0]),
        "flagged_call": side(&f.calls[1]),
    })
}

fn message(h: &Handoff) -> Value {
    let (name, n) = match h.which {
        Which::Brief => ("brief", 0),
        Which::FollowUp(n) => ("follow_up", n),
        Which::Handback(n) => ("handback", n),
    };
    json!({
        "message": name,
        "number": n + 1,
        "subagent": h.child,
        "from_agent": h.sender,
        "to_agent": h.receiver,
        "sent_at_step": h.sent.map(|s| s + 1),
        "arrived": time(h.arrived_ts),
        "receivers_next_step": h.arrived.map(|s| s + 1),
        "file": &*h.at.file,
        "line": h.at.line,
    })
}

pub fn context(data: &mut Data, a: GetContext) -> Result<Value> {
    let l = life(data, &a.session, a.agent)?;
    let p = &l.page;
    let total = p.life.steps.len();
    let Some(n) = a.step else {
        let steps = page((0..total).collect(), a.offset, a.limit, 100);
        let peak = p.peak.as_ref().and_then(|peak| {
            let at = (p.life.steps.iter())
                .position(|s| s.context.as_ref().is_ok_and(|c| c.chars == *peak))?;
            Some(json!({ "step": at + 1, "context_chars": peak.value }))
        });
        let numbers = |steps: &[usize]| steps.iter().map(|s| s + 1).collect::<Vec<_>>();
        let flags = l.flags.iter().enumerate();
        return Ok(json!({
            "session": a.session,
            "agent": a.agent,
            "steps_total": total,
            "peak": peak,
            "cache_cut_short_at_steps": numbers(&p.cuts),
            "compacted_before_steps": numbers(&p.compactions),
            "started_by": p.spawned_at.as_ref()
                .map(|s| json!({ "agent": s.agent, "step": s.step + 1 })),
            "unfinished_at_line": p.unfinished.as_ref().map(|u| u.last.line),
            "flags": flags.map(|(i, f)| flag(&l, i, f)).collect::<Vec<_>>(),
            "messages": agent_handoffs(&l.session, a.agent).iter().map(message)
                .collect::<Vec<_>>(),
            "steps": steps.into_iter().map(|i| step(p, i)).collect::<Vec<_>>(),
        }));
    };
    let i = n
        .checked_sub(1)
        .filter(|i| *i < total)
        .ok_or_else(|| no_step(total))?;
    let context = p.life.steps[i].context.as_ref().map_err(not_recorded)?;
    let mut rows = context.items.clone();
    // Stable, so equal sizes keep their order in the prompt.
    rows.sort_by_key(|&r| std::cmp::Reverse(p.rows[r].chars));
    let items_total = rows.len();
    let items = page(rows, a.offset, a.limit, 100).into_iter().map(|r| {
        let mut v = item(p, r);
        v["no_later_reference_seen"] = p.rows[r].is_pale(i).into();
        v
    });
    let kinds = p.kinds_at(i).unwrap_or_default().into_iter().map(|k| {
        json!({
            // The page counts tool definitions as part of the system prompt.
            "kind": match k.kind {
                Kind::System => "system_prompt_and_tools",
                k => kind_name(k),
            },
            "items": k.items.value,
            "chars": k.chars.value,
            "chars_with_no_later_reference_seen": k.pale.value,
        })
    });
    let facts = &p.steps[i];
    let mut out = step(p, i);
    out["session"] = a.session.into();
    out["agent"] = a.agent.into();
    out["by_kind"] = kinds.collect();
    out["new_items"] = (facts.new.iter().flatten()).map(|r| r + 1).collect();
    out["left_here"] = (facts.left.as_ref())
        .map(|x| json!({ "items": x.items, "chars": x.chars.value }))
        .into();
    out["calls"] = facts.calls.iter().map(call).collect();
    out["items_total"] = items_total.into();
    out["order"] = "largest first".into();
    out["items"] = items.collect();
    Ok(out)
}

pub fn no_step(total: usize) -> String {
    format!("The agent has the steps 1 to {total}.")
}

pub fn get_item(data: &mut Data, a: GetItem) -> Result<Value> {
    let l = life(data, &a.session, a.agent)?;
    let p = &l.page;
    let row = match (a.item, &a.call) {
        (Some(n), None) => n
            .checked_sub(1)
            .filter(|r| *r < p.rows.len())
            .ok_or_else(|| no_item(p.rows.len()))?,
        (None, Some(id)) => p
            .row_of_call(&l.session.agents[a.agent].transcript, id)
            .ok_or_else(|| format!("The agent's context has no result of the call {id}."))?,
        _ => return Err("Give either an item or a call.".into()),
    };
    let r: &Row = &p.rows[row];
    let shown = item_text(p, row).map_err(text)?;
    let max = a.max_chars.unwrap_or(4000);
    let whole = shown.as_ref().map(|t| {
        let lines: Vec<&str> = t.lines.iter().map(|l| l.text.as_str()).collect();
        cut(&lines.join("\n"), max)
    });
    let mut out = item(p, row);
    out["session"] = a.session.into();
    out["agent"] = a.agent.into();
    out["in_context_at_steps"] = r
        .spans
        .iter()
        .filter(|s| s.recorded)
        .map(|s| step_range(&s.steps))
        .collect();
    out["is_json"] = shown.as_ref().map(|t| t.json).into();
    // Null when it is not one text, such as an image or the agent's own output.
    // Its transcript lines are in `sources`.
    out["text"] = whole.into();
    if let Some(t) = p.trace(row) {
        let values = page(t.values.iter().collect(), a.offset, a.limit, 100);
        out["values"] = (values.into_iter())
            .map(|v| {
                let later = v.matches.iter().map(|m| {
                    let by = match m.written {
                        Written::Text => json!("text"),
                        Written::Call(i) => {
                            let u = &p.life.steps[m.step].tool_uses[i];
                            json!({ "tool": u.name, "id": u.id })
                        }
                    };
                    json!({
                        "step": m.step + 1, "in": by, "file": &*m.at.file, "line": m.at.line,
                    })
                });
                json!({ "value": cut(&v.text, 300), "written_again": later.collect::<Vec<_>>() })
            })
            .collect();
    }
    Ok(out)
}

pub fn no_item(total: usize) -> String {
    format!("The agent has the items 1 to {total}. See get_context with a step.")
}

/// The message asked for. The first one when `number` is missing.
pub fn pick(
    session: &Session,
    agent: usize,
    which: Message,
    number: Option<usize>,
) -> Result<Handoff> {
    if agent >= session.agents.len() {
        return Err(no_agent(session, agent));
    }
    let n = number.unwrap_or(1);
    let wanted = n.checked_sub(1).map(|n| match which {
        Message::Brief => Which::Brief,
        Message::FollowUp => Which::FollowUp(n),
        Message::Handback => Which::Handback(n),
    });
    let mut all = handoffs(session, agent).into_iter();
    all.find(|h| Some(h.which) == wanted && (which != Message::Brief || n == 1))
        .ok_or_else(|| {
            "The subagent has no such message. Call get_handoff without a message to list them."
                .into()
        })
}

fn place(w: &Where) -> Value {
    match w {
        Where::Call { step } => json!({ "in_the_call_at_step": step + 1 }),
        Where::Line(n) => json!({ "line_of_item": n }),
        Where::Field(f) => json!({ "field_of_item": f }),
        Where::Item => json!("in the item"),
    }
}

fn handoff(v: &HandoffView, max: usize) -> Value {
    let shared: Vec<Value> = (v.shared.iter())
        .map(|s| {
            let newest = s
                .holders
                .iter()
                .take(micromanage_core::handoff::LINKED_HOLDERS);
            let held = newest.map(|h| {
                json!({
                    "item": h.row + 1,
                    "name": item_name(&v.sender.rows[h.row].name),
                    "where": place(&h.place),
                })
            });
            json!({
                "value": cut(&s.value, 300),
                "lines_of_message": s.lines,
                "sender_items_with_it": s.holders.len(),
                "newest_of_them": held.collect::<Vec<_>>(),
                "receiver_used_it_at_steps": s.used.iter().map(|s| s + 1).collect::<Vec<_>>(),
            })
        })
        .collect();
    let again: Vec<Value> = (v.again.iter())
        .map(|a| {
            json!({
                "tool": a.key.tool,
                "target": cut(&a.key.target, 500),
                "sender_did_it_at_step": a.sender_step + 1,
                "times_before_sending": a.times.value,
                "receiver_did_it_at_step": a.receiver_step + 1,
                "chars_read_again": a.chars.value,
                "flag": a.flag.map(flag_name),
                "sources": sources(&a.sources),
            })
        })
        .collect();
    let mut out = message(&v.handoff);
    out["text"] = cut(&v.text, max).into();
    out["chars"] = v.chars.value.into();
    out["items_in_senders_context"] = v.context.as_ref().map(Vec::len).into();
    out["values_passed_on_and_used"] = v.passed_count().into();
    out["shared_values"] = shared.into();
    out["found_again"] = again.into();
    out["chars_read_again"] = v.again_chars().value.into();
    out
}

pub fn get_handoff(data: &mut Data, a: GetHandoff) -> Result<Value> {
    let session = data.session(&a.session)?;
    let Some(which) = a.message else {
        if a.agent >= session.agents.len() {
            return Err(no_agent(&session, a.agent));
        }
        let all: Vec<Value> = handoffs(&session, a.agent).iter().map(message).collect();
        return Ok(json!({ "messages": all }));
    };
    let h = pick(&session, a.agent, which, a.number)?;
    let v = load(&session, &h).map_err(text)?;
    Ok(handoff(&v, a.max_chars.unwrap_or(4000)))
}
