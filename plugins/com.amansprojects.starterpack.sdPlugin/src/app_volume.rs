//! Controls the volume of individual applications through PulseAudio or PipeWire's PulseAudio server, using `pactl`.

use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::{LazyLock, Once};
use std::time::Duration;

use openaction::*;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::Command;
use tokio::sync::{Mutex, Notify};

#[derive(Serialize, Deserialize, Default, Clone, Copy, PartialEq, Debug)]
#[serde(rename_all = "lowercase")]
enum Target {
	#[default]
	App,
	Game,
}

#[derive(Serialize, Deserialize, Default, Clone, Copy, PartialEq, Debug)]
#[serde(rename_all = "lowercase")]
enum Press {
	#[default]
	Mute,
	Up,
	Down,
}

#[derive(Serialize, Deserialize, Clone)]
#[serde(default)]
pub struct AppVolumeSettings {
	target: Target,
	/// Name of the application, for `Target::App`.
	app: String,
	/// What pressing a key does. Pressing a dial always mutes.
	press: Press,
	step: u8,
}

impl Default for AppVolumeSettings {
	fn default() -> Self {
		Self {
			target: Target::App,
			app: String::new(),
			press: Press::Mute,
			step: 5,
		}
	}
}

/// One playback stream. An application can have several, such as one for each browser tab.
#[derive(Clone, Debug, PartialEq)]
struct Stream {
	index: u64,
	app: String,
	icon_name: Option<String>,
	volume: u32,
	muted: bool,
	paused: bool,
	game: bool,
}

/// Names that audio libraries use when the application does not provide one.
const GENERIC_NAMES: &[&str] = &["sdl application", "fmod ex app", "audiostream", "java"];

/// Windows programs that are started along with games but are not games.
const NOT_GAMES: &[&str] = &[
	"battle.net",
	"agent",
	"wowvoiceproxy",
	"steam",
	"steamwebhelper",
	"eadesktop",
	"upc",
	"ubisoftconnect",
	"galaxyclient",
	"discord",
	"explorer",
];

fn strip_exe(name: &str) -> &str {
	match name
		.len()
		.checked_sub(4)
		.and_then(|at| name.split_at_checked(at))
	{
		Some((stem, extension)) if extension.eq_ignore_ascii_case(".exe") => stem,
		_ => name,
	}
}

/// Name to group streams by and to show to the user.
fn app_name(properties: &Value) -> String {
	let get = |key: &str| {
		properties[key]
			.as_str()
			.map(str::trim)
			.filter(|value| !value.is_empty())
	};
	let binary = get("application.process.binary");
	let name = match get("application.name") {
		// For example "PipeWire ALSA [mygame]" or "ALSA plug-in [mygame]"
		Some(name) if name.contains("ALSA") && name.ends_with(']') => name
			.split_once('[')
			.map(|(_, inner)| inner.trim_end_matches(']')),
		Some(name) if GENERIC_NAMES.contains(&name.to_lowercase().as_str()) => {
			binary.or(Some(name))
		}
		name => name,
	};
	strip_exe(
		name.or(binary)
			.or_else(|| get("media.name"))
			.or_else(|| get("node.name"))
			.unwrap_or("Unknown"),
	)
	.to_owned()
}

/// Whether the process was started by a game launcher, which leave their mark in its environment.
fn has_game_environment(pid: &str) -> bool {
	if pid.is_empty() || !pid.bytes().all(|b| b.is_ascii_digit()) {
		return false;
	}
	let Ok(environment) = std::fs::read(format!("/proc/{pid}/environ")) else {
		return false;
	};
	environment.split(|b| *b == 0).any(|variable| {
		let variable = String::from_utf8_lossy(variable);
		variable.split_once('=').is_some_and(|(key, value)| {
			matches!(
				key,
				"SteamAppId" | "SteamGameId" | "HEROIC_APP_NAME" | "LUTRIS_GAME_UUID"
			) && !matches!(value, "" | "0")
		})
	})
}

