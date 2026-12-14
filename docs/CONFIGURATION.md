# Configuring jumpkey

Most people only need the **Settings** dialog: open it from the tray menu or with `Ctrl + Shift + ,`. Everything it saves goes to `%APPDATA%\jumpkey\config.toml`, which you can also edit by hand.

Changes apply as soon as you save, whether you save from the dialog or edit the file. That includes hotkeys. **Reset to Defaults** deletes the file.

- [Settings](#settings)
- [config.toml reference](#configtoml-reference)
- [Scroll mode keys](#scroll-mode-keys)
- [Errors and conflicts](#errors-and-conflicts)

## Settings

**Hotkeys.** The pick, Settings and scroll mode chords. Any combination of `Ctrl`, `Shift`, `Alt`, `Win` plus a key (`A`–`Z`, `0`–`9`, `F1`–`F24`, `Space`, arrows, punctuation). Example: `Ctrl+Alt+K`.

**Keyboard.** Your layout (`auto` follows Windows; or `qwerty`, `dvorak`, `colemak`, `colemak_dh`, `workman` for keyboards that remap keys in firmware) and board geometry (`staggered`, `angle_mod`, `ortho`). Hint keys are physical positions, so "home row" is `aoeuidhtn` on Dvorak and `arstdhnei` on Colemak. The geometry decides which finger types each key.

**Hint alphabet.** The keys hint labels are built from. The default is the home row, `fjdkslagh` on QWERTY. The order is strongest finger first, so the closest targets get the easiest keys. Options:

- a **preset**: `home_row`, `home_row_extended`, `lowercase_alpha`, `alphanumeric`, `numbers` or `custom`,
- **Include numbers** / **Include extended (`;` `'`)**,
- **Exclude ambiguous (O / 0)**,
- **Custom additions**, extra keys added after the preset's keys.

**Consecutive keys.** `no_same_finger` (default) keeps multi-key labels from using the same key twice in a row (`ll`) or two keys typed by the same finger (`fg`). `no_repeat` only forbids doubles; `allow` turns the rule off.

**Hint strategy.** `Shortest first` (default) gives one-key labels to as many targets as it can, then two-key labels. `Fixed length` makes every label the same length.

**Label order.** Where the one-key labels land:

- `Center of window` (default) gives them to the controls nearest the middle of the window.
- `Mouse cursor` spreads them out from the pointer.
- `Reading order` assigns them top-left first.

**Scope.** What the element picker searches:

- `Active window` (default).
- `Active monitor`: every window on the focused window's monitor, or on the monitor under the cursor when the desktop has focus.
- `All windows`: every monitor, capped at `max_elements` (default 300).

Controls hidden behind other windows don't get hints.

**Performance.** The element cache (on by default, 500 ms) keeps each window's last search, so "Esc, then try again" is instant.

**Badges.** For each picker:

- **Background color** (`#RRGGBB`).
- **Opacity** (`0` = default, `1`–`100` = percent). It fades the badge, not the letters.
- **Size**: tick **Auto** to follow each monitor's scaling.
- **Shape**: `Callout` (default for elements) draws a rounded label below the element with a tail pointing at it, and moves it above or beside the element when there's no room. `Corner rectangle` puts a badge in the element's top-left corner.
- **Draw arrow from badge to target** (element picker only): when a badge had to move away from its element, a line with an arrow connects them.

**Launch at Windows startup.** Adds a per-user entry under `HKCU\Software\Microsoft\Windows\CurrentVersion\Run` (no admin rights needed).

## config.toml reference

Every key is optional. Missing keys, missing sections and a missing file all fall back to the defaults shown here.

```toml
[hotkeys]
pick_element  = "Ctrl+Shift+Space"
pick_window   = "Ctrl+Alt+Space"
open_settings = "Ctrl+Shift+,"
scroll_mode   = "Ctrl+Alt+J"

[keyboard]
layout   = "auto"        # auto (follow Windows) | qwerty | dvorak | colemak | colemak_dh | workman
geometry = "staggered"   # staggered | angle_mod | ortho

[hints]
preset            = "home_row"        # home_row | home_row_extended | lowercase_alpha | alphanumeric | numbers | custom
alphabet          = "fjdkslagh"       # used as-is only with preset = "custom"; otherwise rebuilt from the preset
include_numbers   = false             # add 0-9
include_extended  = false             # add ; '
exclude_ambiguous = true              # strip O / 0
custom_additions  = ""                # extra keys, added after the preset's
consecutive_keys  = "no_same_finger"  # no_same_finger | no_repeat | allow
strategy          = "shortest_first"  # shortest_first | fixed_length
order             = "center"          # center | cursor | reading
min_singles       = 7                 # keep at least this many one-key labels; 0 = fewest keystrokes overall

[scope]
mode         = "active_window"        # active_window | active_monitor | all_windows
max_elements = 300                    # cap for the multi-window scopes

[performance]
enable_caching = true
cache_ttl_ms   = 500

[scroll]
step            = 3      # lines one tap of h/j/k/l scrolls (3 = one wheel notch by default)
speed           = 40     # lines per second while a key is held
fast_multiplier = 3      # Shift multiplies step and speed by this
hold_ms         = 150    # hold a key this long to start gliding
ramp_ms         = 150    # time to reach full speed

# [scroll.keys]          # see "Scroll mode keys" below
# left = "y"

[colors.element]
badge_bg     = ""        # #RRGGBB; empty = default (#FFE500 yellow)
badge_fg     = ""        # letter color
border       = ""
opacity      = 0         # 0 = default; 1..100 = percent
font_size    = 0         # label height at 100 % scaling; 0 = default (13)
shape        = ""        # callout | rect; empty = default (callout)
show_leader  = true      # arrow from a moved badge to its element; leave out for the default
leader_color = ""

[colors.window]
badge_bg     = ""        # empty = default (#33AAFF blue)
badge_fg     = ""
border       = ""
opacity      = 0
font_size    = 0         # 0 = default (30)
shape        = ""        # empty = default (rect)
show_leader  = false
leader_color = ""

[startup]
launch_at_startup = false

[menus]                  # not in Settings
auto_reshow = true       # picking an item with a submenu labels the submenu; false: it opens and the labels close

[experimental]           # not in Settings; may change or go away
label_only_menu = true   # with a menu open, label only its items (see "Picking from an open menu" in USAGE.md)
```

## Scroll mode keys

You can move scroll mode's direction and half-page keys, for example onto `y u i o` if your home-row keys act as modifiers when held:

```toml
[scroll.keys]
left      = "y"
down      = "u"
up        = "i"
right     = "o"
half_down = "d"
half_up   = "p"          # u is taken by down here, so half_up moves too
```

- Name each key by the character it types in your keyboard layout (the layout set under Keyboard in Settings).
- Give one key or a list: `down = ["u", "n"]`.
- Leave out the actions you want to keep on their default keys.
- The other keys (`g`, `Tab`, the arrows, the digits, `Esc`) can't be moved.

If two actions share a key, or a key is one scroll mode already uses (`g`, `1`–`9`), jumpkey shows a message when you save and keeps the previous keys.

## Errors and conflicts

**Invalid values.** The Settings dialog rejects invalid hotkeys or colors before saving.

**Syntax errors in config.toml.** jumpkey shows a warning with the line and column. If it was running when you saved, it keeps your current settings; fix the file and save again. If the file is broken at startup, jumpkey runs on defaults and leaves the file alone.

**Hotkey conflicts.** If another app already holds one of your chords, jumpkey says so and keeps running with the chords that did register. Pick a different combination in Settings.
