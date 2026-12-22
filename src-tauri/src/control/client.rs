//! `opendeck mcp`, a Model Context Protocol server over stdio, and `opendeck ctl`, its command line equivalent.

use super::{Request, Response, socket_path, tools};

use anyhow::{Context, bail};
use serde_json::{Map, Value, json};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixStream;

/// Handle the command line if it is meant for this module. Returns the exit code.
pub async fn run() -> Option<i32> {
	let arguments = std::env::args().skip(1).collect::<Vec<_>>();
	let result = match arguments.first().map(String::as_str) {
		Some("mcp") => serve_mcp().await,
		Some("ctl") => run_ctl(&arguments[1..]).await,
		_ => return None,
	};
	Some(match result {
		Ok(()) => 0,
		Err(error) => {
			eprintln!("Error: {error:#}");
			1
		}
	})
}

async fn call(tool: &str, arguments: Value) -> Result<Value, anyhow::Error> {
	let mut stream = UnixStream::connect(socket_path())
		.await
		.context("OpenDeck is not running, or is a version without this feature. Start OpenDeck and try again")?;
	let request = Request { tool: tool.to_owned(), arguments };
	stream.write_all((serde_json::to_string(&request)? + "\n").as_bytes()).await?;
	let mut response = String::new();
	stream.read_to_string(&mut response).await?;
	serde_json::from_str::<Response>(&response).context("OpenDeck did not respond")?.map_err(anyhow::Error::msg)
}

// Command line

fn help() -> String {
	let mut help = "Edit the layout of the running OpenDeck application.\n\nUsage: opendeck ctl <command> [--option value]...\n\nRequired options can also be given in order without their name.\nExample: opendeck ctl add-preset volume --device plus --slot dial1\n\nCommands:\n".to_owned();
	for tool in tools::all() {
		let required = tool.required.iter().map(|name| format!(" <{name}>")).collect::<String>();
		let optional = tool
			.properties
			.keys()
			.filter(|name| !tool.required.contains(&name.as_str()))
			.map(|name| format!(" [--{}]", name.replace('_', "-")))
			.collect::<String>();
		help += &format!("\n  {}{required}{optional}\n      {}\n", tool.name.replace('_', "-"), tool.description);
	}
	help
}

fn parse_value(name: &str, value: &str, schema: &Value) -> Result<Value, anyhow::Error> {
	match schema["type"].as_str() {
		Some("integer") => Ok(json!(value.parse::<i64>().with_context(|| format!("--{name} must be a whole number"))?)),
		Some("object") => match serde_json::from_str(value) {
			Ok(Value::Object(object)) => Ok(Value::Object(object)),
			_ => bail!("--{name} must be a JSON object, e.g. '{{\"down\": \"firefox\"}}'"),
		},
		_ => Ok(json!(value)),
	}
}

fn parse_arguments(tool: &tools::Tool, arguments: &[String]) -> Result<Value, anyhow::Error> {
	let mut parsed = Map::new();
	// If there is only one option, its name is never needed.
	let mut positional = tool
		.properties
		.keys()
		.filter(|name| tool.required.contains(&name.as_str()) || tool.properties.len() == 1)
		.collect::<Vec<_>>();
	positional.sort_by_key(|name| tool.required.iter().position(|required| required == name));
	let mut positional = positional.into_iter();
	let mut arguments = arguments.iter();
	while let Some(argument) = arguments.next() {
		let (name, inline) = match argument.strip_prefix("--") {
			Some(option) => match option.split_once('=') {
				Some((name, value)) => (name.replace('-', "_"), Some(value)),
				None => (option.replace('-', "_"), None),
			},
			None => {
				let name = positional.find(|name| !parsed.contains_key(*name)).with_context(|| format!("unexpected argument {argument:?}"))?;
				(name.to_owned(), Some(argument.as_str()))
			}
		};
		let schema = tool
			.properties
			.get(&name)
			.with_context(|| format!("{} has no option --{}", tool.name.replace('_', "-"), name.replace('_', "-")))?;
		let value = if schema["type"] == "boolean" {
			match inline {
				None | Some("true") => json!(true),
				Some("false") => json!(false),
				Some(_) => bail!("--{name} must be true or false"),
			}
		} else {
			let value = match inline {
				Some(value) => value,
				None => arguments.next().with_context(|| format!("--{name} needs a value"))?,
			};
			parse_value(&name, value, schema)?
		};
		parsed.insert(name, value);
	}
	for name in tool.required {
		if !parsed.contains_key(*name) {
			bail!("missing {name}; see opendeck ctl --help");
		}
	}
	Ok(Value::Object(parsed))
}