fn is_game(app: &str, properties: &Value) -> bool {
	let app = app.to_lowercase();
	if NOT_GAMES.contains(&app.as_str()) || app.contains("launcher") {
		return false;
	}
	let get = |key: &str| properties[key].as_str().unwrap_or_default();
	let binary = get("application.process.binary").to_lowercase();
	// Windows programs report either their own name or that of Wine.
	binary.ends_with(".exe")
		|| binary.starts_with("wine")
		|| get("application.name").to_lowercase().ends_with(".exe")
		|| has_game_environment(get("application.process.id"))
}

fn parse_streams(output: &str) -> Result<Vec<Stream>, serde_json::Error> {
	let inputs: Vec<Value> = serde_json::from_str(output)?;
	Ok(inputs
		.iter()
		.filter_map(|input| {
			let properties = &input["properties"];
			let app = app_name(properties);
			let volume = input["volume"]
				.as_object()?
				.values()
				.filter_map(|channel| {
					channel["value_percent"]
						.as_str()?
						.trim_end_matches('%')
						.trim()
						.parse::<u32>()
						.ok()
				})
				.max()?;
			Some(Stream {
				index: input["index"].as_u64()?,
				icon_name: properties["application.icon_name"]
					.as_str()
					.map(str::to_owned),
				volume,
				muted: input["mute"].as_bool().unwrap_or(false),
				paused: input["corked"].as_bool().unwrap_or(false),
				game: is_game(&app, properties),
				app,
			})
		})
		.collect())
}

fn same_app(a: &str, b: &str) -> bool {
	strip_exe(a.trim()).to_lowercase() == strip_exe(b.trim()).to_lowercase()
}

/// Names of the applications that have a stream, without duplicates.
fn app_names(streams: &[Stream]) -> Vec<String> {
	streams
		.iter()
		.map(|stream| (stream.app.to_lowercase(), stream.app.clone()))
		.collect::<BTreeMap<_, _>>()
		.into_values()
		.collect()
}

/// The application that the settings refer to, whether or not it is playing.
fn configured_app(settings: &AppVolumeSettings, streams: &[Stream]) -> Option<String> {
	match settings.target {
		Target::App => {
			Some(strip_exe(settings.app.trim()).to_owned()).filter(|app| !app.is_empty())
		}
		// If there are several, prefer one that is not paused, then the one that started playing last.
		Target::Game => streams
			.iter()
			.filter(|stream| stream.game)
			.max_by_key(|stream| (!stream.paused, stream.index))
			.map(|stream| stream.app.clone()),
	}
}

#[derive(Clone, PartialEq, Debug)]
struct Display {
	name: String,
	/// Volume and whether it is muted, if the application has any streams.
	level: Option<(u32, bool)>,
	icon_name: Option<String>,
	game: bool,
}

impl Display {
	fn value(&self) -> String {
		match self.level {
			None => "Idle".to_owned(),
			Some((_, true)) => "Muted".to_owned(),
			Some((volume, false)) => format!("{volume}%"),
		}
	}
}

struct Entry {
	settings: AppVolumeSettings,
	/// Application chosen by tapping the touchscreen, until it stops playing.
	picked: Option<String>,
	shown: Option<Display>,
}

impl Entry {
	fn app(&self, streams: &[Stream]) -> Option<String> {
		self.picked
			.clone()
			.or_else(|| configured_app(&self.settings, streams))
	}

	/// Move on to the next application that is playing.
	fn pick_next(&mut self, streams: &[Stream]) {
		let names = app_names(streams);
		if names.is_empty() {
			return;
		}
		let current = self.app(streams);
		let next = current
			.and_then(|current| names.iter().position(|name| same_app(name, &current)))
			.map_or(0, |position| (position + 1) % names.len());
		let next = names[next].clone();
		let configured = configured_app(&self.settings, streams);
		self.picked = Some(next).filter(|next| !configured.is_some_and(|app| same_app(&app, next)));
	}

