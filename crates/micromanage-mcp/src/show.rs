//! Asks the running window to open a page. Each request is one line of JSON over
//! a local socket (a named pipe on Windows), answered by one line. Nothing is
//! sent over a network, and no transcript text is sent at all.

use std::io::{self, BufRead, BufReader, Read, Write};
use std::path::Path;
use std::time::Duration;

use interprocess::local_socket::{
    GenericFilePath, GenericNamespaced, ListenerOptions, Name, Stream, prelude::*,
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// How long the app has to answer. It reads changed transcripts first.
const ANSWER: Duration = Duration::from_secs(60);
/// How long a connected program has to send its request.
const REQUEST: Duration = Duration::from_secs(5);
/// The longest request read.
const LONGEST: u64 = 1024 * 1024;

pub use crate::agents::AgentRun;
pub use crate::lifetime::Message;

/// The panel under a run's timeline.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum RunPanel {
    /// Findings, ratios against the group, and measures.
    Findings,
    TokensPerAgent,
    TokensPerTurn,
}

/// How the context of an agent is drawn.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ContextView {
    /// A row per item, in order of arrival.
    ByArrival,
    /// A row per item, the largest first.
    BySize,
    /// A stack per step, whose height is the context's size.
    Stacked,
}

/// The tabs of the Agents page.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum AgentsView {
    /// Runs by time and wall time or tokens, with what the selected runs have
    /// in common beside it.
    Heatmap,
    /// The weekly median and p90.
    Trend,
    /// What each tool returned, and how much of it was referenced later.
    ToolOutputs,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Measure {
    WallTime,
    Tokens,
}

/// Where a Lifetime page opens. Everything counts from 0.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ContextAt {
    pub step: Option<usize>,
    /// An index into `LifetimePage::rows`.
    pub item: Option<usize>,
    /// A call's `tool_use` id. Its result is selected.
    pub call: Option<String>,
    /// Open the selected item's text, or both calls of the flag.
    pub open: bool,
    /// The flagged call's id, then the earlier one's.
    pub flag: Option<(String, String)>,
    pub view: Option<ContextView>,
    /// Open a message between the agent and its parent.
    pub message: Option<(Message, usize)>,
}

/// What the window opens. Agents are indices into the session's agents. Steps
/// and items count from 0 here, and from 1 in the tools and on the page.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "page", rename_all = "snake_case")]
pub enum Show {
    Findings {
        /// The project's slug.
        project: Option<String>,
        agent: Option<String>,
    },
    /// One finding with the calls that prove it.
    Finding {
        /// See [`crate::finding`].
        id: String,
        /// The match to open, from 0.
        at: usize,
    },
    Runs {
        project: Option<String>,
    },
    Run {
        session: String,
        agent: Option<usize>,
        /// A call's `tool_use` id, selected on the timeline.
        call: Option<String>,
        panel: Option<RunPanel>,
    },
    Context {
        session: String,
        agent: usize,
        at: ContextAt,
    },
    Agents {
        project: Option<String>,
        group: Option<String>,
        view: AgentsView,
        measure: Option<Measure>,
        /// Runs to select.
        runs: Vec<AgentRun>,
        /// A tool to open on the tool outputs tab.
        tool: Option<String>,
    },
    Compare {
        project: String,
        group: String,
        file: String,
        /// The two commits.
        versions: Option<[String; 2]>,
    },
    Lines {
        file: String,
        lines: Vec<u32>,
    },
    Search {
        query: String,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Answer {
    Shown,
    /// The window is still reading the transcripts.
    Reading,
    /// The window shows an error or has no transcripts.
    NotReady,
    /// The window's folder does not have what was asked for.
    NotFound,
    /// The request could not be read, as when the two versions differ.
    Unreadable,
}

#[derive(Debug)]
pub enum ShowError {
    /// No window is open.
    NotOpen,
    Io(io::Error),
}

/// The socket is a file in the user's cache directory, so only the user can
/// connect. Windows has pipe names instead, and only their owner can write.
fn name(cache: &Path) -> io::Result<Name<'static>> {
    if cfg!(windows) {
        let hash = Sha256::digest(cache.to_string_lossy().as_bytes());
        let id: String = hash.iter().take(6).map(|b| format!("{b:02x}")).collect();
        format!("micromanage-show-{id}").to_ns_name::<GenericNamespaced>()
    } else {
        let dir = cache.join("micromanage");
        dir.join("show.sock").to_fs_name::<GenericFilePath>()
    }
}

/// Sends a request to the open window and waits for its answer.
pub fn send(cache: &Path, show: &Show) -> Result<Answer, ShowError> {
    let name = name(cache).map_err(ShowError::Io)?;
    let stream = Stream::connect(name).map_err(|_| ShowError::NotOpen)?;
    // Not every platform has these limits. Without them the wait has no end.
    let _ = stream.set_recv_timeout(Some(ANSWER));
    let mut stream = BufReader::new(stream);
    let mut exchange = || -> io::Result<Answer> {
        let mut line = serde_json::to_string(show)?;
        line.push('\n');
        stream.get_mut().write_all(line.as_bytes())?;
        let mut answer = String::new();
        stream.read_line(&mut answer)?;
        Ok(serde_json::from_str(&answer)?)
    };
    exchange().map_err(ShowError::Io)
}

/// Answers requests for as long as the process runs. `handle` runs on this
/// thread. When another window already listens, that one keeps the requests and
/// this returns.
pub fn listen(cache: &Path, handle: impl Fn(Show) -> Answer) -> io::Result<()> {
    if Stream::connect(name(cache)?).is_ok() {
        return Ok(());
    }
    std::fs::create_dir_all(cache.join("micromanage"))?;
    let listener = ListenerOptions::new()
        .name(name(cache)?)
        // A window that crashed leaves its socket file behind.
        .try_overwrite(true)
        .create_sync()?;
    for stream in listener.incoming().flatten() {
        // One program that fails or stops halfway must not end the others.
        let _ = answer(stream, &handle);
    }
    Ok(())
}

fn answer(stream: Stream, handle: &impl Fn(Show) -> Answer) -> io::Result<()> {
    let _ = stream.set_recv_timeout(Some(REQUEST));
    let mut stream = BufReader::new(stream);
    let mut line = String::new();
    stream.by_ref().take(LONGEST).read_line(&mut line)?;
    if line.is_empty() {
        // Only looked whether a window listens.
        return Ok(());
    }
    let answer = serde_json::from_str(&line).map_or(Answer::Unreadable, handle);
    let mut line = serde_json::to_string(&answer)?;
    line.push('\n');
    stream.get_mut().write_all(line.as_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;

    #[test]
    fn a_request_reaches_the_window_and_is_answered() {
        let cache = tempfile::tempdir().unwrap();
        let show = Show::Run {
            session: "s-solo".into(),
            agent: Some(0),
            call: None,
            panel: None,
        };
        assert!(matches!(send(cache.path(), &show), Err(ShowError::NotOpen)));

        let (tx, rx) = mpsc::channel();
        let path = cache.path().to_path_buf();
        std::thread::spawn(move || {
            listen(&path, |s| {
                tx.send(s).unwrap();
                Answer::Shown
            })
        });
        let answer = (0..100).find_map(|_| {
            std::thread::sleep(Duration::from_millis(20));
            send(cache.path(), &show).ok()
        });
        assert_eq!(answer, Some(Answer::Shown));
        assert_eq!(rx.recv().unwrap(), show);
        // A second window leaves the first one listening.
        listen(cache.path(), |_| Answer::NotReady).unwrap();
        assert_eq!(send(cache.path(), &show).unwrap(), Answer::Shown);
    }
}
