# Using jumpkey

The full guide. For the short version, see the [README](../README.md#quick-start).

- [Picking elements and windows](#picking-elements-and-windows)
- [Click variants](#click-variants)
- [Focus, menus and the mouse](#focus-menus-and-the-mouse)
- [Scroll mode](#scroll-mode)
- [Web browsers](#web-browsers)
- [Windows running as administrator](#windows-running-as-administrator)
- [Tray menu](#tray-menu)
- [Command-line flags](#command-line-flags)
- [Logs](#logs)

## Picking elements and windows

| Action        | Default keys            | What it does                                                                       |
| ------------- | ----------------------- | ---------------------------------------------------------------------------------- |
| Pick element  | `Ctrl + Shift + Space`  | Hints every control you can interact with in the focused window. Type a hint to invoke it. |
| Pick window   | `Ctrl + Alt + Space`    | Hints every visible top-level window on all monitors. Type a hint to focus it (minimized windows are restored). |
| Scroll mode   | `Ctrl + Alt + J`        | Scroll the focused window from the keyboard (see [Scroll mode](#scroll-mode)).     |
| Settings      | `Ctrl + Shift + ,`      | Open the Settings dialog.                                                          |
| Backspace     | `Backspace`             | Drop the last typed character. With nothing typed, close the labels (on a menu: go back up a menu). |
| Cancel        | `Esc`                   | Close the hints without doing anything.                                            |
| Close         | the same hotkey again   | Close the hints (pressing it twice never opens them twice).                        |

Every chord can be changed in Settings (see [Configuration](CONFIGURATION.md)).

Yellow callout badges belong to the element picker (typing one *invokes* the control). Blue rectangular badges belong to the window picker (typing one *focuses* the window). Labels use home-row keys by default. The controls nearest the middle of the window get the one-key labels.

Pressing the other picker's hotkey while hints are showing switches pickers. Pressing the scroll mode or Settings hotkey closes the hints and then starts that.

If the element you picked has disappeared by the time jumpkey acts, or has moved since a cached search drew its label, nothing is clicked and fresh hints appear.

## Click variants

| Keys                    | What it does                    |
| ----------------------- | ------------------------------- |
| type the hint           | Invoke (the element's primary action). |
| `Ctrl` + last letter    | Double-click.                   |
| `Shift` + last letter   | Right-click (open the context menu). |

Hold the modifier on the **last** letter only. To double-click the element labelled `df`, type `d`, then hold `Ctrl` and press `f`. If both `Ctrl` and `Shift` are held, `Ctrl` wins.

## Focus, menus and the mouse

The app you're using keeps keyboard focus while the hints show, so its open menus and dropdowns stay open. jumpkey reads what you type through a keyboard hook until the hints close.

Clicking, turning the mouse wheel or switching windows closes the hints (the click still reaches the app). Shortcuts with `Alt` or `Win` (`Alt + Tab`, `Win + D`) still work and close the hints too.

When a pick needs a real mouse click (a double-click, or an element that doesn't answer accessibility requests), the pointer jumps to the element's centre, clicks, and jumps back to where it was. A right-click leaves the pointer on the element, where its context menu opens.

### Picking from an open menu

When the app has a menu open (a context menu, a menu from its menu bar, or a submenu), the element hotkey labels **only that menu's items**, whatever the scope. Type a label to pick the item. Esc closes the labels and leaves the menu open, so you can carry on with the arrow keys or the mouse. Disabled items get no label.

This works for classic Windows menus, browser and Electron menus (Vivaldi, Chrome, Edge), and the newer menus of Windows Terminal and File Explorer. It also works for menus drawn inside the app's window, like VS Code's, as long as the keyboard focus is in the menu.

Picking an item that has a submenu opens the submenu and labels it, so you can go down a chain of menus by typing labels. Picking a menu-bar item (File, Edit, …) opens its menu and labels it the same way. **Backspace** with nothing typed closes the innermost menu and labels the one below; on the first menu it closes the menu and labels the app as a normal pick would, and one more Backspace closes those labels. A double-click (`Ctrl`) or right-click (`Shift`) on a menu item labels any menu it opens too. To have a submenu open without labels, set `auto_reshow = false` under `[menus]` in `config.toml`. The window picker ignores open menus.

While labels move to the next menu, the keys you type are held back from the app (a letter there would pick a menu item by its shortcut), so wait for the new labels before typing. A submenu with no item you can pick (all disabled) gets no labels; after half a second the menu it came from is labelled again.

This is an experiment: to turn it off, set `label_only_menu = false` under `[experimental]` in `config.toml` (see [Configuring jumpkey](CONFIGURATION.md)).

## Scroll mode

`Ctrl + Alt + J` turns scroll mode on; press it again (or `Esc`) to turn it off. The window you were using keeps focus, so open menus stay open. A blue outline marks the area that scrolls, and other scrollable areas get small number badges.

| Key | What it does |
| --- | --- |
| `h` `j` `k` `l` | Scroll left / down / up / right. A tap scrolls one step (like a wheel notch); hold to glide. Keys held together combine. |
| `Shift` + `h j k l` | Faster (× 3). |
| `d` / `u` | Half a page down / up. |
| `g g` / `G` | Top / bottom. |
| `Tab`, `↓`, `Ctrl + N` / `Shift + Tab`, `↑`, `Ctrl + P` | Next / previous area. |
| `1` – `9` | Jump to that area. |
| `Esc`, or the hotkey again | Leave scroll mode. |

**What ends it.** Scroll mode also ends when you click the mouse (the click still goes through), switch windows, lock the PC, or press a pick hotkey (the pick then runs). Other letters are swallowed so they don't type into the app, and three of them in a row end scroll mode.

**What still works.** Shortcuts with `Ctrl`, `Alt` or `Win` (like `Ctrl + C` or `Alt + Tab`) reach the app as usual, and the mouse wheel keeps working. The pointer moves into the area being scrolled and goes back when scroll mode ends, unless you moved the mouse yourself.

**Keyboard layouts.** The default keys are physical positions, so `h j k l` stay on the home row on Dvorak, Colemak and other layouts. The scroll mode tooltip in Settings shows them as your layout types them. To move them, for example onto `y u i o` if your home-row keys are modifiers when held, see [`[scroll.keys]`](CONFIGURATION.md#scroll-mode-keys).

**Limits.** Scroll mode doesn't work in windows running as administrator. In browsers, only scroll areas the page exposes to accessibility tools get a number; any other area still scrolls when the pointer is over it. Pressing the hotkey while a menu is open can close the menu; leaving scroll mode doesn't.

## Web browsers

The element picker works inside Chromium-based browsers (Chrome, Edge, Brave, Opera, Vivaldi, Arc) and finds the links, buttons, tabs and form inputs *inside* the page, not just the browser's own toolbar. jumpkey asks the browser to build its accessibility tree when you press the hotkey, and on a just-opened page it waits briefly and retries if the tree isn't ready yet.

Firefox currently only shows hints for its own toolbar, not the page.

## Windows running as administrator

Windows doesn't let a normal program read keys sent to an administrator window, or read inside one:

- The element picker finds nothing in an admin window. With the default active-window scope it shows a message saying so.
- The window picker works, but for admin windows the overlay takes focus (so an open menu there will close).
- Scroll mode doesn't work.

Running jumpkey as administrator lifts these limits.

## Tray menu

Right-click the tray icon for:

- the pick hotkeys,
- **Settings...**,
- **View Log**,
- **Quit**.

## Command-line flags

| Flag                  | What it does                                                                          |
| --------------------- | ------------------------------------------------------------------------------------- |
| `-h`, `--help`        | Print usage and exit.                                                                 |
| `-V`, `--version`     | Print version and exit.                                                               |
| `--no-tray`           | Run without the tray icon (hotkeys only).                                             |
| `--close`, `--quit`   | Shut down the running jumpkey instance cleanly. Exits 0.                              |
| `--clear-logs`        | Delete every `jumpkey*.log` under `%LOCALAPPDATA%\jumpkey\`. Run `--close` first if jumpkey is running. |

The MSI installer puts `jumpkey` on PATH, so these work from any terminal.

## Logs

Release builds run in the background with no console window and log to `%LOCALAPPDATA%\jumpkey\jumpkey.log` (rotated daily, 7 files kept). Open the current log from the tray menu's **View Log**. Debug builds (`cargo run`) show a console with live logs.
