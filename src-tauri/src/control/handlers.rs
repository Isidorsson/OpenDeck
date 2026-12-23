use super::{presets, tools::ICONS};

use crate::events::frontend::{instances, profiles::set_selected_profile};
use crate::events::{inbound, outbound};
use crate::shared::{Action, ActionContext, ActionInstance, CATEGORIES, Context, DEVICES, DeviceInfo, FontSize, initialise_encoder_layout};
use crate::store::profiles::{acquire_locks_mut, get_device_profiles, get_slot_mut, save_profile_now};

use std::path::PathBuf;

use anyhow::{Context as _, bail};
use base64::Engine;
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::{Map, Value, json};
use tauri::{Emitter, Manager};

const STARTER_PACK: &str = "com.amansprojects.starterpack.sdPlugin";
const RUN_COMMAND: &str = "com.amansprojects.starterpack.runcommand";

const BLANK_ICON: &str = "opendeck/icons/blank.svg";

pub async fn call(tool: &str, arguments: Value) -> Result<Value, anyhow::Error> {
	match tool {
		"list_devices" => list_devices().await,
		"get_layout" => get_layout(parse(arguments)?).await,
		"list_actions" => list_actions(parse(arguments)?).await,
		"add_preset" => add_preset(parse(arguments)?).await,
		"add_button" => add_button(parse(arguments)?).await,
		"update_button" => update_button(parse(arguments)?).await,
		"move_button" => move_button(parse(arguments)?).await,
		"remove_button" => remove_button(parse(arguments)?).await,
		"press_button" => press_button(parse(arguments)?).await,
		"switch_profile" => switch_profile(parse(arguments)?).await,
		_ => bail!("unknown tool {tool:?}"),
	}
}

fn parse<T: DeserializeOwned>(arguments: Value) -> Result<T, anyhow::Error> {
	serde_json::from_value(arguments).context("invalid arguments")
}

/// Tell the frontend to load the profile again. The frontend also draws the images shown on the device.
fn profile_changed(device: &str) -> Result<(), anyhow::Error> {
	let app = crate::APP_HANDLE.get().context("the application is still starting")?;
	app.get_webview_window("main").context("main window not found")?.emit("profile_changed", device)?;
	Ok(())
}

// Slots

fn kind_name(controller: &str) -> &'static str {
	match controller {
		"Encoder" => "dial",
		"Infobar" => "infobar",
		_ => "key",
	}
}

fn kind_names(controllers: &[String]) -> String {
	controllers.iter().map(|controller| kind_name(controller)).collect::<Vec<_>>().join(" or ")
}

fn slot_name(device: &DeviceInfo, controller: &str, position: u8) -> String {
	match controller {
		"Encoder" => format!("dial{}", position + 1),
		"Infobar" => format!("infobar{}", position + 1),
		_ => {
			let keys = device.rows * device.columns;
			if position >= keys {
				format!("touch{}", position - keys + 1)
			} else {
				format!("{}{}", (b'A' + position / device.columns) as char, position % device.columns + 1)
			}
		}
	}
}

fn slots(device: &DeviceInfo, controller: &'static str) -> impl Iterator<Item = (&'static str, u8)> {
	let count = match controller {
		"Encoder" => device.encoders,
		"Infobar" => device.infobars,
		_ => device.rows * device.columns + device.touchpoints,
	};
	(0..count).map(move |position| (controller, position))
}

fn all_slots(device: &DeviceInfo) -> impl Iterator<Item = (&'static str, u8)> {
	slots(device, "Keypad").chain(slots(device, "Encoder")).chain(slots(device, "Infobar"))
}

