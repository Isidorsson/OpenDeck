//! Lets other programs, such as AI assistants and scripts, edit the running application's layout.
//!
//! The application listens on a Unix socket that only the current user can access (`server`).
//! `opendeck mcp` and `opendeck ctl` are short-lived client processes (`client`) that forward tool calls to it.
//! Both offer the same tools, which are described in `tools` and implemented in `handlers`.

pub mod client;
mod handlers;
mod presets;
pub mod server;
mod tools;

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

/// Sent over the socket as a single line of JSON. The connection is closed after the response.
#[derive(Serialize, Deserialize)]
struct Request {
	tool: String,
	arguments: serde_json::Value,
}

type Response = Result<serde_json::Value, String>;

fn socket_path() -> PathBuf {
	std::env::var_os("XDG_RUNTIME_DIR")
		.map(PathBuf::from)
		.unwrap_or_else(|| std::env::home_dir().unwrap_or_default().join(".cache"))
		.join("opendeck")
		.join("control.sock")
}