	fn display(&self, streams: &[Stream]) -> Display {
		let app = self.app(streams);
		let own = streams
			.iter()
			.filter(|stream| app.as_ref().is_some_and(|app| same_app(app, &stream.app)))
			.collect::<Vec<_>>();
		Display {
			name: own
				.first()
				.map(|stream| stream.app.clone())
				.or(app)
				.unwrap_or_else(|| {
					match self.settings.target {
						Target::App => "App Volume",
						Target::Game => "Game",
					}
					.to_owned()
				}),
			level: own
				.iter()
				.map(|stream| stream.volume)
				.max()
				.map(|volume| (volume, own.iter().all(|stream| stream.muted))),
			icon_name: own.iter().find_map(|stream| stream.icon_name.clone()),
			game: own.iter().any(|stream| stream.game)
				|| (self.picked.is_none() && self.settings.target == Target::Game),
		}
	}
}

#[derive(Default)]
struct State {
	streams: Vec<Stream>,
	entries: HashMap<InstanceId, Entry>,
}

static STATE: LazyLock<Mutex<State>> = LazyLock::new(Mutex::default);

fn pactl() -> Command {
	let mut command = Command::new("pactl");
	command
		.env("LC_ALL", "C.UTF-8")
		.stdin(Stdio::null())
		.kill_on_drop(true);
	command
}

async fn run_pactl(args: &[&str]) -> Result<String, anyhow::Error> {
	let output = pactl().args(args).output().await?;
	if !output.status.success() {
		anyhow::bail!(
			"pactl {}: {}",
			args.join(" "),
			String::from_utf8_lossy(&output.stderr).trim()
		);
	}
	Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

impl State {
	fn entry(&mut self, instance: &Instance, settings: &AppVolumeSettings) -> &mut Entry {
		let entry = self
			.entries
			.entry(instance.instance_id.clone())
			.or_insert_with(|| Entry {
				settings: settings.clone(),
				picked: None,
				shown: None,
			});
		entry.settings = settings.clone();
		entry
	}

	async fn refresh(&mut self) -> Result<(), anyhow::Error> {
		let names = app_names(&self.streams);
		self.streams = parse_streams(&run_pactl(&["-f", "json", "list", "sink-inputs"]).await?)?;
		for entry in self.entries.values_mut() {
			if let Some(picked) = &entry.picked
				&& !self
					.streams
					.iter()
					.any(|stream| same_app(picked, &stream.app))
			{
				entry.picked = None;
			}
		}
		if names != app_names(&self.streams) {
			for id in self.entries.keys() {
				if let Some(instance) = get_instance(id.clone()).await {
					self.send_apps(&instance).await?;
				}
			}
		}
		Ok(())
	}

	async fn send_apps(&self, instance: &Instance) -> OpenActionResult<()> {
		instance
			.send_to_property_inspector(
				json!({ "event": "updateApps", "apps": app_names(&self.streams) }),
			)
			.await
	}

	/// Show the current levels, where they have changed.
	async fn render(&mut self) -> OpenActionResult<()> {
		for (id, entry) in &mut self.entries {
			let display = entry.display(&self.streams);
			if entry.shown.as_ref() == Some(&display) {
				continue;
			}
			let Some(instance) = get_instance(id.clone()).await else {
				continue;
			};
			if instance.controller == "Encoder" {
				let (volume, muted) = display.level.unwrap_or((0, false));
				instance
					.set_feedback(&json!({
						"title": display.name,
						"icon": icon(&display),
						"value": display.value(),
						"indicator": {
							"value": volume.min(100),
							"bar_bg_c": "#333333",
							"bar_fill_c": if muted { "#707070" } else { "#ffffff" },
						},
					}))
					.await?;
			} else {
				instance
					.set_title(Some(format!("{}\n{}", display.name, display.value())), None)
					.await?;
			}
			entry.shown = Some(display);
		}
		Ok(())
	}

	fn own_streams<'a>(&'a mut self, id: &str) -> Vec<&'a mut Stream> {
		let app = self
			.entries
			.get(id)
			.and_then(|entry| entry.app(&self.streams));
		self.streams
			.iter_mut()
			.filter(|stream| app.as_ref().is_some_and(|app| same_app(app, &stream.app)))
			.collect()
	}

	async fn change_volume(&mut self, id: &str, change: i32) {
		let mut streams = self.own_streams(id);
		let Some(current) = streams.iter().map(|stream| stream.volume).max() else {
			return;
		};
		// Do not go above 100%, but do not jump down if something else already did.
		let volume = (current as i32 + change).clamp(0, current.max(100) as i32) as u32;
		for stream in &mut streams {
			let (index, level) = (stream.index.to_string(), format!("{volume}%"));
			match run_pactl(&["set-sink-input-volume", &index, &level]).await {
				Ok(_) => stream.volume = volume,
				Err(error) => log::warn!("Failed to set volume: {error}"),
			}
		}
	}

	async fn toggle_mute(&mut self, id: &str) {
		let mut streams = self.own_streams(id);
		let mute = !streams.iter().all(|stream| stream.muted);
		for stream in &mut streams {
			let index = stream.index.to_string();
			match run_pactl(&["set-sink-input-mute", &index, if mute { "1" } else { "0" }]).await {
				Ok(_) => stream.muted = mute,
				Err(error) => log::warn!("Failed to mute: {error}"),
			}
		}
	}
}

