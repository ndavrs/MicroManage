//! How core's values look in a tool's result.

use micromanage_core::attribution::{TimeSplit, Tokens, WaitKind};
use micromanage_core::findings::{Fact, Finding, Kind, Member, Ratio, Report, Rule};
use micromanage_core::prices::Estimate;
use micromanage_core::search::Cell;
use micromanage_core::source::{Source, SourceRole, Traced, by_file};
use micromanage_core::time::Ts;
use micromanage_core::version::DefVersion;
use serde_json::{Map, Value, json};

pub fn time(ts: Ts) -> Value {
    chrono::DateTime::from_timestamp_millis(ts).map_or(Value::Null, |t| {
        t.to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
            .into()
    })
}

/// Text cut to `max` characters. The cut says how much is missing.
pub fn cut(text: &str, max: usize) -> String {
    match text.char_indices().nth(max) {
        None => text.to_string(),
        Some((at, _)) => format!(
            "{}… (+{} characters)",
            &text[..at],
            text[at..].chars().count()
        ),
    }
}

/// `1-3,7` for 1, 2, 3 and 7. The numbers are sorted.
fn ranges(lines: impl Iterator<Item = u32>) -> String {
    let mut out: Vec<(u32, u32)> = Vec::new();
    for n in lines {
        match out.last_mut() {
            Some((_, end)) if *end + 1 == n => *end = n,
            _ => out.push((n, n)),
        }
    }
    out.iter()
        .map(|(a, b)| match a == b {
            true => a.to_string(),
            false => format!("{a}-{b}"),
        })
        .collect::<Vec<_>>()
        .join(",")
}

/// The transcript lines that were added into a number.
pub fn sources(sources: &[Source]) -> Value {
    by_file(sources)
        .into_iter()
        .filter_map(|(file, lines)| {
            let counted = lines
                .into_iter()
                .filter(|(_, role)| *role == SourceRole::Counted);
            let lines = ranges(counted.map(|(n, _)| n));
            (!lines.is_empty()).then(|| json!({ "file": &*file, "lines": lines }))
        })
        .collect()
}

pub fn split(s: &TimeSplit) -> Value {
    let waiting: Map<String, Value> = s
        .waiting_ms
        .iter()
        .map(|(k, ms)| {
            let k = match k {
                WaitKind::User => "user",
                WaitKind::Coordinator => "coordinator",
                WaitKind::Permission => "permission",
                WaitKind::Subagent => "subagent",
            };
            (k.to_string(), (*ms).into())
        })
        .collect();
    json!({
        "wall_ms": s.wall_ms,
        "model_ms": s.model_ms,
        "tools_ms": s.tools_ms,
        "waiting_ms": waiting,
        "other_ms": s.other_ms,
    })
}

pub fn tokens(t: &Tokens) -> Value {
    json!({
        "total": t.total(),
        "input": t.input,
        "cache_read": t.cache_read,
        "cache_write": t.cache_write,
        "output": t.output,
        "thinking_in_output": t.thinking,
        "responses_without_thinking_count": t.thinking_missing,
    })
}

pub fn estimate(e: &Estimate) -> Value {
    json!({ "estimated_dollars": e.dollars, "unpriced_responses": e.unpriced })
}

pub fn version(v: &DefVersion) -> Value {
    match v {
        DefVersion::Commit { hash, time: at } => json!({ "commit": hash, "time": time(*at) }),
        DefVersion::Unknown(why) => json!({ "unknown": format!("{why:?}") }),
        DefVersion::BuiltIn => json!("built in"),
    }
}

/// What a finding is about. Core joins its parts with a control character.
fn target(s: &str) -> String {
    cut(&s.replace('\u{1f}', " "), 500)
}

/// The rule that matched, in the words of the app's "Why this was flagged".
pub fn rule(r: Rule) -> Value {
    match r {
        Rule::ParentLookup => json!("a subagent repeated a lookup its parent had completed"),
        Rule::SiblingCall => json!("two children of one parent used the same tool on one target"),
        Rule::SiblingFile => json!("two children of one parent used different tools on one file"),
        Rule::AfterHandback => json!("after a handback, the parent repeated the child's call"),
        Rule::AfterResult => {
            json!("after a child's result, with no handback call, the parent repeated its call")
        }
        Rule::SamePrompt => json!("the parent started the same agent type with the same prompt"),
        Rule::SameDescription => {
            json!("the parent started the same agent type with the same description")
        }
        Rule::Cache { ttl_ms, gap_ms } => json!({
            "model_only": "the same agent type wrote the same number of tokens again within \
                the earlier write's lifetime; identical content cannot be confirmed",
            "lifetime_ms": ttl_ms,
            "gap_ms": gap_ms,
        }),
        Rule::Permission => json!("the call waited for the user's approval"),
        Rule::Error { shared: false } => json!("the tool result reports an error"),
        Rule::Error { shared: true } => json!(
            "the tool result reports an error; an earlier failure in the response has its tokens"
        ),
    }
}

