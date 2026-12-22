//! Ready-made Run Command configurations for common tasks, so that they do not have to be worked out each time.

use anyhow::bail;
use serde_json::{Value, json};

pub struct Preset {
	pub name: &'static str,
	pub description: &'static str,
	pub title: &'static str,
	pub icon: &'static str,
	/// In order of preference when no slot is specified.
	pub controllers: &'static [&'static str],
}

const KEY: &[&str] = &["Keypad", "Encoder"];

pub const PRESETS: &[Preset] = &[
	Preset {
		name: "volume",
		description: "dial: rotate to change speaker volume, press to mute, shows the current level",
		title: "Volume",
		icon: "volume-2",
		controllers: &["Encoder"],
	},
	Preset {
		name: "volume_up",
		description: "key: raise speaker volume",
		title: "Vol +",
		icon: "volume-2",
		controllers: &["Keypad"],
	},
	Preset {
		name: "volume_down",
		description: "key: lower speaker volume",
		title: "Vol -",
		icon: "volume-1",
		controllers: &["Keypad"],
	},
	Preset {
		name: "mute",
		description: "toggle speaker mute",
		title: "Mute",
		icon: "volume-x",
		controllers: KEY,
	},
	Preset {
		name: "mic_volume",
		description: "dial: rotate to change microphone volume, press to mute, shows the current level",
		title: "Mic",
		icon: "mic",
		controllers: &["Encoder"],
	},
	Preset {
		name: "mic_mute",
		description: "toggle microphone mute",
		title: "Mic",
		icon: "mic-off",
		controllers: KEY,
	},
	Preset {
		name: "play_pause",
		description: "play or pause media",
		title: "",
		icon: "play-pause",
		controllers: KEY,
	},
	Preset {
		name: "next_track",
		description: "skip to the next track",
		title: "",
		icon: "skip-forward",
		controllers: KEY,
	},
	Preset {
		name: "previous_track",
		description: "go back to the previous track",
		title: "",
		icon: "skip-back",
		controllers: KEY,
	},
];

pub fn find(name: &str) -> Result<&'static Preset, anyhow::Error> {
	let normalised = name.to_lowercase().replace(['-', ' '], "_");
	match PRESETS.iter().find(|preset| preset.name == normalised) {
		Some(preset) => Ok(preset),
		None => bail!("unknown preset {name:?}; available presets: {}", PRESETS.iter().map(|p| p.name).collect::<Vec<_>>().join(", ")),
	}
}

const SPEAKER: &str = "@DEFAULT_AUDIO_SINK@";
const MICROPHONE: &str = "@DEFAULT_AUDIO_SOURCE@";

// Run Command replaces every `%d` with the number of dial ticks, so these scripts must not use it for anything else.

fn show_level(target: &str) -> String {
	format!(r#"wpctl get-volume {target} | LC_ALL=C awk '{{ if (/MUTED/) print "Muted"; else printf "%.0f%%\n", $2 * 100 }}'"#)
}

fn toggle_mute(target: &str) -> String {
	format!("wpctl set-mute {target} toggle; {}", show_level(target))
}

fn rotate_volume(target: &str, step: u8) -> String {
	format!(
		r#"n=$((%d * {step})); if [ "$n" -lt 0 ]; then wpctl set-volume {target} "${{n#-}}%-"; else wpctl set-volume -l 1.0 {target} "$n%+"; fi; {}"#,
		show_level(target)
	)
}

/// Call a method of the media player that is currently playing, or of the first one if none are.
fn media(method: &str) -> String {
	format!(
		r#"o=/org/mpris/MediaPlayer2; i=org.mpris.MediaPlayer2.Player; t=; for p in $(busctl --user list --no-legend | awk '$1 ~ /^org\.mpris\.MediaPlayer2\./ {{ print $1 }}'); do t=${{t:-$p}}; case $(busctl --user get-property "$p" $o $i PlaybackStatus) in *Playing*) t=$p; break;; esac; done; [ -z "$t" ] || busctl --user call "$t" $o $i {method}"#
	)
}

/// Settings of the Run Command action for a preset.
pub fn settings(preset: &Preset, step: u8) -> Result<Value, anyhow::Error> {
	if !cfg!(target_os = "linux") {
		bail!("presets are only available on Linux; use add_button instead");
	}

	let (settings, program) = match preset.name {
		"volume" => (json!({ "rotate": rotate_volume(SPEAKER, step), "down": toggle_mute(SPEAKER), "show": true }), "wpctl"),
		"mic_volume" => (json!({ "rotate": rotate_volume(MICROPHONE, step), "down": toggle_mute(MICROPHONE), "show": true }), "wpctl"),
		"volume_up" => (json!({ "down": format!("wpctl set-volume -l 1.0 {SPEAKER} {step}%+") }), "wpctl"),
		"volume_down" => (json!({ "down": format!("wpctl set-volume {SPEAKER} {step}%-") }), "wpctl"),
		"mute" => (json!({ "down": toggle_mute(SPEAKER), "show": true }), "wpctl"),
		"mic_mute" => (json!({ "down": toggle_mute(MICROPHONE), "show": true }), "wpctl"),
		"play_pause" => (json!({ "down": media("PlayPause") }), "busctl"),
		"next_track" => (json!({ "down": media("Next") }), "busctl"),
		"previous_track" => (json!({ "down": media("Previous") }), "busctl"),
		other => bail!("preset {other} has no settings"),
	};

	// In Flatpak, commands run on the host, where we cannot look.
	let installed = std::env::var_os("PATH").is_some_and(|path| std::env::split_paths(&path).any(|dir| dir.join(program).exists()));
	if !installed && !crate::shared::is_flatpak() {
		bail!("the {} preset needs {program}, which is not installed; use add_button with the run command action instead", preset.name);
	}
	Ok(settings)
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn tick_placeholder_is_only_used_as_a_number() {
		for script in [rotate_volume(SPEAKER, 5), rotate_volume(MICROPHONE, 5)] {
			assert_eq!(script.matches("%d").count(), 1);
		}
		for script in [show_level(SPEAKER), toggle_mute(SPEAKER), media("PlayPause")] {
			assert!(!script.contains("%d"));
		}
	}
}