/// Find the icon of an application in the places where most are installed.
fn find_app_icon(name: &str) -> Option<PathBuf> {
	if name.is_empty() || name.contains('/') {
		return None;
	}
	let mut roots = vec![PathBuf::from("/usr/share/icons/hicolor")];
	if let Some(home) = std::env::home_dir() {
		roots.insert(0, home.join(".local/share/icons/hicolor"));
	}
	// Chromium-based browsers report "brave-browser", but the icon can be called "brave-desktop" or "brave".
	let base = name.trim_end_matches("-browser");
	for name in [
		name.to_owned(),
		name.to_lowercase(),
		format!("{base}-desktop"),
		base.to_owned(),
	] {
		for root in &roots {
			for size in ["128x128", "96x96", "64x64", "256x256", "48x48"] {
				let path = root.join(size).join("apps").join(format!("{name}.png"));
				if path.is_file() {
					return Some(path);
				}
			}
		}
	}
	None
}

const GAME_ICON: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" width="96" height="96" viewBox="0 0 24 24" fill="none" stroke="#fff" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M6 11h4M8 9v4M15 12h.01M18 10h.01"/><path d="M17.32 5H6.68a4 4 0 0 0-3.978 3.59l-.017.152C2.604 9.416 2 14.456 2 16a3 3 0 0 0 3 3c1 0 1.5-.5 2-1l1.414-1.414A2 2 0 0 1 9.828 16h4.344a2 2 0 0 1 1.414.586L17 18c.5.5 1 1 2 1a3 3 0 0 0 3-3c0-1.545-.604-6.584-.685-7.258q-.01-.075-.017-.151A4 4 0 0 0 17.32 5"/></svg>"##;
const APP_ICON: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" width="96" height="96" viewBox="0 0 24 24" fill="none" stroke="#fff" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M11 4.702a.705.705 0 0 0-1.203-.498L6.413 7.587A1.4 1.4 0 0 1 5.416 8H3a1 1 0 0 0-1 1v6a1 1 0 0 0 1 1h2.416a1.4 1.4 0 0 1 .997.413l3.383 3.384A.705.705 0 0 0 11 19.298z"/><path d="M16 9a5 5 0 0 1 0 6"/><path d="M19.364 18.364a9 9 0 0 0 0-12.728"/></svg>"##;