/// A finding with `limit` of its matches, after `skip` of them.
pub fn finding(f: &Finding, skip: usize, limit: usize) -> Value {
    let examples: Vec<Value> = f
        .occurrences
        .iter()
        .enumerate()
        .skip(skip)
        .take(limit)
        .map(|(i, o)| {
            let points: Vec<Value> = o
                .points
                .iter()
                .map(|p| {
                    json!({
                        "agent": p.agent,
                        "tool": p.tool,
                        "time": time(p.at.ts),
                        "file": &*p.at.line.file,
                        "line": p.at.line.line,
                    })
                })
                .collect();
            json!({
                "match": i + 1,
                "session": o.session,
                "rule": rule(o.rule),
                "ms": o.ms,
                "tokens": o.tokens,
                "calls": points,
            })
        })
        .collect();
    json!({
        "kind": match f.kind {
            Kind::Rediscovery => "rediscovery",
            Kind::Overlap => "sibling_overlap",
            Kind::Repeated => "repeated_work",
            Kind::Cache => "cache_rewrite",
            Kind::Permission => "permission_wait",
            Kind::Error => "failed_tool",
        },
        "target": target(&f.target),
        "matches": f.occurrences.len(),
        "ms": f.ms,
        "tokens": f.tokens,
        "evidence": examples,
    })
}

/// An agent's ratios, each beside its group's in other runs.
pub fn ratios(report: &Report, m: &Member) -> Value {
    let one = |r: Ratio, v: f64| {
        let group = report
            .baseline(m, r)
            .map(|b| json!({ "median": b.value.median, "p90": b.value.p90, "runs": b.value.n }));
        json!({ "value": v, "group_in_other_runs": group })
    };
    let name = |r: Ratio| match r {
        Ratio::CacheHit => "cache_hit_share",
        Ratio::WaitShare => "permission_wait_share_of_wall_time",
        Ratio::RepeatShare => "repeated_call_share",
        Ratio::ErrorShare => "failed_call_share",
        Ratio::TokensPerCall => "tokens_per_call",
        Ratio::HandbackPerToken => "handback_chars_per_token",
        Ratio::PeakShare => "peak_context_share_of_200k",
    };
    let all: Map<String, Value> = (m.ratios.iter())
        .map(|(r, v)| (name(*r).to_string(), one(*r, v.value)))
        .collect();
    all.into()
}

pub fn measures(m: &Member) -> Value {
    let one = |f: &Traced<Fact>| {
        let mut v = match &f.value {
            Fact::SerialMs(ms) => json!({ "serial_siblings_span_less_longest_child_ms": ms }),
            Fact::Context { read, .. } if f.sources.len() == 1 => {
                json!({ "cached_tokens_at_first_response": read })
            }
            Fact::Context { read, change } => {
                json!({ "cached_tokens": read, "change": change.to_string() })
            }
            Fact::Delegation { chars, tokens } => {
                json!({ "handback_chars": chars, "child_tokens": tokens })
            }
            Fact::Result { tool, chars } => json!({ "tool": tool, "result_chars": chars }),
            Fact::Compactions(n) => json!({ "context_compactions": n }),
        };
        v["sources"] = sources(&f.sources);
        v
    };
    m.measures.iter().map(one).collect()
}

/// A search result's value. Durations are in milliseconds.
pub fn cell(c: &Cell, max: usize) -> Value {
    match c {
        Cell::Null => Value::Null,
        Cell::Bool(b) => json!(b),
        Cell::Long(n) => json!(n),
        Cell::Real(n) => json!(n),
        Cell::Text(s) | Cell::Json(s) => json!(cut(s, max)),
        Cell::Time(ts) => time(*ts),
        Cell::Span(us) if us % 1000 == 0 => json!(us / 1000),
        Cell::Span(us) => json!(*us as f64 / 1000.0),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn neighbouring_lines_become_a_range() {
        assert_eq!(ranges([1, 2, 3, 7, 9, 10].into_iter()), "1-3,7,9-10");
        assert_eq!(ranges([].into_iter()), "");
    }

    #[test]
    fn a_cut_says_what_is_missing() {
        assert_eq!(cut("naïve", 5), "naïve");
        assert_eq!(cut("naïve", 3), "naï… (+2 characters)");
    }
}
