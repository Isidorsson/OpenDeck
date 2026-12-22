//! Descriptions of the tools, used for both the MCP tool list and the command line help.

use super::presets::PRESETS;

use serde_json::{Map, Value, json};

pub const INSTRUCTIONS: &str = "Edits the user's stream controllers (such as an Elgato Stream Deck) in the running OpenDeck application. \
Changes appear on the hardware immediately and always apply to the device's selected profile. \
Prefer add_preset for volume, mute, microphone and media controls. For anything else use add_button, normally with the Run Command, Open URL or Simulate Input action; \
call list_actions first to get the action's UUID and settings. \
Slots are named like in the application: keys are A1, A2, B1 (row letter, column number), dials are dial1, dial2, touch points are touch1, and the Stream Deck Neo's display is infobar1. \
Leave out the slot to use the first free one. Give new buttons an icon that suits them and a short title. Do not replace or remove existing buttons unless the user asked for it.";

/// Lucide icons shipped in `static/icons`.
pub const ICONS: &[&str] = &[
	"app-window",
	"bell",
	"blank",
	"bot",
	"calendar",
	"camera",
	"clock",
	"code",
	"download",
	"file-text",
	"folder",
	"gamepad-2",
	"globe",
	"headphones",
	"heart",
	"house",
	"image",
	"keyboard",
	"lightbulb",
	"lock",
	"mail",
	"message-circle",
	"mic",
	"mic-off",
	"monitor",
	"moon",
	"music",
	"pause",
	"play",
	"play-pause",
	"power",
	"refresh-cw",
	"rocket",
	"search",
	"settings",
	"skip-back",
	"skip-forward",
	"sliders-horizontal",
	"square",
	"star",
	"sun",
	"terminal",
	"trash-2",
	"video",
	"volume-1",
	"volume-2",
	"volume-x",
];

pub struct Tool {
	pub name: &'static str,
	pub description: String,
	pub properties: Map<String, Value>,
	pub required: &'static [&'static str],
	read_only: bool,
	destructive: bool,
}

impl Tool {
	pub fn to_mcp(&self) -> Value {
		json!({
			"name": self.name,
			"description": self.description,
			"inputSchema": {
				"type": "object",
				"properties": self.properties,
				"required": self.required,
				"additionalProperties": false
			},
			"annotations": { "readOnlyHint": self.read_only, "destructiveHint": self.destructive, "openWorldHint": false }
		})
	}
}

fn properties(parts: &[Value]) -> Map<String, Value> {
	parts.iter().filter_map(|part| part.as_object()).flat_map(|part| part.clone()).collect()
}

