# Editing the layout with AI or scripts

OpenDeck can be edited from outside its window while it is running. Changes appear on the hardware immediately and are saved.

## With an AI assistant (MCP)

`opendeck mcp` is an MCP server. For Claude Code, run this once:

```
claude mcp add --scope user opendeck -- opendeck mcp
```

Other apps (Claude Desktop, Cursor and so on) use this in their MCP configuration:

```json
{ "mcpServers": { "opendeck": { "command": "opendeck", "args": ["mcp"] } } }
```

Then ask for what you want:

- "Add a volume dial to my Stream Deck Plus"
- "Add a mic mute button to the bottom right of the XL"
- "Make a Work profile on the Plus with buttons for GitHub, my terminal and Slack"

## From a terminal

`opendeck ctl` has the same commands. `opendeck ctl --help` lists them all.

```
opendeck ctl add-preset volume
opendeck ctl add-preset mic-mute --device xl --slot D8
opendeck ctl add-button com.amansprojects.starterpack.openurl --device plus --settings '{"down": "https://github.com"}' --title GitHub --icon globe
opendeck ctl get-layout --device plus
```

## Slots

Keys are named like in the window: `A1` is the top left, `B3` is the third key of the second row. Dials are `dial1`, `dial2` and so on. Without a slot, the first free one is used. Occupied slots are left alone unless `replace` is set.

## Presets

`volume`, `mic_volume` (dials), `volume_up`, `volume_down` (keys), `mute`, `mic_mute`, `play_pause`, `next_track`, `previous_track`.

They are ordinary Run Command actions that use `wpctl` (PipeWire) and `busctl` (systemd), so they can be edited in the window afterwards. They are defined in `src-tauri/src/control/presets.rs`.

## Volume of a single app or game

The App Volume action (`com.amansprojects.starterpack.appvolume`) controls one app, or whichever game is playing:

```
opendeck ctl add-button com.amansprojects.starterpack.appvolume --device plus --slot dial2 --settings '{"target": "app", "app": "Brave"}'
opendeck ctl add-button com.amansprojects.starterpack.appvolume --device plus --slot dial3 --settings '{"target": "game"}'
```

Turn the dial to change the volume and press it to mute. Tap the screen above it to switch to the next app that is playing, and hold to go back. It uses `pactl`. The code is in `src/app_volume.rs` of the starter pack plugin.

## Icons

`icon` takes the path of an image, SVG markup, or the name of a built-in [Lucide](https://lucide.dev) icon such as `volume-2`, `terminal` or `globe`. The built-in ones are in `static/icons/`.

## Limits

- Edits apply to the selected profile. Use `switch-profile` to work on another one.
- Multi actions and toggle actions can only be edited in the window.
- Settings of third-party plugins are not documented by those plugins, so an assistant may have to work them out.
- Not available on Windows. The presets are only available on Linux.

## Security

The app listens on a Unix socket (`$XDG_RUNTIME_DIR/opendeck/control.sock`) that only your user account can open. An assistant with access can create buttons that run any command, and press them, so keep tool approval on in your AI app.