async fn run_ctl(arguments: &[String]) -> Result<(), anyhow::Error> {
	let Some(command) = arguments.first() else {
		print!("{}", help());
		return Ok(());
	};
	if arguments.iter().any(|argument| matches!(argument.as_str(), "--help" | "-h")) || command == "help" {
		print!("{}", help());
		return Ok(());
	}
	let name = command.replace('-', "_");
	let tools = tools::all();
	let tool = tools
		.iter()
		.find(|tool| tool.name == name)
		.with_context(|| format!("unknown command {command:?}; see opendeck ctl --help"))?;
	let result = call(tool.name, parse_arguments(tool, &arguments[1..])?).await?;
	println!("{}", serde_json::to_string_pretty(&result)?);
	Ok(())
}

// Model Context Protocol

/// The stateless revision, in which every request states its protocol version.
const MODERN_VERSION: &str = "2026-07-28";
/// Revisions that start with an `initialize` handshake, newest first.
const LEGACY_VERSIONS: &[&str] = &["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"];

struct RpcError {
	code: i32,
	message: String,
	data: Option<Value>,
}

impl RpcError {
	fn new(code: i32, message: impl Into<String>) -> Self {
		Self {
			code,
			message: message.into(),
			data: None,
		}
	}
}

fn server_info() -> Value {
	json!({ "name": "opendeck", "title": "OpenDeck", "version": env!("CARGO_PKG_VERSION") })
}

async fn handle_method(method: &str, params: &Value) -> Result<Value, RpcError> {
	let version = params["_meta"]["io.modelcontextprotocol/protocolVersion"].as_str();
	if let Some(version) = version
		&& version != MODERN_VERSION
		&& !LEGACY_VERSIONS.contains(&version)
	{
		let supported = [MODERN_VERSION].iter().chain(LEGACY_VERSIONS).collect::<Vec<_>>();
		return Err(RpcError {
			data: Some(json!({ "supported": supported, "requested": version })),
			..RpcError::new(-32022, "Unsupported protocol version")
		});
	}

	let mut result = match method {
		"initialize" => {
			let requested = params["protocolVersion"].as_str().unwrap_or_default();
			let version = LEGACY_VERSIONS.iter().find(|version| **version == requested).unwrap_or(&LEGACY_VERSIONS[0]);
			json!({
				"protocolVersion": version,
				"capabilities": { "tools": {} },
				"serverInfo": server_info(),
				"instructions": tools::INSTRUCTIONS
			})
		}
		"ping" => json!({}),
		"server/discover" => json!({
			"supportedVersions": [MODERN_VERSION],
			"capabilities": { "tools": {} },
			"instructions": tools::INSTRUCTIONS,
			"ttlMs": 3_600_000,
			"cacheScope": "public"
		}),
		"tools/list" => {
			let mut result = json!({ "tools": tools::all().iter().map(tools::Tool::to_mcp).collect::<Vec<_>>() });
			if version.is_some() {
				result["ttlMs"] = json!(3_600_000);
				result["cacheScope"] = json!("public");
			}
			result
		}
		"tools/call" => {
			let name = params["name"].as_str().ok_or_else(|| RpcError::new(-32602, "Missing tool name"))?;
			if !tools::all().iter().any(|tool| tool.name == name) {
				return Err(RpcError::new(-32602, format!("Unknown tool: {name}")));
			}
			let arguments = match &params["arguments"] {
				Value::Null => json!({}),
				arguments => arguments.clone(),
			};
			let (text, is_error) = match call(name, arguments).await {
				Ok(value) => (value.to_string(), false),
				Err(error) => (format!("{error:#}"), true),
			};
			json!({ "content": [{ "type": "text", "text": text }], "isError": is_error })
		}
		_ => return Err(RpcError::new(-32601, format!("Method not found: {method}"))),
	};

	if version.is_some() {
		result["resultType"] = json!("complete");
		result["_meta"] = json!({ "io.modelcontextprotocol/serverInfo": server_info() });
	}
	Ok(result)
}

