//! A name for each finding, so that one tool can list it and another open it.
//! The server and the window make the same names from the same transcripts.

use micromanage_core::findings::{Finding, Member, Report, Rollup};
use sha2::{Digest, Sha256};

/// A finding across runs, or of one agent in one run.
pub enum Found<'a> {
    Rollup(&'a Rollup),
    Member(&'a Member, &'a Finding),
}

impl<'a> Found<'a> {
    pub fn finding(&self) -> &'a Finding {
        match self {
            Found::Rollup(r) => &r.finding,
            Found::Member(_, f) => f,
        }
    }
}

fn id(scope: &[&str], f: &Finding) -> String {
    let mut hash = Sha256::new();
    for part in scope
        .iter()
        .copied()
        .chain([&*format!("{:?}", f.kind), &f.target])
    {
        // The length keeps "ab", "c" apart from "a", "bc".
        hash.update((part.len() as u64).to_le_bytes());
        hash.update(part.as_bytes());
    }
    let id: String = (hash.finalize().iter().take(8))
        .map(|b| format!("{b:02x}"))
        .collect();
    format!("f_{id}")
}

pub fn rollup_id(project: Option<&str>, agent: Option<&str>, r: &Rollup) -> String {
    let scope = match (project, agent) {
        (None, _) => vec!["all"],
        (Some(p), None) => vec!["project", p],
        (Some(p), Some(a)) => vec!["agent", p, a],
    };
    id(&[&scope[..], &[&r.group]].concat(), &r.finding)
}

pub fn member_id(m: &Member, f: &Finding) -> String {
    let index = m.index.to_string();
    id(&["run", &m.project, &m.session, &index], f)
}

pub fn find<'a>(report: &'a Report, wanted: &str) -> Option<Found<'a>> {
    let in_scope = |project: Option<&str>, agent: Option<&str>, rows: &'a [Rollup]| {
        rows.iter()
            .find(|r| rollup_id(project, agent, r) == wanted)
            .map(Found::Rollup)
    };
    in_scope(None, None, &report.rollup)
        .or_else(|| {
            report.projects.iter().find_map(|(slug, p)| {
                in_scope(Some(slug), None, &p.rollup).or_else(|| {
                    (p.by_agent.iter())
                        .find_map(|(name, rows)| in_scope(Some(slug), Some(name), rows))
                })
            })
        })
        .or_else(|| {
            report.members.iter().find_map(|m| {
                let f = m.findings.iter().find(|f| member_id(m, f) == wanted)?;
                Some(Found::Member(m, f))
            })
        })
}
