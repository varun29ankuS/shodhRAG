//! The library as an MCP server: other AI apps on this computer (Claude Code,
//! Claude Desktop, Codex, Cursor) search the workspaces the person shared and
//! get passages with their pages.
//!
//! Two processes take part:
//!
//! - The **bridge** ([`bridge`]) is the Shodh executable started by the other
//!   app with [`BRIDGE_ARG`]. It speaks MCP over stdin and stdout, holds no
//!   library data and decides nothing about access.
//! - The **server** ([`server`]) runs in the open Shodh app while sharing is
//!   on. The bridge reaches it over a named pipe (Windows) or a Unix domain
//!   socket (macOS, Linux) that only the same user can open ([`endpoint`]).
//!   No network port is opened. Scope, limits and the Activity log are all
//!   enforced here.
//!
//! What can be read is decided per request ([`library`]): the indexed files
//! of the shared workspaces, never notes, calendar items, Slack messages,
//! chat uploads or files that may hold secrets. Design and threat model:
//! `docs/superpowers/specs/2026-12-23-library-mcp-design.md`.

#![cfg_attr(clippy, deny(warnings))]

pub mod bridge;
pub mod endpoint;
pub mod library;
pub mod server;
pub mod wire;

#[cfg(test)]
mod tests;

/// The argument that starts the executable as the bridge. No leading dashes:
/// a PowerShell shim (`claude.ps1`) can drop the `--` that would keep a
/// dashed argument from being read as the other app's own option.
pub const BRIDGE_ARG: &str = "library-mcp";

fn lock<T>(mutex: &std::sync::Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}