fn icon(display: &Display) -> String {
	let fallback = if display.game { GAME_ICON } else { APP_ICON };
	display
		.icon_name
		.as_deref()
		.into_iter()
		.chain([display.name.as_str()])
		.find_map(find_app_icon)
		.and_then(|path| std::fs::read(path).ok())
		.map_or_else(
			|| fallback.to_owned(),
			|data| {
				use base64::Engine;
				let data = base64::engine::general_purpose::STANDARD.encode(data);
				format!("data:image/png;base64,{data}")
			},
		)
}

/// Notify whenever a playback stream appears, changes or goes away.
async fn subscribe(changed: &Notify) -> Result<(), anyhow::Error> {
	let mut child = pactl().arg("subscribe").stdout(Stdio::piped()).spawn()?;
	let Some(stdout) = child.stdout.take() else {
		anyhow::bail!("no output");
	};
	changed.notify_one();
	let mut lines = BufReader::new(stdout).lines();
	while let Some(line) = lines.next_line().await? {
		// Running pactl causes events about clients, so reacting to those would never end.
		if line.contains("on sink-input ") {
			changed.notify_one();
		}
	}
	anyhow::bail!("the connection to the audio server was lost")
}

fn start_watching() {
	static START: Once = Once::new();
	static CHANGED: Notify = Notify::const_new();
	START.call_once(|| {
		tokio::spawn(async {
			loop {
				if let Err(error) = subscribe(&CHANGED).await {
					log::warn!("Failed to watch audio streams: {error}");
				}
				tokio::time::sleep(Duration::from_secs(5)).await;
			}
		});
		tokio::spawn(async {
			loop {
				CHANGED.notified().await;
				// Changes tend to come in bursts.
				tokio::time::sleep(Duration::from_millis(50)).await;
				let mut state = STATE.lock().await;
				if let Err(error) = state.refresh().await {
					log::warn!("Failed to list audio streams: {error}");
				}
				if let Err(error) = state.render().await {
					log::warn!("Failed to show volume: {error}");
				}
			}
		});
	});
}

pub struct AppVolumeAction;
#[async_trait]
impl Action for AppVolumeAction {
	const UUID: &'static str = "com.amansprojects.starterpack.appvolume";
	type Settings = AppVolumeSettings;

	async fn will_appear(
		&self,
		instance: &Instance,
		settings: &Self::Settings,
	) -> OpenActionResult<()> {
		start_watching();
		let mut state = STATE.lock().await;
		state.entry(instance, settings).shown = None;
		state.render().await
	}

	async fn will_disappear(
		&self,
		instance: &Instance,
		_settings: &Self::Settings,
	) -> OpenActionResult<()> {
		STATE.lock().await.entries.remove(&instance.instance_id);
		Ok(())
	}

	async fn did_receive_settings(
		&self,
		instance: &Instance,
		settings: &Self::Settings,
	) -> OpenActionResult<()> {
		let mut state = STATE.lock().await;
		state.entry(instance, settings).picked = None;
		state.render().await
	}

	async fn key_down(
		&self,
		instance: &Instance,
		settings: &Self::Settings,
	) -> OpenActionResult<()> {
		let mut state = STATE.lock().await;
		state.entry(instance, settings);
		let step = i32::from(settings.step);
		match settings.press {
			Press::Mute => state.toggle_mute(&instance.instance_id).await,
			Press::Up => state.change_volume(&instance.instance_id, step).await,
			Press::Down => state.change_volume(&instance.instance_id, -step).await,
		}
		state.render().await
	}

	async fn dial_down(
		&self,
		instance: &Instance,
		settings: &Self::Settings,
	) -> OpenActionResult<()> {
		let mut state = STATE.lock().await;
		state.entry(instance, settings);
		state.toggle_mute(&instance.instance_id).await;
		state.render().await
	}

	async fn dial_rotate(
		&self,
		instance: &Instance,
		settings: &Self::Settings,
		ticks: i16,
		_pressed: bool,
	) -> OpenActionResult<()> {
		let mut state = STATE.lock().await;
		state.entry(instance, settings);
		let change = i32::from(ticks) * i32::from(settings.step);
		state.change_volume(&instance.instance_id, change).await;
		state.render().await
	}

