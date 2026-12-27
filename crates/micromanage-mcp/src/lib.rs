//! Lets a user's own agent read MicroManage and point at things in it, over
//! the Model Context Protocol on stdin and stdout.
//!
//! There are two kinds of tools:
//! - **Silent** tools return core's numbers. They read their own index file, so
//!   nothing in an open window changes.
//! - **`show_*`** tools open a page in the running window, so the user sees what
//!   the agent is talking about. The request goes through a local socket (a
//!   named pipe on Windows), see [`show`].
//!
//! Like the app, this crate computes no metrics and opens no network
//! connection.

mod agents;
mod data;
pub mod finding;
mod json;
mod lifetime;
mod read;
mod server;
pub mod show;

pub use data::Config;
pub use server::serve;
