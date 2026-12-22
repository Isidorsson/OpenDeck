use super::{Request, Response, socket_path};

use std::os::unix::fs::{DirBuilderExt, PermissionsExt};

use anyhow::bail;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{UnixListener, UnixStream};

const MAX_REQUEST_BYTES: u64 = 16 * 1024 * 1024;

async fn bind() -> Result<UnixListener, anyhow::Error> {
	let path = socket_path();
	std::fs::DirBuilder::new().recursive(true).mode(0o700).create(path.parent().unwrap())?;
	if UnixStream::connect(&path).await.is_ok() {
		bail!("another instance is already listening on {}", path.display());
	}
	// The socket file is left behind when the application exits.
	let _ = std::fs::remove_file(&path);
	let listener = UnixListener::bind(&path)?;
	std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))?;
	Ok(listener)
}

pub async fn init_control_server() {
	let listener = match bind().await {
		Ok(listener) => listener,
		Err(error) => {
			log::error!("Failed to start control server: {error}");
			return;
		}
	};
	loop {
		match listener.accept().await {
			Ok((stream, _)) => {
				tokio::spawn(async move {
					if let Err(error) = handle_connection(stream).await {
						log::warn!("Failed to handle control request: {error}");
					}
				});
			}
			Err(error) => {
				log::warn!("Failed to accept control connection: {error}");
				tokio::time::sleep(std::time::Duration::from_secs(1)).await;
			}
		}
	}
}

async fn handle_connection(stream: UnixStream) -> Result<(), anyhow::Error> {
	let (read, mut write) = stream.into_split();
	let mut line = String::new();
	BufReader::new(read.take(MAX_REQUEST_BYTES)).read_line(&mut line).await?;
	if line.is_empty() {
		return Ok(());
	}

	let response: Response = match serde_json::from_str::<Request>(&line) {
		Ok(request) => {
			log::debug!("Control request: {}", request.tool);
			super::handlers::call(&request.tool, request.arguments).await.map_err(|error| format!("{error:#}"))
		}
		Err(error) => Err(format!("invalid request: {error}")),
	};
	write.write_all((serde_json::to_string(&response)? + "\n").as_bytes()).await?;
	Ok(())
}
