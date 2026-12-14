# jumpkey

> Drive your whole desktop from the keyboard. Press a hotkey, see a hint label on every clickable thing on screen, type the hint, done.

[![ci](https://github.com/gdoerksen/jumpkey/actions/workflows/ci.yml/badge.svg)](https://github.com/gdoerksen/jumpkey/actions/workflows/ci.yml)
[![license](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue.svg)](#license)

<!-- TODO: screenshot or GIF of callout hints over a real app -->

Reaching for the mouse breaks your flow: your hands leave the home row and your eyes hunt for a cursor. jumpkey keeps you on the keyboard. It reads the controls on screen through Windows' accessibility API (UI Automation), so it targets real buttons, links, tabs and fields rather than guessing at pixels, including web pages in Chromium browsers.

- **Hints that fit your hands.** Labels follow your keyboard layout (Dvorak, Colemak, Workman, non-Latin layouts) and never use the same key or finger twice in a row. The controls nearest the middle of the window get one-key labels on your strongest fingers.
- **Doesn't steal focus.** The app you're in keeps focus, so open menus and dropdowns stay open while you pick.
- **Window picker** for jumping between windows on every monitor.
- **Scroll mode** with `h j k l`, half-page and top/bottom jumps.

**Status:** Windows only. v0.6.0 is the first jumpkey release and isn't tagged yet; it's a fork of [keyhop](https://github.com/rsaz/keyhop) by Richard Zampieri. Coming from keyhop? Config, logs and the installer have new names and nothing is migrated; see the [changelog](CHANGELOG.md).

## Install

**MSI installer (recommended).** Download `Jumpkey-<version>-x86_64.msi` from the [latest release](https://github.com/gdoerksen/jumpkey/releases/latest) and run it. It installs per machine (one UAC prompt), adds `jumpkey` to PATH and the Start Menu, and upgrades cleanly. For a silent install:

```powershell
msiexec /i Jumpkey-0.6.0-x86_64.msi /qn
```

**Portable.** Download `jumpkey.exe` from the same release and run it from anywhere. No installer, no PATH entry, no automatic upgrades.

**From source.** See [CONTRIBUTING.md](CONTRIBUTING.md#building-from-source).

## Quick start

Start jumpkey; it lives in the system tray.

| Keys                   | What it does                                          |
| ---------------------- | ----------------------------------------------------- |
| `Ctrl + Shift + Space` | Hint every control in the focused window. Type a hint to click it. |
| `Ctrl + Alt + Space`   | Hint every window. Type a hint to switch to it.      |
| `Ctrl + Alt + J`       | Scroll mode: `h j k l` to scroll, `Esc` to leave.     |
| `Ctrl + Shift + ,`     | Open Settings.                                        |
| `Ctrl` / `Shift` + last letter | Double-click / right-click instead.           |
| `Esc`                  | Cancel.                                               |

All of these can be changed in Settings.

## Documentation

- **[Usage guide](docs/USAGE.md):** click variants, scroll mode, browsers, admin windows, command-line flags, logs.
- **[Configuration](docs/CONFIGURATION.md):** every setting, and the full `config.toml` reference.
- **[Changelog](CHANGELOG.md):** what changed in each release.
- **[Contributing](CONTRIBUTING.md):** building, checks, code layout, the installer.
- **[Privacy policy](PRIVACY_POLICY.md)**

## What's next

- Finish v0.6.0: new tray icon and branding (the current art is still keyhop's), then tag the release.
- Code-signed MSI and EXE, so Windows SmartScreen stops warning ([docs/CODE_SIGNING.md](docs/CODE_SIGNING.md)).
- Hints inside Firefox pages (today Firefox only gets hints on its toolbar).
- A winget package.
- Under consideration: a Linux backend (AT-SPI, X11 first, then Wayland).

## License

Dual-licensed under either of:

- Apache License, Version 2.0 ([LICENSE-APACHE](LICENSE-APACHE))
- MIT license ([LICENSE-MIT](LICENSE-MIT))

at your option.

Copyright (c) 2026 Richard Zampieri and Graham Doerksen. See [NOTICE](NOTICE).