fn parse_slot(device: &DeviceInfo, name: &str) -> Result<(&'static str, u8), anyhow::Error> {
	let normalised = name.to_lowercase().replace([' ', '-', '_'], "").replace("encoder", "dial");
	all_slots(device)
		.find(|(controller, position)| slot_name(device, controller, *position).to_lowercase() == normalised)
		.with_context(|| {
			let names = all_slots(device).map(|(controller, position)| slot_name(device, controller, position)).collect::<Vec<_>>();
			format!("{} has no slot {name:?}; its slots are {}", device.name, names.join(", "))
		})
}

// Devices

fn normalise_name(name: &str) -> String {
	name.to_lowercase().replace('+', "plus").chars().filter(|c| c.is_alphanumeric()).collect()
}

/// Find a device by its ID or name. If neither is given, there must be only one that has any of the given controllers.
fn find_device(query: Option<&str>, controllers: &[String]) -> Result<DeviceInfo, anyhow::Error> {
	let mut devices = DEVICES.iter().map(|device| device.value().clone()).collect::<Vec<_>>();
	devices.sort_by(|a, b| a.id.cmp(&b.id));
	if devices.is_empty() {
		bail!("no devices are connected");
	}
	let describe = |devices: &[DeviceInfo]| devices.iter().map(|device| format!("{} ({})", device.name, device.id)).collect::<Vec<_>>().join(", ");
	let all = describe(&devices);

	if let Some(query) = query {
		if let Some(device) = devices.iter().find(|device| device.id == query) {
			return Ok(device.clone());
		}
		let query_name = normalise_name(query);
		if query_name.is_empty() {
			bail!("no device matches {query:?}; connected devices: {all}");
		}
		let exact = devices.iter().filter(|device| normalise_name(&device.name) == query_name).cloned().collect::<Vec<_>>();
		devices = if exact.is_empty() {
			devices.into_iter().filter(|device| normalise_name(&device.name).contains(&query_name)).collect()
		} else {
			exact
		};
		return match devices.as_slice() {
			[] => bail!("no device matches {query:?}; connected devices: {all}"),
			[device] => Ok(device.clone()),
			_ => bail!("{query:?} matches several devices; specify the ID of one: {}", describe(&devices)),
		};
	}

	if !controllers.is_empty() {
		devices.retain(|device| all_slots(device).any(|(controller, _)| controllers.iter().any(|c| c == controller)));
	}
	match devices.as_slice() {
		[] => bail!("no connected device has a {}; connected devices: {all}", kind_names(controllers)),
		[device] => Ok(device.clone()),
		_ => bail!("several devices are suitable; specify one: {}", describe(&devices)),
	}
}

async fn context_for(device: &DeviceInfo, slot: &str) -> Result<Context, anyhow::Error> {
	let (controller, position) = parse_slot(device, slot)?;
	Ok(Context {
		device: device.id.clone(),
		profile: acquire_locks_mut().await.device_stores.get_selected_profile(&device.id)?,
		controller: controller.to_owned(),
		position,
	})
}

async fn instance_at(context: &Context) -> Result<Option<ActionInstance>, anyhow::Error> {
	Ok(get_slot_mut(context, &mut acquire_locks_mut().await).await?.clone())
}

// Reading

async fn list_devices() -> Result<Value, anyhow::Error> {
	let mut devices = DEVICES.iter().map(|device| device.value().clone()).collect::<Vec<_>>();
	devices.sort_by(|a, b| a.id.cmp(&b.id));
	let mut locks = acquire_locks_mut().await;
	let devices = devices
		.iter()
		.map(|device| {
			Ok(json!({
				"id": device.id,
				"name": device.name,
				"key_rows": device.rows,
				"key_columns": device.columns,
				"slots": all_slots(device).map(|(controller, position)| slot_name(device, controller, position)).collect::<Vec<_>>(),
				"selected_profile": locks.device_stores.get_selected_profile(&device.id)?,
				"profiles": get_device_profiles(&device.id)?
			}))
		})
		.collect::<Result<Vec<_>, anyhow::Error>>()?;
	Ok(json!({ "devices": devices }))
}

