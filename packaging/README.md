# Building and installing this fork

This fork is installed as the pacman package `opendeck-fork`, which replaces the stock `opendeck` package.

## After editing something

1. Run the script (it asks for your sudo password):

   ```
   ~/Projects/OpenDeck/packaging/install.sh
   ```

   It builds the app, packages it and installs it with pacman.
2. Quit OpenDeck, including from the tray, and open it again. Until then the old version keeps running.

To build and package without installing: `packaging/install.sh --no-install`. The package lands in `packaging/out/`.

## Where things are

| What | Where |
|---|---|
| Interface (Svelte, TypeScript) | `src/` |
| Backend (Rust) | `src-tauri/src/` |
| Talking to the decks | `src-tauri/src/elgato.rs` |
| Built-in actions (Run Command, Open URL...) | `plugins/com.amansprojects.starterpack.sdPlugin/` |
| Editing from AI and scripts ([guide](CONTROL.md)) | `src-tauri/src/control/` |
| Settings and profiles | `~/.config/opendeck/` |
| Logs | `~/.local/share/opendeck/logs/` |

`AGENTS.md` explains the architecture.

## Trying changes without installing

Quit OpenDeck first, then run this from the repo root:

```
deno task tauri dev
```

## Checks

From the repo root:

```
deno task check
(cd src-tauri && cargo fmt --check && cargo clippy)
```

## Getting new OpenDeck releases

System updates do not update this fork. Commit your changes on the `local` branch, then:

```
git fetch upstream
git merge upstream/main
packaging/install.sh
```

## Going back to the stock version

```
sudo pacman -S opendeck
```

Answer `y` when asked to remove `opendeck-fork`. Settings and profiles are kept.

## Requirements

Rust, `base-devel`, the packages listed in `depends` in `PKGBUILD`, and Deno (installed with `mise use -g deno@latest`).
