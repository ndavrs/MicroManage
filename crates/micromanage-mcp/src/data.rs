//! The transcripts as the tools read them: an index of their own, brought up to
//! date before a tool reads it.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use micromanage_core::findings::{Groups, Report, analyze};
use micromanage_core::history::{RunRow, rows};
use micromanage_core::index::{Index, OutputProgress, summarise_outputs};
use micromanage_core::overview::{RunSummary, StatusCounts, runs_list, status_counts};
use micromanage_core::prices::default_table;
use micromanage_core::run::Session;
use micromanage_core::version::VersionResolver;
use sha2::{Digest, Sha256};

/// A message for the agent.
pub type Result<T> = std::result::Result<T, String>;

/// How long the index is used before the folder is checked again. The agent's
/// own transcript grows with every call, so checking each time would read it
/// again and again.
const FRESH: Duration = Duration::from_secs(30);

/// What the app knows and this crate does not: where things are kept. The
/// functions are called for every tool call, because the user can change the
/// folder and the groups while the server runs.
pub struct Config {
    /// The OS cache directory.
    pub cache: PathBuf,
    /// The `projects` folder with the transcripts.
    pub folder: Box<dyn Fn() -> Option<PathBuf> + Send + Sync>,
    /// The user's corrections to the agent groups.
    pub groups: Box<dyn Fn() -> Result<Groups> + Send + Sync>,
}

/// Everything computed over all runs at once.
pub struct Snapshot {
    pub findings: Report,
    pub runs: Vec<RunSummary>,
    pub counts: StatusCounts,
    pub history: Vec<RunRow>,
}

struct Open {
    folder: PathBuf,
    index: Arc<Mutex<Index>>,
    /// Summarises tool outputs on a thread of its own, once a tool needs them.
    pass: Option<Pass>,
    checked: Option<Instant>,
    /// The index's `data_version` when the snapshot was made.
    seen: i64,
    groups: Groups,
    snapshot: Option<Arc<Snapshot>>,
}

struct Pass {
    thread: std::thread::JoinHandle<Result<()>>,
    stop: Arc<AtomicBool>,
}

impl Drop for Open {
    fn drop(&mut self) {
        if let Some(p) = &self.pass {
            p.stop.store(true, Ordering::Relaxed);
        }
    }
}

/// A tool that panicked left nothing half written: the index is written in
/// transactions.
fn lock(index: &Mutex<Index>) -> MutexGuard<'_, Index> {
    index.lock().unwrap_or_else(|p| p.into_inner())
}

pub struct Data {
    pub config: Config,
    open: Option<Open>,
}

/// The server's index for one folder. The app's index is left alone: updating
/// it for another folder would remove the runs that an open window shows.
fn index_path(cache: &Path, folder: &Path) -> PathBuf {
    let hash = Sha256::digest(folder.to_string_lossy().as_bytes());
    let id: String = hash.iter().take(6).map(|b| format!("{b:02x}")).collect();
    cache.join("micromanage").join(format!("mcp-{id}.sqlite3"))
}

fn text(e: impl std::fmt::Display) -> String {
    e.to_string()
}

impl Data {
    pub fn new(config: Config) -> Self {
        Data { config, open: None }
    }

    fn open(&mut self, now: bool) -> Result<&mut Open> {
        let folder = (self.config.folder)().ok_or("MicroManage found no home folder.")?;
        if !folder.is_dir() {
            return Err(format!(
                "The transcript folder {} does not exist.",
                folder.display()
            ));
        }
        let mut open = match self.open.take() {
            Some(o) if o.folder == folder => o,
            _ => Open {
                index: Arc::new(Mutex::new(
                    Index::open(&index_path(&self.config.cache, &folder)).map_err(text)?,
                )),
                pass: None,
                folder,
                checked: None,
                seen: 0,
                groups: Groups::default(),
                snapshot: None,
            },
        };
        if now || open.checked.is_none_or(|t| t.elapsed() >= FRESH) {
            let report = lock(&open.index)
                .update(&open.folder, &AtomicBool::new(false), &|_| {})
                .map_err(text)?;
            if report.parsed > 0 || report.removed > 0 {
                open.snapshot = None;
            }
            open.checked = Some(Instant::now());
        }
        Ok(self.open.insert(open))
    }

    /// Checks the folder for changes now, whatever its last check.
    pub fn refresh(&mut self) -> Result<()> {
        self.open(true).map(|_| ())
    }

    pub fn folder(&mut self) -> Result<PathBuf> {
        Ok(self.open(false)?.folder.clone())
    }

    pub fn index(&mut self) -> Result<MutexGuard<'_, Index>> {
        Ok(lock(&self.open(false)?.index))
    }

    /// Summarises the tool outputs of changed transcripts, and waits up to
    /// `wait` for it. The work goes on after that, so a later call finds more.
    pub fn summarise_outputs(&mut self, wait: Duration) -> Result<OutputProgress> {
        let open = self.open(false)?;
        if open.pass.as_ref().is_some_and(|p| p.thread.is_finished())
            && let Some(p) = open.pass.take()
        {
            p.thread
                .join()
                .unwrap_or_else(|_| Err("Summarising tool outputs failed.".into()))?;
        }
        if open.pass.is_none() && !lock(&open.index).stale_outputs().map_err(text)?.is_empty() {
            let (index, stop) = (open.index.clone(), Arc::new(AtomicBool::new(false)));
            let ends = stop.clone();
            let thread = std::thread::spawn(move || {
                summarise_outputs(&index, &ends, 0.0)
                    .map(|_| ())
                    .map_err(text)
            });
            open.pass = Some(Pass { thread, stop });
        }
        let started = Instant::now();
        while let Some(p) = &open.pass
            && !p.thread.is_finished()
            && started.elapsed() < wait
        {
            std::thread::sleep(Duration::from_millis(20));
        }
        lock(&open.index).output_progress().map_err(text)
    }

    pub fn session(&mut self, id: &str) -> Result<Session> {
        let s = self.index()?.session(id).map_err(text)?;
        let s = s.ok_or_else(|| format!("No run has the session id {id}. See list_runs."))?;
        if let micromanage_core::run::SessionStatus::Unparsed(why) = &s.status {
            let why = why.first();
            return Err(format!(
                "This run is unparsed (version {}): {}. MicroManage counts nothing in it.",
                why.and_then(|u| u.version.as_deref()).unwrap_or("unknown"),
                why.map_or("unknown reason", |u| &u.reason),
            ));
        }
        Ok(s)
    }

    pub fn snapshot(&mut self) -> Result<Arc<Snapshot>> {
        let groups = (self.config.groups)()?;
        let open = self.open(false)?;
        let seen = lock(&open.index).data_version().map_err(text)?;
        if let Some(s) = &open.snapshot
            && open.seen == seen
            && open.groups == groups
        {
            return Ok(s.clone());
        }
        let sessions = lock(&open.index).sessions().map_err(text)?;
        let prices = default_table();
        let history = rows(&sessions, &groups, &mut VersionResolver::new(), &prices);
        let snapshot = Arc::new(Snapshot {
            findings: analyze(&sessions, &groups),
            runs: runs_list(&sessions, &prices),
            counts: status_counts(&sessions, &history),
            history,
        });
        open.seen = seen;
        open.groups = groups;
        open.snapshot = Some(snapshot.clone());
        Ok(snapshot)
    }
}