	async fn touch_tap(
		&self,
		instance: &Instance,
		settings: &Self::Settings,
		_position: (u16, u16),
		hold: bool,
	) -> OpenActionResult<()> {
		let mut state = STATE.lock().await;
		let streams = state.streams.clone();
		let entry = state.entry(instance, settings);
		if hold {
			entry.picked = None;
		} else {
			entry.pick_next(&streams);
		}
		state.render().await
	}

	async fn property_inspector_did_appear(
		&self,
		instance: &Instance,
		_settings: &Self::Settings,
	) -> OpenActionResult<()> {
		STATE.lock().await.send_apps(instance).await
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	fn stream(index: u64, app: &str, game: bool, paused: bool) -> Stream {
		Stream {
			index,
			app: app.to_owned(),
			icon_name: None,
			volume: 50,
			muted: false,
			paused,
			game,
		}
	}

	fn entry(settings: AppVolumeSettings) -> Entry {
		Entry {
			settings,
			picked: None,
			shown: None,
		}
	}

	#[test]
	fn names() {
		let name = |name: &str, binary: &str| {
			app_name(&json!({ "application.name": name, "application.process.binary": binary }))
		};
		assert_eq!(name("Brave", "brave"), "Brave");
		assert_eq!(name("Wow.exe", "wine64-preloader"), "Wow");
		assert_eq!(name("PipeWire ALSA [clamp]", "clamp"), "clamp");
		assert_eq!(name("SDL Application", "factorio"), "factorio");
		assert_eq!(name("é.x", ""), "é.x");
		assert_eq!(app_name(&json!({})), "Unknown");
	}

	#[test]
	fn games() {
		let game = |name: &str, binary: &str| {
			let properties =
				json!({ "application.name": name, "application.process.binary": binary });
			is_game(&app_name(&properties), &properties)
		};
		assert!(game("PathOfExile.exe", "wine64-preloader"));
		assert!(game("World of Warcraft", "wine64-preloader"));
		assert!(!game("Battle.net.exe", "Battle.net.exe"));
		assert!(!game("WowVoiceProxy.exe", "wine64-preloader"));
		assert!(!game("Brave", "brave"));
	}

	#[test]
	fn parsing() {
		let output = json!([{
			"index": 7, "mute": true, "corked": false,
			"volume": { "front-left": { "value_percent": "40%" }, "front-right": { "value_percent": "83%" } },
			"properties": { "application.name": "Brave", "application.icon_name": "brave-browser" }
		}]);
		let streams = parse_streams(&output.to_string()).unwrap();
		assert_eq!(streams.len(), 1);
		assert_eq!((streams[0].volume, streams[0].muted), (83, true));
	}

	#[test]
	fn current_game() {
		let settings = AppVolumeSettings {
			target: Target::Game,
			..Default::default()
		};
		let streams = [
			stream(1, "Old", true, false),
			stream(2, "New", true, false),
			stream(3, "Paused", true, true),
			stream(4, "Brave", false, false),
		];
		assert_eq!(configured_app(&settings, &streams).as_deref(), Some("New"));
		assert_eq!(configured_app(&settings, &streams[3..]), None);
	}

	#[test]
	fn picking() {
		let mut entry = entry(AppVolumeSettings {
			app: "brave".to_owned(),
			..Default::default()
		});
		entry.pick_next(&[]);
		assert_eq!(entry.picked, None);
		let streams = [
			stream(1, "Brave", false, false),
			stream(2, "Brave", false, false),
			stream(3, "Wow", true, false),
		];
		entry.pick_next(&streams);
		assert_eq!(entry.picked.as_deref(), Some("Wow"));
		entry.pick_next(&streams);
		assert_eq!(entry.picked, None);
		assert_eq!(entry.display(&streams).name, "Brave");
	}
}
