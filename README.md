# appimage-integrate

A small Rust CLI that integrates AppImage v2 applications into the desktop menu.

It reads the AppImage's SquashFS payload, finds the bundled `.desktop` file, rewrites its launch command to use the AppImage path, extracts an icon, installs the result into the user's XDG data directories, and tracks the integration so it can be inspected, validated, or removed later.

## Features

- Supports AppImage v2 (ELF + SquashFS payload).
- Finds `.desktop` files at the image root or under `/usr/share/applications` and similar paths.
- Line-preserving `.desktop` rewriting: comments, ordering, unrelated keys, arguments, and `%U`/`%F` field codes are kept.
- Safety guard for `Exec` rewriting:
  - Understands desktop-entry quoting and escapes.
  - Peels leading `env` wrappers and `VAR=VAL` assignments.
  - Refuses to rewrite opaque shell wrappers such as `sh -c ...`.
  - Only rewrites when the command is actually the app: `AppRun`, the desktop app ID, the AppImage name, or an executable bundled in the image.
  - Leaves non-matching `Exec` lines untouched and reports them as skipped.
- Rewrites action entries under `[Desktop Action ...]` as well.
- Points `TryExec` at the installed AppImage path when the entry is rewritten.
- Resolves icons from `Icon=`, `.DirIcon`, `/usr/share/icons`, `/usr/share/pixmaps`, and hicolor theme paths, preferring SVG and larger sizes.
- Installs the icon to `$XDG_DATA_HOME/appimage-integrate/icons/` and references it by absolute path.
- Tracks integrations in `$XDG_DATA_HOME/appimage-integrate/registry.tsv`.
- `validate` detects missing/non-executable AppImages, missing desktop files, stale launch commands, and missing icons.
- `remove` and `validate --prune` only delete files managed by this tool; the AppImage itself is never deleted.

## Requirements

- Linux (uses Unix executable-bit checks and desktop integration).
- Rust toolchain (edition 2024) to build from source.
- `update-desktop-database` (optional): run best-effort to refresh the desktop database after install or removal.

## Install

```sh
cargo install appimage-integrate
```

This installs the `appimage-integrate` binary into `~/.cargo/bin` (make sure that directory is on your `PATH`).

## Build

```sh
cargo build --release
```

The binary is written to `target/release/appimage-integrate`.

## Usage

```text
Usage:
  appimage-integrate add <AppImage>        Integrate an AppImage
  appimage-integrate <AppImage>            Alias for `add`
  appimage-integrate remove <ID|AppImage>  Remove an integration
  appimage-integrate list                  List tracked integrations
  appimage-integrate validate [--prune]    Validate tracked integrations
                                           (--prune removes broken ones)
```

### Integrate an AppImage

```sh
appimage-integrate add /path/to/MyApp.AppImage
# or the legacy form:
appimage-integrate /path/to/MyApp.AppImage
```

Example output:

```text
Integrated my-app
  AppImage: /home/user/Applications/MyApp.AppImage
  Desktop:  /home/user/.local/share/applications/my-app.desktop
  Icon:     /home/user/.local/share/appimage-integrate/icons/my-app.svg
  Desktop database updated: yes
```

Any `Skipped:` lines indicate an `Exec` entry that was deliberately left unchanged (for example, a shell wrapper or a command that does not look like part of the AppImage).

### List integrations

```sh
appimage-integrate list
```

Example:

```text
Tracked integrations (2):

1. my-app [ok]
   AppImage: /home/user/Applications/MyApp.AppImage
   Desktop:  /home/user/.local/share/applications/my-app.desktop
   Icon:     /home/user/.local/share/appimage-integrate/icons/my-app.png

2. other-app [ok]
   AppImage: /home/user/Applications/OtherApp.AppImage
   Desktop:  /home/user/.local/share/applications/other-app.desktop
   Icon:     /home/user/.local/share/appimage-integrate/icons/other-app.svg
```

Broken entries show `[broken]` plus an `Issues:` list.

### Validate integrations

```sh
appimage-integrate validate
```

Checks each tracked integration for:

- AppImage exists, is a regular file, and has an execute bit.
- Installed `.desktop` file exists and is readable.
- `[Desktop Entry]` has `Exec` and `TryExec` values pointing at the registered AppImage path.
- Recorded icon file exists.

Exits non-zero if any integration is broken.

To remove broken entries and their managed desktop/icon files:

```sh
appimage-integrate validate --prune
```

### Remove an integration

```sh
appimage-integrate remove my-app
appimage-integrate remove /path/to/MyApp.AppImage
```

Removes the registry record, the installed `.desktop` file, and the copied icon. The AppImage itself is left untouched, so removal still works after the AppImage has been deleted or moved.

## Files and paths

All paths honor `XDG_DATA_HOME` and default to `$HOME/.local/share`:

- Installed desktop entry: `$XDG_DATA_HOME/applications/<desktop-id>.desktop`
- Copied icon: `$XDG_DATA_HOME/appimage-integrate/icons/<desktop-id>.<ext>`
- Registry: `$XDG_DATA_HOME/appimage-integrate/registry.tsv`

The registry is a simple escaped TSV file containing the desktop ID, AppImage path, installed desktop file path, and icon path (if any).

## How rewriting works

- `.desktop` text is edited line by line, preserving untouched lines byte-for-byte.
- `Icon[lang]` localized keys are removed when an absolute icon path is written.
- The `Exec` tokenizer follows the desktop entry specification (double quotes and `\"`, `` \` ``, `\$`, `\\` escapes). Malformed or unsupported values are left untouched.
- Only the command token's byte span is replaced; leading `env` prefixes and trailing arguments remain as written.
- `TryExec` is set to the AppImage path whenever the main `Exec` is replaced.
- `[Desktop Action ...]` `Exec` lines are rewritten with the same safety checks.

## Limitations

- AppImage v2 only.
- Single bundled desktop entry is selected, preferring the image root first and then `/usr/share/applications` and related locations.
- Shell-based launchers (`sh -c ...`) and unrecognized wrappers are intentionally not rewritten.
- Requires a UTF-8 `.desktop` file.

## AI usage disclosure

This project was written with AI assistance.

- **Model:** DeepSeek V4.1 Flash 1214 Free (provider: opencode)
- **Tool:** OpenCode

AI-generated source files include a disclaimer header at the top. The code was reviewed and tested during development, but no warranty is provided; review and test before relying on it. This project is released under the Unlicense; see `LICENSE`.