pub fn all() -> Vec<Tool> {
	let device = json!({ "device": { "type": "string", "description": "Device ID or part of its name, e.g. \"plus\". Optional if only one device is suitable." } });
	let slot = json!({ "slot": { "type": "string", "description": "Slot, e.g. \"A1\" or \"dial1\"." } });
	let free_slot = json!({ "slot": { "type": "string", "description": "Slot, e.g. \"A1\" or \"dial1\". Defaults to the first free one." } });
	let replace = json!({ "replace": { "type": "boolean", "description": "Replace whatever is already in the slot. Defaults to false." } });
	let settings = json!({ "settings": { "type": "object", "description": "Settings of the action, as described by list_actions." } });
	let look = json!({
		"title": { "type": "string", "description": "Short text shown on the button. It hides text set by the action, such as Run Command output. Use an empty string to remove it." },
		"icon": {
			"type": "string",
			"description": format!("Built-in icon name, path to an image file, or SVG markup (draw it 144x144). Use an empty string to reset it. Built-in icons (from Lucide): {}.", ICONS.join(", "))
		}
	});
	let style = json!({
		"title_position": { "type": "string", "enum": ["top", "middle", "bottom"] },
		"title_size": { "type": "integer", "minimum": 1, "maximum": 100, "description": "Font size. The default is 16." },
		"title_colour": { "type": "string", "description": "#RRGGBB" },
		"background_colour": { "type": "string", "description": "#RRGGBB, shown behind the icon and title" }
	});

	let presets = PRESETS.iter().map(|preset| format!("{} ({})", preset.name, preset.description)).collect::<Vec<_>>().join("; ");
	let preset = json!({
		"preset": { "type": "string", "enum": PRESETS.iter().map(|preset| preset.name).collect::<Vec<_>>() },
		"step": { "type": "integer", "minimum": 1, "maximum": 100, "description": "Percentage to change the volume by. Defaults to 5." }
	});

	vec![
		Tool {
			name: "list_devices",
			description: "List connected devices with their slots, profiles and selected profile.".to_owned(),
			properties: Map::new(),
			required: &[],
			read_only: true,
			destructive: false,
		},
		Tool {
			name: "get_layout",
			description: "Show what is in each slot of a device's selected profile, and which slots are free.".to_owned(),
			properties: properties(std::slice::from_ref(&device)),
			required: &[],
			read_only: true,
			destructive: false,
		},
		Tool {
			name: "list_actions",
			description: "List the actions that installed plugins provide, with their UUID, the kinds of slot they work in and their settings. \
				Settings of third-party plugins are not known; read their property_inspector file or copy the settings of an existing button from get_layout."
				.to_owned(),
			properties: properties(&[json!({ "query": { "type": "string", "description": "Only list actions whose name, UUID or description contains this text." } })]),
			required: &[],
			read_only: true,
			destructive: false,
		},
		Tool {
			name: "add_preset",
			description: format!("Add a ready-made control. Presets: {presets}."),
			properties: properties(&[preset, device.clone(), free_slot.clone(), replace.clone()]),
			required: &["preset"],
			read_only: false,
			destructive: true,
		},
		Tool {
			name: "add_button",
			description: "Add an action to a key or dial.".to_owned(),
			properties: properties(&[
				json!({ "action": { "type": "string", "description": "UUID of the action, from list_actions." } }),
				device.clone(),
				free_slot,
				settings.clone(),
				look.clone(),
				style.clone(),
				replace,
			]),
			required: &["action"],
			read_only: false,
			destructive: true,
		},
		Tool {
			name: "update_button",
			description: "Change the settings or appearance of an existing button or dial. Only the given values change; set a setting to null to remove it.".to_owned(),
			properties: properties(&[slot.clone(), device.clone(), settings, look, style]),
			required: &["slot"],
			read_only: false,
			destructive: true,
		},
		Tool {
			name: "move_button",
			description: "Move a button or dial to a free slot of the same kind on the same device.".to_owned(),
			properties: properties(&[
				json!({ "from": { "type": "string", "description": "Current slot." }, "to": { "type": "string", "description": "Free slot." } }),
				device.clone(),
			]),
			required: &["from", "to"],
			read_only: false,
			destructive: false,
		},
		Tool {
			name: "remove_button",
			description: "Remove a button or dial. This cannot be undone.".to_owned(),
			properties: properties(&[slot.clone(), device.clone()]),
			required: &["slot"],
			read_only: false,
			destructive: true,
		},
		Tool {
			name: "press_button",
			description: "Press a button or dial, or turn a dial, as if on the hardware. This really runs its action.".to_owned(),
			properties: properties(&[
				slot,
				device.clone(),
				json!({ "ticks": { "type": "integer", "minimum": -100, "maximum": 100, "description": "Turn the dial by this many ticks instead of pressing it. Negative is anticlockwise." } }),
			]),
			required: &["slot"],
			read_only: false,
			destructive: true,
		},
		Tool {
			name: "switch_profile",
			description: "Select a device's profile, optionally creating it first.".to_owned(),
			properties: properties(&[
				json!({ "profile": { "type": "string", "description": "Profile name, or \"folder/name\"." } }),
				device,
				json!({ "create": { "type": "boolean", "description": "Create an empty profile if it does not exist. Defaults to false." } }),
			]),
			required: &["profile"],
			read_only: false,
			destructive: false,
		},
	]
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn required_properties_exist() {
		for tool in all() {
			for name in tool.required {
				assert!(tool.properties.contains_key(*name), "{} has no property {name}", tool.name);
			}
		}
	}

	#[test]
	fn icons_match_files() {
		let mut files = std::fs::read_dir("../static/icons")
			.unwrap()
			.filter_map(|entry| entry.unwrap().file_name().to_str().unwrap().strip_suffix(".svg").map(str::to_owned))
			.collect::<Vec<_>>();
		files.sort();
		assert_eq!(files, ICONS);
		for preset in PRESETS {
			assert!(ICONS.contains(&preset.icon));
		}
	}
}