fn describe_instance(instance: &ActionInstance) -> Value {
	let mut value = json!({
		"action": instance.action.name,
		"uuid": instance.action.uuid,
		"settings": instance.settings
	});
	if let Some(state) = instance.states.get(instance.current_state as usize) {
		value["title"] = json!(state.text_override.as_ref().filter(|text| !text.is_empty()).unwrap_or(&state.text));
		value["custom_icon"] = json!(state.image_override.is_some());
	}
	if let Some(children) = &instance.children {
		value["children"] = children.iter().map(describe_instance).collect();
	}
	value
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct GetLayout {
	device: Option<String>,
}

async fn get_layout(arguments: GetLayout) -> Result<Value, anyhow::Error> {
	let device = find_device(arguments.device.as_deref(), &[])?;
	let mut locks = acquire_locks_mut().await;
	let profile = locks.device_stores.get_selected_profile(&device.id)?;

	let mut used = Map::new();
	let mut free = vec![];
	for (controller, position) in all_slots(&device) {
		let context = Context {
			device: device.id.clone(),
			profile: profile.clone(),
			controller: controller.to_owned(),
			position,
		};
		let name = slot_name(&device, controller, position);
		match get_slot_mut(&context, &mut locks).await? {
			Some(instance) => {
				used.insert(name, describe_instance(instance));
			}
			None => free.push(name),
		}
	}
	Ok(json!({ "device": device.id, "name": device.name, "profile": profile, "used": used, "free": free }))
}

/// Settings of the built-in actions. Other plugins do not describe theirs.
fn settings_help(uuid: &str) -> Option<Value> {
	Some(match uuid {
		RUN_COMMAND => json!({
			"down": "shell command to run on press (string)",
			"up": "shell command to run on release (string)",
			"rotate": "shell command to run when the dial turns; every %d is replaced by the signed number of ticks, e.g. -2 (string)",
			"show": "show the command's output as the title, unless a title is set (boolean)",
			"file": "path to write the command's output to (string)"
		}),
		"com.amansprojects.starterpack.openurl" => json!({
			"down": "URL to open on press (string)",
			"up": "URL to open on release (string)",
			"anticlockwise": "URL to open when the dial turns anticlockwise (string)",
			"clockwise": "URL to open when the dial turns clockwise (string)"
		}),
		"com.amansprojects.starterpack.inputsimulation" => json!({
			"format": "each setting is a string holding a RON list of enigo tokens, e.g. [Key(Control,Press),Key(Unicode('c'),Click),Key(Control,Release)] or [Text(\"hello\")]",
			"down": "input on press (string)",
			"up": "input on release (string)",
			"anticlockwise": "input for each anticlockwise tick of the dial (string)",
			"clockwise": "input for each clockwise tick of the dial (string)"
		}),
		"com.amansprojects.starterpack.switchprofile" => json!({
			"device": "ID of the device to switch, by default the one the button is on (string)",
			"profile": "profile to select on press (string)",
			"anticlockwise": "profile to select when the dial turns anticlockwise (string)",
			"clockwise": "profile to select when the dial turns clockwise (string)"
		}),
		"com.amansprojects.starterpack.devicebrightness" => json!({
			"action": "what a press does: set, increase or decrease (string); turning a dial always adjusts the brightness",
			"value": "percentage to set or change the brightness by (integer)"
		}),
		"com.amansprojects.starterpack.appvolume" => json!({
			"target": "app, or game for whichever game is playing (string)",
			"app": "name of the app as the audio server knows it, e.g. Brave; web apps have the name of their browser (string)",
			"press": "what pressing a key does: mute, up or down (string); turning a dial changes the volume, pressing it mutes, and tapping its screen switches to the next app that is playing",
			"step": "percentage to change the volume by, by default 5 (integer)"
		}),
		_ => return None,
	})
}

/// Whether the action consists of other actions, which cannot be edited with these tools yet.
fn is_parent(uuid: &str) -> bool {
	matches!(uuid, "opendeck.multiaction" | "opendeck.toggleaction")
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ListActions {
	query: Option<String>,
}

async fn list_actions(arguments: ListActions) -> Result<Value, anyhow::Error> {
	let query = arguments.query.unwrap_or_default().to_lowercase();
	let categories = CATEGORIES.read().await;
	let mut actions = categories
		.values()
		.flat_map(|category| &category.actions)
		.filter(|action| action.visible_in_action_list && !is_parent(&action.uuid))
		.filter(|action| [&action.name, &action.uuid, &action.tooltip].iter().any(|text| text.to_lowercase().contains(&query)))
		.collect::<Vec<_>>();
	actions.sort_by(|a, b| a.uuid.cmp(&b.uuid));

	let actions = actions
		.into_iter()
		.map(|action| {
			let mut value = json!({
				"uuid": action.uuid,
				"name": action.name,
				"description": action.tooltip,
				"works_in": action.controllers.iter().map(|controller| kind_name(controller)).collect::<Vec<_>>()
			});
			match settings_help(&action.uuid) {
				Some(help) => value["settings"] = help,
				None => value["property_inspector"] = json!(action.property_inspector),
			}
			value
		})
		.collect::<Vec<_>>();
	Ok(json!({ "actions": actions }))
}

// Appearance

#[derive(Default)]
struct Appearance {
	title: Option<String>,
	icon: Option<String>,
	title_position: Option<String>,
	title_size: Option<u16>,
	title_colour: Option<String>,
	background_colour: Option<String>,
}

fn check_colour(colour: &str) -> Result<(), anyhow::Error> {
	if colour.len() == 7 && colour.starts_with('#') && colour[1..].bytes().all(|b| b.is_ascii_hexdigit()) {
		Ok(())
	} else {
		bail!("invalid colour {colour:?}; use #RRGGBB");
	}
}

/// Convert an icon argument to an image that can be stored in an action state.
fn load_icon(icon: &str) -> Result<String, anyhow::Error> {
	let icon = icon.trim();
	let encode = |mime: &str, data: &[u8]| format!("data:image/{mime};base64,{}", base64::engine::general_purpose::STANDARD.encode(data));

	if ICONS.contains(&icon) {
		return Ok(format!("opendeck/icons/{icon}.svg"));
	}
	if icon.starts_with("<svg") || icon.starts_with("<?xml") {
		return Ok(encode("svg+xml", icon.as_bytes()));
	}

	let path = match icon.strip_prefix("~/") {
		Some(rest) => std::env::home_dir().context("home directory not found")?.join(rest),
		None => PathBuf::from(icon),
	};
	if !path.is_absolute() {
		bail!("unknown icon {icon:?}; use a built-in icon ({}), an absolute path or SVG markup", ICONS.join(", "));
	}
	let mime = match path.extension().and_then(|extension| extension.to_str()).map(str::to_lowercase).as_deref() {
		Some("svg") => "svg+xml",
		Some("png") => "png",
		Some("jpg" | "jpeg") => "jpeg",
		Some("gif") => "gif",
		Some("webp") => "webp",
		_ => bail!("unsupported icon type; use an SVG, PNG, JPEG, GIF or WebP file"),
	};
	let data = std::fs::read(&path).with_context(|| format!("failed to read icon {}", path.display()))?;
	Ok(encode(mime, &data))
}

impl Appearance {
	/// Check the values and load the icon, so that `apply` cannot fail halfway through a change.
	fn prepare(mut self) -> Result<Self, anyhow::Error> {
		for colour in [&self.title_colour, &self.background_colour].into_iter().flatten() {
			check_colour(colour)?;
		}
		if let Some(position) = &self.title_position
			&& !matches!(position.as_str(), "top" | "middle" | "bottom")
		{
			bail!("invalid title_position {position:?}; use top, middle or bottom");
		}
		if self.title_size.is_some_and(|size| !(1..=100).contains(&size)) {
			bail!("title_size must be between 1 and 100");
		}
		if let Some(icon) = &mut self.icon
			&& !icon.is_empty()
		{
			*icon = load_icon(icon)?;
		}
		Ok(self)
	}

	fn apply(&self, instance: &mut ActionInstance) {
		for state in &mut instance.states {
			if let Some(title) = &self.title {
				state.text_override = Some(title.clone()).filter(|title| !title.is_empty());
				if !title.is_empty() {
					state.show = true;
				}
			}
			if let Some(icon) = &self.icon {
				state.image_override = Some(icon.clone()).filter(|icon| !icon.is_empty());
			}
			if let Some(position) = &self.title_position {
				state.alignment = position.clone();
			}
			if let Some(size) = self.title_size {
				state.size = FontSize(size);
			}
			if let Some(colour) = &self.title_colour {
				state.colour = colour.clone();
			}
			if let Some(colour) = &self.background_colour {
				state.background_colour = colour.clone();
				// The default icons of the built-in actions are opaque and would cover the background.
				if state.image_override.is_none() && instance.action.plugin == STARTER_PACK {
					state.image_override = Some(BLANK_ICON.to_owned());
				}
			}
		}
	}
}

// Editing

struct NewInstance {
	action: Action,
	controllers: Vec<String>,
	device: Option<String>,
	slot: Option<String>,
	replace: bool,
	settings: Map<String, Value>,
	/// Shown until the action sets a title itself.
	initial_title: Option<String>,
	appearance: Appearance,
}

async fn find_action(uuid: &str) -> Result<Action, anyhow::Error> {
	if is_parent(uuid) {
		bail!("multi actions and toggle actions can only be edited in the OpenDeck window; a single Run Command action can run several commands");
	}
	let categories = CATEGORIES.read().await;
	categories
		.values()
		.flat_map(|category| &category.actions)
		.find(|action| action.uuid == uuid)
		.cloned()
		.with_context(|| format!("no installed plugin provides the action {uuid:?}; use list_actions to see what is available"))
}

async fn add_instance(new: NewInstance) -> Result<Value, anyhow::Error> {
	let device = find_device(new.device.as_deref(), &new.controllers)?;
	let supports = |controller: &str| new.controllers.iter().any(|c| c == controller);
	let requested = new.slot.as_deref().map(|slot| parse_slot(&device, slot)).transpose()?;
	if let Some((controller, position)) = requested
		&& !supports(controller)
	{
		bail!("{} does not work in slot {}", new.action.name, slot_name(&device, controller, position));
	}
	if requested.is_none() && !all_slots(&device).any(|(controller, _)| supports(controller)) {
		bail!("{} has no {}, which this needs", device.name, kind_names(&new.controllers));
	}

	let appearance = new.appearance.prepare()?;

	if new.replace
		&& let Some(slot) = &new.slot
		&& let Some(old) = instance_at(&context_for(&device, slot).await?).await?
	{
		instances::remove_instance(old.context).await?;
	}

	let mut locks = acquire_locks_mut().await;
	let mut context = Context {
		device: device.id.clone(),
		profile: locks.device_stores.get_selected_profile(&device.id)?,
		controller: String::new(),
		position: 0,
	};

	let candidates = match requested {
		Some(slot) => vec![slot],
		None => new.controllers.iter().flat_map(|controller| all_slots(&device).filter(move |(c, _)| c == controller)).collect(),
	};
	let mut free = None;
	for (controller, position) in candidates {
		context.controller = controller.to_owned();
		context.position = position;
		match get_slot_mut(&context, &mut locks).await? {
			None => {
				free = Some(slot_name(&device, controller, position));
				break;
			}
			Some(existing) if requested.is_some() => bail!(
				"slot {} already contains {}; choose another slot, or set replace if the user wants to overwrite it",
				slot_name(&device, controller, position),
				existing.action.name
			),
			Some(_) => {}
		}
	}
	let slot = free.with_context(|| format!("profile {} of {} has no free slot that this works in", context.profile, device.name))?;

	let mut action = new.action;
	if context.controller == "Encoder" {
		let _ = initialise_encoder_layout(&mut action, None);
	}
	let mut instance = ActionInstance {
		context: ActionContext::from_context(context.clone(), 0),
		states: action.states.clone(),
		action,
		current_state: 0,
		settings: Value::Object(new.settings),
		children: None,
	};
	if let Some(title) = new.initial_title {
		for state in &mut instance.states {
			state.text = title.clone();
		}
	}
	appearance.apply(&mut instance);

	*get_slot_mut(&context, &mut locks).await? = Some(instance.clone());
	save_profile_now(&device.id, &mut locks).await?;
	drop(locks);

	let _ = outbound::will_appear::will_appear(&instance).await;
	profile_changed(&device.id)?;
	Ok(json!({ "device": device.id, "name": device.name, "profile": context.profile, "slot": slot, "button": describe_instance(&instance) }))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AddPreset {
	preset: String,
	step: Option<u8>,
	device: Option<String>,
	slot: Option<String>,
	#[serde(default)]
	replace: bool,
}

async fn add_preset(arguments: AddPreset) -> Result<Value, anyhow::Error> {
	let preset = presets::find(&arguments.preset)?;
	let step = arguments.step.unwrap_or(5);
	if !(1..=100).contains(&step) {
		bail!("step must be between 1 and 100");
	}
	let Value::Object(settings) = presets::settings(preset, step)? else { bail!("invalid preset") };
	add_instance(NewInstance {
		action: find_action(RUN_COMMAND).await?,
		controllers: preset.controllers.iter().map(|controller| (*controller).to_owned()).collect(),
		device: arguments.device,
		slot: arguments.slot,
		replace: arguments.replace,
		settings,
		initial_title: Some(preset.title.to_owned()),
		appearance: Appearance {
			icon: Some(preset.icon.to_owned()),
			title_position: Some("bottom".to_owned()),
			..Default::default()
		},
	})
	.await
}

// `deny_unknown_fields` cannot be combined with `flatten`, so the appearance is listed in full below.
macro_rules! with_appearance {
	(struct $name:ident { $($(#[$attribute:meta])* $field:ident: $type:ty,)* }) => {
		#[derive(Deserialize)]
		#[serde(deny_unknown_fields)]
		struct $name {
			$($(#[$attribute])* $field: $type,)*
			title: Option<String>,
			icon: Option<String>,
			title_position: Option<String>,
			title_size: Option<u16>,
			title_colour: Option<String>,
			background_colour: Option<String>,
		}

		impl $name {
			fn take_appearance(&mut self) -> Appearance {
				Appearance {
					title: self.title.take(),
					icon: self.icon.take(),
					title_position: self.title_position.take(),
					title_size: self.title_size.take(),
					title_colour: self.title_colour.take(),
					background_colour: self.background_colour.take(),
				}
			}
		}
	};
}

with_appearance! {
	struct AddButton {
		action: String,
		device: Option<String>,
		slot: Option<String>,
		#[serde(default)]
		replace: bool,
		#[serde(default)]
		settings: Map<String, Value>,
	}
}

async fn add_button(mut arguments: AddButton) -> Result<Value, anyhow::Error> {
	let mut appearance = arguments.take_appearance();
	// Built-in icons leave space for a title below them.
	if appearance.title_position.is_none() && appearance.icon.as_ref().is_some_and(|icon| !icon.is_empty()) {
		appearance.title_position = Some("bottom".to_owned());
	}
	let action = find_action(&arguments.action).await?;
	add_instance(NewInstance {
		controllers: action.controllers.clone(),
		action,
		device: arguments.device,
		slot: arguments.slot,
		replace: arguments.replace,
		settings: arguments.settings,
		initial_title: None,
		appearance,
	})
	.await
}

with_appearance! {
	struct UpdateButton {
		slot: String,
		device: Option<String>,
		#[serde(default)]
		settings: Map<String, Value>,
	}
}

async fn update_button(mut arguments: UpdateButton) -> Result<Value, anyhow::Error> {
	let appearance = arguments.take_appearance().prepare()?;
	let device = find_device(arguments.device.as_deref(), &[])?;
	let context = context_for(&device, &arguments.slot).await?;

	let mut locks = acquire_locks_mut().await;
	let instance = get_slot_mut(&context, &mut locks)
		.await?
		.as_mut()
		.with_context(|| format!("slot {} is empty; use add_button", arguments.slot))?;

	appearance.apply(instance);
	if !arguments.settings.is_empty() {
		if !instance.settings.is_object() {
			instance.settings = Value::Object(Map::new());
		}
		let settings = instance.settings.as_object_mut().unwrap();
		for (key, value) in arguments.settings {
			if value.is_null() {
				settings.remove(&key);
			} else {
				settings.insert(key, value);
			}
		}
		let _ = outbound::settings::did_receive_settings(instance, false).await;
		let _ = outbound::settings::did_receive_settings(instance, true).await;
	}
	let instance = instance.clone();
	save_profile_now(&device.id, &mut locks).await?;
	drop(locks);

	let _ = outbound::states::title_parameters_did_change(&instance, instance.current_state).await;
	profile_changed(&device.id)?;
	Ok(json!({ "device": device.id, "name": device.name, "profile": context.profile, "slot": arguments.slot, "button": describe_instance(&instance) }))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct MoveButton {
	from: String,
	to: String,
	device: Option<String>,
}

async fn move_button(arguments: MoveButton) -> Result<Value, anyhow::Error> {
	let device = find_device(arguments.device.as_deref(), &[])?;
	let source = context_for(&device, &arguments.from).await?;
	let destination = context_for(&device, &arguments.to).await?;
	if source.controller != destination.controller {
		bail!("cannot move between keys and dials");
	}
	if instance_at(&source).await?.is_none() {
		bail!("slot {} is empty", arguments.from);
	}
	if let Some(existing) = instance_at(&destination).await? {
		bail!("slot {} already contains {}", arguments.to, existing.action.name);
	}
	if instances::move_instance(source, destination, false).await?.is_none() {
		bail!("the slots changed while moving; try again");
	}
	profile_changed(&device.id)?;
	Ok(json!({ "device": device.id, "name": device.name, "moved_from": arguments.from, "moved_to": arguments.to }))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RemoveButton {
	slot: String,
	device: Option<String>,
}

async fn remove_button(arguments: RemoveButton) -> Result<Value, anyhow::Error> {
	let device = find_device(arguments.device.as_deref(), &[])?;
	let context = context_for(&device, &arguments.slot).await?;
	let instance = instance_at(&context).await?.with_context(|| format!("slot {} is already empty", arguments.slot))?;
	let removed = describe_instance(&instance);
	instances::remove_instance(instance.context).await?;
	profile_changed(&device.id)?;
	Ok(json!({ "device": device.id, "name": device.name, "slot": arguments.slot, "removed": removed }))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PressButton {
	slot: String,
	device: Option<String>,
	ticks: Option<i16>,
}

async fn press_button(arguments: PressButton) -> Result<Value, anyhow::Error> {
	let device = find_device(arguments.device.as_deref(), &[])?;
	let context = context_for(&device, &arguments.slot).await?;
	if instance_at(&context).await?.is_none() {
		bail!("slot {} is empty", arguments.slot);
	}
	match arguments.ticks {
		None => instances::trigger_virtual_press(context).await?,
		Some(ticks) if context.controller == "Encoder" && ticks != 0 && ticks.abs() <= 100 => {
			inbound::devices::encoder_change(inbound::PayloadEvent {
				payload: inbound::devices::TicksPayload {
					device: context.device,
					position: context.position,
					ticks,
				},
			})
			.await?
		}
		Some(_) => bail!("ticks must be between -100 and 100, not 0, and can only be used with a dial"),
	}
	Ok(json!({ "device": device.id, "name": device.name, "slot": arguments.slot, "ticks": arguments.ticks }))
}

/// The same rule that the profile manager uses. Other characters could escape the profiles directory or break contexts.
fn valid_profile_name(name: &str) -> bool {
	let parts = name.split('/').collect::<Vec<_>>();
	parts.len() <= 2 && parts.iter().all(|part| !part.is_empty() && part.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b' ')))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SwitchProfile {
	profile: String,
	device: Option<String>,
	#[serde(default)]
	create: bool,
}

async fn switch_profile(arguments: SwitchProfile) -> Result<Value, anyhow::Error> {
	let device = find_device(arguments.device.as_deref(), &[])?;
	let profiles = get_device_profiles(&device.id)?;
	let exists = profiles.contains(&arguments.profile);
	if !exists {
		if !arguments.create {
			bail!("{} has no profile {:?}; its profiles are {}", device.name, arguments.profile, profiles.join(", "));
		}
		if !valid_profile_name(&arguments.profile) {
			bail!("invalid profile name; use letters, digits, spaces and underscores, optionally as \"folder/name\"");
		}
	}
	let selected = acquire_locks_mut().await.device_stores.get_selected_profile(&device.id)?;
	if selected != arguments.profile {
		set_selected_profile(device.id.clone(), arguments.profile.clone()).await?;
		profile_changed(&device.id)?;
	}
	Ok(json!({ "device": device.id, "name": device.name, "selected_profile": arguments.profile, "created": !exists }))
}

#[cfg(test)]
mod tests {
	use super::*;

	fn device(name: &str, rows: u8, columns: u8, encoders: u8, touchpoints: u8, infobars: u8) -> DeviceInfo {
		DeviceInfo {
			id: name.to_owned(),
			plugin: String::new(),
			name: name.to_owned(),
			rows,
			columns,
			encoders,
			touchpoints,
			infobars,
			r#type: 0,
		}
	}

	#[test]
	fn slot_names_round_trip() {
		for device in [device("plus", 2, 4, 4, 0, 0), device("neo", 2, 4, 0, 2, 1), device("xl", 4, 8, 0, 0, 0), device("pedal", 1, 3, 0, 0, 0)] {
			for (controller, position) in all_slots(&device) {
				assert_eq!(parse_slot(&device, &slot_name(&device, controller, position)).unwrap(), (controller, position));
			}
		}
	}

	#[test]
	fn slots_match_the_window() {
		let plus = device("plus", 2, 4, 4, 0, 0);
		assert_eq!(parse_slot(&plus, "a1").unwrap(), ("Keypad", 0));
		assert_eq!(parse_slot(&plus, "B4").unwrap(), ("Keypad", 7));
		assert_eq!(parse_slot(&plus, "Dial 2").unwrap(), ("Encoder", 1));
		assert!(parse_slot(&plus, "C1").is_err());
		assert!(parse_slot(&plus, "dial5").is_err());
		assert_eq!(parse_slot(&device("neo", 2, 4, 0, 2, 1), "touch2").unwrap(), ("Keypad", 9));
	}

	#[test]
	fn profile_names_cannot_escape() {
		assert!(valid_profile_name("Default") && valid_profile_name("Work/My profile_2"));
		for name in ["", "..", "../x", "/x", "x/", "a/b/c", "a.b"] {
			assert!(!valid_profile_name(name), "{name}");
		}
	}

	#[test]
	fn device_names_match_spoken_names() {
		assert_eq!(normalise_name("Stream Deck +"), normalise_name("stream deck plus"));
	}
}
