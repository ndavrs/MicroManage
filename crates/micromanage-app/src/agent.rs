//! The user's own agent. `micromanage mcp` serves it on stdin and stdout, and
//! an open window shows the pages it asks for (`micromanage_mcp::show`).

use std::io;
use std::path::Path;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use futures::StreamExt;
use futures::channel::mpsc::{UnboundedReceiver, unbounded};
use gpui::{AsyncWindowContext, Context, WeakEntity, Window};
use micromanage_mcp::Config;
use micromanage_mcp::show::{Answer, Show, listen};
use rust_i18n::t;

use crate::settings::Settings;
use crate::shell::Shell;
use crate::store::{Failure, Phase, Store, cache_dir, projects_folder};

/// How long a request waits for the transcripts to be read. The server waits
/// a little longer for the answer.
const READING: Duration = Duration::from_secs(45);
const POLL: Duration = Duration::from_millis(50);

/// Runs the MCP server until the agent closes it. The folder and the groups are
/// the app's, read again for every call.
pub fn serve() -> io::Result<()> {
    let cache = cache_dir().ok_or_else(|| io::Error::other(t!("error.no_cache")))?;
    micromanage_mcp::serve(Config {
        cache,
        folder: Box::new(|| Settings::load().folder.or_else(projects_folder)),
        groups: Box::new(|| {
            crate::findings::load().map_err(|e| match e {
                Failure::Groups(d) => t!("error.groups", detail = d).to_string(),
                Failure::Index(d) => t!("error.index", detail = d).to_string(),
                Failure::NoCacheDir => t!("error.no_cache").to_string(),
            })
        }),
    })
}

type Request = (Show, mpsc::Sender<Answer>);

/// Listens on a thread of its own, for as long as the app runs.
fn requests(cache: &Path) -> UnboundedReceiver<Request> {
    let (tx, rx) = unbounded::<Request>();
    let cache = cache.to_path_buf();
    std::thread::spawn(move || {
        let heard = listen(&cache, |show| {
            let (reply, answer) = mpsc::channel();
            match tx.unbounded_send((show, reply)) {
                // The window is gone when nobody answers.
                Ok(()) => answer.recv().unwrap_or(Answer::NotReady),
                Err(_) => Answer::NotReady,
            }
        });
        if let Err(e) = heard {
            eprintln!("agent: {e}");
        }
    });
    rx
}

/// Shows what the agent asks for, one request after the other.
pub fn watch(window: &Window, cx: &Context<Shell>) {
    let Some(cache) = cache_dir() else { return };
    let mut requests = requests(&cache);
    cx.spawn_in(window, async move |shell, cx| {
        while let Some((show, reply)) = requests.next().await {
            // The agent may have stopped waiting.
            let _ = reply.send(answer(&shell, show, cx).await);
        }
    })
    .detach();
}

/// Reads changed transcripts first, because the agent can point at a chat that
/// is newer than what the window shows.
async fn answer(shell: &WeakEntity<Shell>, show: Show, cx: &mut AsyncWindowContext) -> Answer {
    let Ok(store) = shell.read_with(cx, |s, _| s.store()) else {
        return Answer::NotReady;
    };
    let started = Instant::now();
    for refresh in [true, false] {
        while store.read_with(cx, |s: &Store, _| s.busy) {
            if started.elapsed() > READING {
                return Answer::Reading;
            }
            cx.background_executor().timer(POLL).await;
        }
        if refresh {
            store.update(cx, |s, cx| s.refresh(true, cx));
        }
    }
    if store.read_with(cx, |s, _| s.phase != Phase::Ready) {
        return Answer::NotReady;
    }
    shell
        .update_in(cx, |s, window, cx| s.show(show, window, cx))
        .unwrap_or(Answer::NotReady)
}