/// Returns `None` for notifications, which are never answered.
async fn handle_message(line: &str) -> Option<Value> {
	let (id, result) = match serde_json::from_str::<Value>(line) {
		Err(error) => (Value::Null, Err(RpcError::new(-32700, format!("Parse error: {error}")))),
		Ok(message) => match (message.get("id"), message["method"].as_str()) {
			(Some(id), Some(method)) => (id.clone(), handle_method(method, &message["params"]).await),
			(None, Some(_)) => return None,
			(id, None) => (id.cloned().unwrap_or_default(), Err(RpcError::new(-32600, "Invalid request"))),
		},
	};
	Some(match result {
		Ok(result) => json!({ "jsonrpc": "2.0", "id": id, "result": result }),
		Err(error) => {
			let mut value = json!({ "jsonrpc": "2.0", "id": id, "error": { "code": error.code, "message": error.message } });
			if let Some(data) = error.data {
				value["error"]["data"] = data;
			}
			value
		}
	})
}

async fn serve_mcp() -> Result<(), anyhow::Error> {
	let mut lines = BufReader::new(tokio::io::stdin()).lines();
	let mut stdout = tokio::io::stdout();
	while let Some(line) = lines.next_line().await? {
		if line.trim().is_empty() {
			continue;
		}
		if let Some(response) = handle_message(&line).await {
			stdout.write_all((response.to_string() + "\n").as_bytes()).await?;
			stdout.flush().await?;
		}
	}
	Ok(())
}

#[cfg(test)]
mod tests {
	use super::*;

	fn tool(name: &str) -> tools::Tool {
		tools::all().into_iter().find(|tool| tool.name == name).unwrap()
	}

	fn arguments(arguments: &[&str]) -> Vec<String> {
		arguments.iter().map(|argument| (*argument).to_owned()).collect()
	}

	#[test]
	fn command_line_is_parsed_by_schema() {
		assert_eq!(
			parse_arguments(&tool("add_preset"), &arguments(&["volume", "--device=plus", "--step", "2", "--replace"])).unwrap(),
			json!({ "preset": "volume", "device": "plus", "step": 2, "replace": true })
		);
		assert_eq!(
			parse_arguments(&tool("update_button"), &arguments(&["A1", "--settings", r#"{"down":"ls"}"#, "--title-size", "20"])).unwrap(),
			json!({ "slot": "A1", "settings": { "down": "ls" }, "title_size": 20 })
		);
		assert_eq!(
			parse_arguments(&tool("press_button"), &arguments(&["dial1", "--ticks", "-2"])).unwrap(),
			json!({ "slot": "dial1", "ticks": -2 })
		);
		assert_eq!(parse_arguments(&tool("list_actions"), &arguments(&["url"])).unwrap(), json!({ "query": "url" }));
		assert_eq!(parse_arguments(&tool("move_button"), &arguments(&["B1", "A1"])).unwrap(), json!({ "from": "B1", "to": "A1" }));
		for invalid in [&["volume", "extra"][..], &[], &["volume", "--nope", "1"], &["volume", "--step", "x"], &["volume", "--device"]] {
			assert!(parse_arguments(&tool("add_preset"), &arguments(invalid)).is_err(), "{invalid:?}");
		}
	}

	#[tokio::test]
	async fn legacy_handshake() {
		let response = handle_message(r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{}}}"#)
			.await
			.unwrap();
		assert_eq!(response["result"]["protocolVersion"], "2025-06-18");
		assert!(handle_message(r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#).await.is_none());
		let response = handle_message(r#"{"jsonrpc":"2.0","id":"a","method":"tools/list"}"#).await.unwrap();
		assert_eq!(response["id"], "a");
		assert_eq!(response["result"]["tools"].as_array().unwrap().len(), tools::all().len());
		assert!(response["result"].get("resultType").is_none());
	}

	#[tokio::test]
	async fn stateless_requests() {
		let request = |version: &str| json!({ "jsonrpc": "2.0", "id": 1, "method": "server/discover", "params": { "_meta": { "io.modelcontextprotocol/protocolVersion": version } } }).to_string();
		let response = handle_message(&request(MODERN_VERSION)).await.unwrap();
		assert_eq!(response["result"]["supportedVersions"], json!([MODERN_VERSION]));
		assert_eq!(response["result"]["resultType"], "complete");
		assert_eq!(handle_message(&request("1900-01-01")).await.unwrap()["error"]["code"], -32022);
	}

	#[tokio::test]
	async fn errors_have_standard_codes() {
		assert_eq!(handle_message("{").await.unwrap()["error"]["code"], -32700);
		assert_eq!(handle_message(r#"{"id":1}"#).await.unwrap()["error"]["code"], -32600);
		assert_eq!(handle_message(r#"{"id":1,"method":"x"}"#).await.unwrap()["error"]["code"], -32601);
		assert_eq!(handle_message(r#"{"id":1,"method":"tools/call","params":{"name":"x"}}"#).await.unwrap()["error"]["code"], -32602);
	}
}
