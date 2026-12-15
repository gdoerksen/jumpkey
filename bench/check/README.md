# pick-bench `--check` cases

Live checks of picking from the outside (roadmap step 6). Each case runs
`--repeat` times; it passes only if every repetition passes. The page
cases use `bench/fixtures/check.html`, which writes its state into its
own title: the last action (`click`, `dbl`, `ctx` and the element id),
an action counter, counters of keys and Esc presses that reached the
page, and a counter of key releases that reached it without their press
(`ups`: a release that leaked after jumpkey took the press; F-keys, the
bench's hotkeys, don't count). Every case that checks for leaked keys
also checks `ups`. The harness reads only that page's title.

| Case | What it does | Passes when |
|---|---|---|
| `pick-click` | Types the label drawn over a button | That button got a click, and no key reached the page |
| `pick-modifiers` | Types a label with Shift, Ctrl or Ctrl+Shift on the last key | Shift right-clicks and leaves the pointer on the button; Ctrl and Ctrl+Shift double-click and put the pointer back exactly where the harness parked it |
| `prefix-backspace` | Types the first char of another multi-char label, Backspace, then the right label | The right button is clicked and no key leaked (falls back to Backspace on an empty prefix when every label is one char) |
| `esc-cancel` | Shows labels, presses Esc | Labels close, nothing is clicked, Esc doesn't reach the page |
| `focus-kept` | Shows labels and watches the foreground window for 300 ms | The target stays the foreground window the whole time |
| `toggle` | Presses the hotkey again while labels show | Labels close within 500 ms and no other pick opens |
| `toggle-during-search` | Presses the hotkey twice 10 ms apart | Nothing is open 2 s later |
| `rapid-x3` | Three presses 40 ms apart | Open, close, open: one pick is open at the end (one overlay shown if the second press caught the first search, two if its labels were already up), and nothing opens after Esc |
| `wheel-cancel` | Turns the wheel while labels show | Labels close |
| `click-cancel` | Clicks an empty area of the page while labels show | Labels close and the page receives the click |
| `foreground-cancel` | Switches to another window while labels show | Labels close |
| `window-pick` | Window picker: types the label of the harness's own window | That window becomes the foreground window |
| `switch-picker` | Element hotkey while the window picker's labels show, then types a button's label | The window labels close, the element labels are on the page (not jumpkey's own window), and the button is clicked |
| `scroll-to-window-pick` | Window hotkey in scroll mode, then types another window's label | Scroll mode ends and that window comes to the front |
| `switch-to-window-pick` | Window hotkey while the element picker's labels show, then types another window's label | That window comes to the front (the hook passes the window hotkey on as `WM_HOTKEY`, which gives jumpkey the right to bring a window to the front) |
| `lone-alt` | On the Win32 check window, taps Alt alone while labels show | The window never enters menu-bar mode |
| `menu-win32` | Opens a popup menu on the check window, then shows labels and presses Esc | The menu stays open while labels show and after Esc |
| `menu-labels-win32` | Opens the check window's popup menu (4 items), shows labels and types the label of item `rep % 4` (top to bottom) | Exactly 4 labels, all on the menu, and the menu reports that item chosen (roadmap step 7b) |
| `menu-in-window` | Opens the page's own menu (`o`: a `role=menu` drawn over the buttons, focus on its first item, as VS Code draws its menus), shows labels and types the label of `#mi-k` | Exactly 4 labels, that item is clicked, no key reaches the page, and the menu closes |
| `menu-popup-chromium` | Opens Vivaldi's context menu on the page (Shift+F10), shows labels, presses Esc, then Esc again | Every label is on the menu; the first Esc closes the labels and leaves the menu open; the second closes the menu |
| `menu-chain` | Opens the check window's popup whose third item, More, has a submenu; shows labels, types More's label, then the label of submenu item `rep % 3` | The labels move to the submenu (3, all on it) and the submenu item is chosen (roadmap step 7b, PR 2) |
| `menu-backspace-up` | As `menu-chain` up to the submenu's labels, then Backspace twice and Esc | The first Backspace closes the submenu and labels the menu (3 labels on it); the second closes the menu and labels the window; nothing is chosen |
| `menu-bar` | On the check window with no menu open, types the label on the menu bar's Edit, then the label of Edit's item `rep % 2` | Edit's menu opens with its 2 items labelled, and that item is chosen |
| `menu-chain-chromium` | Opens Vivaldi's context menu on the page, types the label of its last item with a submenu, then Backspace and Esc twice | The submenu (its own window) gets the labels; Backspace closes it and labels the menu again (as many labels as before) |
| `scroll-basic` | Scroll mode with the pointer over the page's scroll box, one key three times, then Esc. The key cycles through `j`, `k` (defaults) and `u`, `i` (rebound in `check.toml`'s `[scroll.keys]`) | The box scrolled, no key or Esc reached the page, and the indicator closed |
| `scroll-to-pick` | The element hotkey during scroll mode | Scroll mode ends (the indicator closes) and the element picker labels the page |
| `precheck-moved` | Fills the cache, moves the page's "mover" button (`m`), presses again within the cache lifetime and types the mover's label at its old place | Nothing is clicked; fresh labels show (a second search, without the cache) and the mover's new label clicks it |
| `precheck-fresh-moved` | Asks the page to move the mover in 400 ms (`n`), presses the hotkey, waits for the move while labels show, then types the mover's label | The mover is clicked at once (fresh labels: still the element picked), with no second search |

The chords come from `bench/config/check.toml` and contain no Alt: with
`RegisterHotKey`, the chord reaches the app first, and Alt closes Win32
and Chromium menus (review #34).

## Expected results

`expected-<build>.json` maps each case to `pass` or `fail` for a given
build, so known failures are written down and any change, better or
worse, shows up as `CHANGED`:

- `expected-main.json`: today's build (measured 2026-11-22, 10 of 10
  repetitions each way; updated 2026-12-12 for roadmap step 6 PR 2,
  where a hotkey closes the pick instead of queueing, so `toggle`,
  `toggle-during-search` and `rapid-x3` pass; and for PR 4a, where
  keys come from the keyboard hook, so `menu-win32` passes: Esc reaches
  jumpkey even while a Win32 popup menu is open; and for PR 4b, where
  the overlay no longer takes focus, so `focus-kept` passes; and
  2026-12-14 for roadmap step 7b PR 1, which adds the three `menu-…`
  cases after `menu-win32`, and PR 2, which adds `menu-chain`,
  `menu-backspace-up`, `menu-bar` and `menu-chain-chromium`). Every
  case is expected to pass.
