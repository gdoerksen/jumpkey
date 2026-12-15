# Roadmap step 7b: menu mode (plan, 2026-12-13; PRs 1–3 open 2026-12-14)

Goal (#31, #33): labels on open menus, and one gesture through menu → submenu → item.
Builds on step 6 (the pick machine, the hook during picks, the no-activate overlay)
and step 7a (per-monitor overlays: a menu on one monitor touches one window).

## Already decided by the owner

| Topic | Decision | Source |
|---|---|---|
| Submenus | Auto re-show labels when a pick opens a submenu; **a setting can turn it off** | round 2 |
| While a menu is open | **Experiment:** label only the menu | round 2 |
| Menu bar | Picking a menu-bar item opens it and enters menu mode | round 2 |
| Going up | Backspace with an empty prefix = up one menu level | round 3 |
| Esc | Fully exits jumpkey, menu mode included | round 4 |
| Popup max wait | Label the submenu as soon as it settles; give up after **500 ms** | 2026-12-13 |
| Which menus first | **Vivaldi**, then **VS Code** | 2026-12-13 |
| Esc in menu mode | Cancels jumpkey only; the app's menus **stay open** | 2026-12-13 |
| Backspace, empty prefix, first level | **Close the menu and fall back to a normal pick** of the app (the user may have opened the wrong menu) | 2026-12-13 |
| Window-picker hotkey with a menu open | **Ignore the menu** (as today) | 2026-12-13 |
| Spike first | **Yes**, PR 0 on `spike/menus` | 2026-12-13 |
| Popup wait timeout | **Label whatever is there** after 500 ms | 2026-12-13 |
| VS Code's `IsOffscreen` items | Search by bounds **in menu searches only**; ordinary picks unchanged for now | 2026-12-13 |
| Dropdowns (`<select>`, combo boxes, autocomplete) | **Deferred**: real menus only in PRs 1–2; the spike measures `<select>` and address-bar suggestions, and they become a follow-up PR if they behave like menus | 2026-12-13 |

## What exists, and what's missing

Exists: the pick machine (`app::machine`), `Outcome`/`ActionPath`, the
`ExpandCollapse` action path, `Role::MenuItem`, the hook that matches jumpkey's
chords during a pick, the lone-Alt mask, per-monitor overlays, the labels file
and `check` mode.

Missing (from #31 and #33):

1. **Discovery (#31a).** Menus are separate top-level windows (`#32768`,
   Chromium popups, XAML popup hosts), and active-window scope searches only
   `GetForegroundWindow()`. VS Code's menus are the other shape: DOM elements
   **inside** the main window (custom title bar).
2. **Knowing a menu is open.** There's no single signal (step 4 spike):
   `GetGUIThreadInfo` → `GUI_INMENUMODE`/`GUI_POPUPMENUMODE` for Win32;
   `EVENT_SYSTEM_MENUPOPUPSTART` for Win32 and Chromium; UIA focus on a menu
   item or the expanded state for XAML and WinUI; nothing at all for some
   in-app lists.
3. **Knowing a pick opens a submenu**, before acting: `ExpandCollapseState`
   (Collapsed or PartiallyExpanded = has a submenu; LeafNode or no pattern =
   leaf), prefetched with the search.
4. **Waiting for the popup:** it appears asynchronously and may animate
   (bounds change while it slides). Signal → settle → cap.
5. **Alt in entry chords** still closes Win32 and Chromium menus while jumpkey
   is idle (RegisterHotKey lets Alt reach the app first). Open since step 6.
6. **Occlusion (#31b):** with labels on the whole app, page elements under an
   open dropdown would get labels drawn over it. "Label only the menu" sidesteps
   this.
7. **Freshness (#31c):** cache entries from before a menu opened. Menu
   searches are small; they should never come from the cache.

## Design sketch

**Core (`app/`, tested on Linux)**

- `MenuContext { open: Option<MenuRef>, depth, stack: Vec<MenuLevel> }` on the
  pick request.
- New machine state `AwaitingPopup { req, parent, deadline }`, and `depth` on
  `Searching`/`Picking`.
- `Outcome::Done(ActionPath::Expanded { popup_hint })`, or a new
  `Outcome::OpenedSubmenu`: the machine goes to `AwaitingPopup` when auto
  re-show is on, otherwise ends the pick.
- Events `PopupAppeared { window }`, `PopupSettled`, `Timeout(ReqId)`.
- Backspace with an empty prefix at depth > 0 → effect `CollapseLevel`, then
  `Searching(depth − 1)`. At depth 0 → effect `CloseMenu`, then a normal
  `Searching` of the app in the configured scope (owner).
- Esc → `Idle`; no effect on the app's menus (owner).
- Popup wait timeout (500 ms, owner) → label whatever the popup holds by then
  (default; the owner agreed to the 500 ms cap without choosing a timeout
  behaviour), or `Idle` if there is no popup.
- `SearchRequest` gains a `Scope::Menu(MenuRef)`: search only the open menu
  (a popup window, or a `Menu` subtree inside a window).

**Windows shell**

- **Menu probe**, run at hotkey time (cheap, no UIA):
  `GetGUIThreadInfo(target thread)`, then visible top-level windows of the
  target's process above its main window in z-order (catches `#32768`,
  Chromium popups and XAML hosts without framework-specific code).
- **In-window menus:** when the probe finds nothing but UIA focus is on a
  `MenuItem`, walk up to its `Menu` ancestor and search that subtree (VS Code).
- **Popup watcher** while `AwaitingPopup`: `EVENT_SYSTEM_MENUPOPUPSTART` plus
  a UIA focus-changed handler on the worker; "settled" = the popup's bounds
  unchanged over two frames (about 30 ms); cap = question 2.
- **Picking a submenu item:** `ExpandCollapse.Expand()` when it has the pattern,
  otherwise Invoke, otherwise a click. Re-assert overlay topmost when the popup
  appears (step 4 finding: a later submenu can appear above the overlay).
- **Alt chords:** either recommend Alt-free chords, or a menu-time hook:
  subscribe to `EVENT_SYSTEM_MENUSTART`/`MENUPOPUPSTART` globally (a WinEvent
  is cheap) and install the keyboard hook only while some app has a menu open,
  so jumpkey's chord is matched in the hook and swallowed whole. That keeps
  "no always-on hook" while fixing the menu case. See question 6.

**Config**

- `[menus] auto_reshow = true` (the owner's switch).
- `[experimental] label_only_menu = true` (#35 gives experiments a home; this
  would be its first user).

**Telemetry** (fields added, no schema bump): `menu_depth`, `menu_source`
(`win32` / `chromium` / `xaml` / `in_window`), span `popup_wait` with
`settled`/`timed_out`, `cancel_by` value `menu_closed`.

## PR sequence (proposal)

0. **Spike** (branch `spike/menus`, never merged, like the step 4 and step 6
   spikes): Vivaldi first, then VS Code (owner's priority), plus Windows
   Terminal, Explorer and a classic Win32 window for coverage; also Vivaldi's
   `<select>` and address-bar suggestions, to answer question 5 with data; measure for each menu shape: what the
   probe sees, whether items report `ExpandCollapseState`, which signals fire on
   a submenu opening, and how long until the bounds settle. Answers question 2
   with data.
1. **Labels on an open menu.** Hotkey while a menu is open → only the menu is
   labelled. Vivaldi's popup menus first, then VS Code's in-window menus. Picking a leaf acts
   and ends. No chaining yet. Check fixture: a harness Win32 window with nested
   `TrackPopupMenu` menus (from `spike/hook`), plus Vivaldi's context menu and
   `<select>`.
2. **Chaining.** `ExpandCollapseState` prefetch, `AwaitingPopup`, Backspace up
   a level, menu-bar items, the `auto_reshow` setting. Check cases
   `menu-chain`, `menu-backspace-up`, `menu-bar`.
3. **Alt chords and cleanup.** Whichever question 6 picks; cursor restore after
   a fallback click inside a menu (#46); docs, review statuses (#31, #33, #46),
   CHANGELOG.

Each PR: unit and machine-script tests, the full `check`, an A/B within noise
(menu work runs only when a menu is open, so ordinary picks shouldn't move).

## Questions for the owner

Answered 2026-12-13 (see the table at the top): 5 dropdowns deferred; 1 Vivaldi then VS Code; 2 the
500 ms cap; 3 Esc leaves the menus open; 4 first-level Backspace closes the menu
and falls back to a normal pick; 6 (Alt chords) moot, the pick chords are
`Ctrl+M` / `Ctrl+Shift+M`; 7 ignore the menu; 8 spike first.

Timeout behaviour (answered 2026-12-13): **label whatever is there** after 500 ms.

## Spike results (2026-12-13, `spike/menus`, `examples/menu_spike.rs`)

Raw output: `.agents/benchmarks/step7b-menu-spike/` (`results-run1.md`, `run2-*.log`). One fresh
run per case (two for the Win32 window); every app was a throwaway instance.

| App · menu | Hotkey-time probe sees it | UIA finds the menu | Items (Collapsed / total) | Submenu: Expand → appears | Bounds moved after appearing | Signals on submenu open |
|---|---|---|---|---|---|---|
| Vivaldi · main menu (Alt) | window above (`Chrome_WidgetWin_2` + `SysShadow`) | popup, 7.6 ms | 7 / 9 | 9 ms | no | show-win 5, popupstart 8 |
| Vivaldi · page context | window above | popup, 8.9 ms | 2 / 9 | 7 ms | no | show-win 5, popupstart 6 |
| Vivaldi · tab context | window above | popup, 16 ms | 5 / 12 | 7 ms | no | show-win 5, popupstart 6 |
| VS Code · File (menu bar) | **nothing** (in-window) | focus → `Menu`, 6.8 ms | 4 / 20 | 24 ms (new `Menu` under the open one) | no | focus, state only (no popupstart) |
| VS Code · editor context | **nothing** (in-window) | focus is the `Menu`, 2.6 ms | 0 / 11 | - | - | - |
| Terminal · new-tab dropdown | window above (`Xaml_WindowedPopupClass`) | popup, 6.1 ms | 0 / 10 | - | - | - |
| Terminal · tab context | window above | popup, 5.3 ms | 2 / 9 | 11 ms | no | show-win 4 (no popupstart) |
| Explorer · Win11 context | window above (`…PopupWindowSiteBridge` ×2) | popup, 14.7 ms | 4 / 8 | 20 ms | no | show-win 8 only |
| Explorer · classic (Shift) | `GUI_INMENUMODE`, window above (`#32768`) | popup, 7.6 ms | 5 / 23 | 10 ms | no | show-win 10, popupstart 11 |
| Win32 · menu bar / context | `GUI_INMENUMODE`, `#32768` | popup, 4.5–8.8 ms | 1 / 3, 1 / 4 | 7–8 ms | no | show-win 6–7, popupstart 6–8 |
| Vivaldi · `<select>` | an **empty** popup window | items are in the **main** window: focus ListItem < ComboBox | 4 ListItems | - | - | - |
| Vivaldi · address suggestions | nothing | focus stays in the Edit; 12 ListItems appear in the window | - | - | - | - |

What it means for the design:

1. **Probe.** `GetGUIThreadInfo` flags appear only for real Win32 `#32768` menus. The
   z-order probe (visible windows of the target's process above it) catches every
   popup-window shape: Win32, Chromium/Vivaldi, XAML (Terminal) and WinUI (Explorer).
   It costs 0.2–1.6 ms, and found none of these windows when no menu was open.
   It also catches `SysShadow`, which has no items, and the `<select>` shell, which
   is empty: search the windows in z-order and take the first one that has items.
2. **In-window menus (VS Code)** need the UIA-focus fallback: focus is on a
   `MenuItem` or a `Menu`, and its nearest `Menu` ancestor holds the items.
   They fire no menu WinEvents.
3. **VS Code menu items report `IsOffscreen = true` while drawn** (19 of 20).
   Jumpkey's search condition drops them (`src/windows/mod.rs:1313`), so the
   menu scope must filter by bounds instead. A normal pick today loses them too.
4. **`ExpandCollapseState` works everywhere:** an item with a submenu reports
   `Collapsed` and turns `Expanded` after `Expand()`. Leaves have **no**
   ExpandCollapse pattern (never `LeafNode`), so "has a submenu" = `Collapsed`. The
   prefetched search reads it in the same call: 2–7 ms for the whole menu. In
   Chromium and XAML, submenu items lack Invoke, so `invoke_smart` already falls
   through to Expand. In Win32 every item has Invoke, so a submenu item needs
   Expand to come first.
5. **Popup wait.** Every submenu appeared 7–24 ms after `Expand()`, and **none
   moved afterwards** (the animations are fades, not slides). A 30 ms "unchanged"
   rule only adds 30 ms. Appear-then-show is enough, and the 500 ms cap is a long way
   off. The timeout behaviour question is therefore mostly theoretical.
6. **Signals.** `EVENT_OBJECT_SHOW` (`OBJID_WINDOW`) for a new window of the
   target's process fires for every popup shape, 4–10 ms after Expand.
   `EVENT_SYSTEM_MENUPOPUPSTART` is missing for Explorer's Win11 menu and Terminal
   submenus. In-window (VS Code): poll the open menu's subtree for a new `Menu` (UIA).
7. **Dropdowns.** `<select>` items live in the main window under the focused
   ComboBox, reachable from focus. Address suggestions aren't linked to focus at all.
   Both are in-window ListItems, so a normal pick probably labels them already
   (not checked). That supports keeping dropdowns deferred.
8. First-use cold start: the first `TrackPopupMenu` of the run showed its
   popup at 270 ms and UIA found no items at +500 ms; on the re-run it took 9 ms.
   So menu search should retry once on an empty result.

## PR 1 as built (2026-12-14)

- Core `app::menu::search_for_pick`, run by the worker for every element
  search when `SearchRequest::menus` (the experimental `label_only_menu`,
  default on) and a target window are set, all before the search:
  1. `find_open_menu`: popup menus. Found → only its items (tagged
     `MenuKind::Popup`, telemetry `menu_source`); a Win32 menu open with
     no items yet → ask once more after 60 ms.
  2. `find_in_window_menu`: a menu drawn inside the window. Found → only
     its items (`MenuKind::InWindow`).
  3. Otherwise the usual search.
- `menu_candidates` (pure): the target process's windows above it that are
  shown, `WS_POPUP`, and no-activate or topmost (every menu window seen is;
  Vivaldi's small non-popup windows and a fresh Edge profile's bubble
  aren't, and searching those cost ~9 ms a pick); shadows left out; ≤ 6.
- Windows `windows::menu`: candidates in z-order, the first with enabled,
  sized `MenuItem`s wins.
- In-window menus: UIA `GetFocusedElement` costs 1.7–4 ms whatever the app
  (measured), too much for every pick. `FocusWatcher` (a thread with its
  own UIA client, started with jumpkey when `label_only_menu` is on, and
  checking once at start) hooks `EVENT_OBJECT_FOCUS` out of context and,
  30 ms after a change, checks
  whether the focus is on a `MenuItem`/`Menu` (one cached call) and which
  top-level window holds it. A pick reads that answer for free; only when
  the focus changed since the last check does it ask the app itself (and
  records what it saw). With the focus in a menu of the target, the pick
  walks up to the nearest `Menu` below the first native window and reads
  its items.
- The rule for trusting a recorded check is `app::menu::FocusRecord`
  (core, tested): only while the watcher runs and until the count moves
  on. Without the "while it runs" part, a watcher that failed to start
  left the first pick's answer trusted forever (nothing counts changes),
  so in-window menus were never found again. Known limits: a pick in the
  gap between a focus change and its event reaching the watcher (longer
  while the watcher's own check is blocked on a hung app) uses the old
  answer and labels the window; and an app that raises only UIA focus
  events, not `EVENT_OBJECT_FOCUS`, would never show its in-window menus
  (VS Code raises both).
- Tried and dropped: the focus check before the search on every pick
  (p50 +5.7 ms, lost the A/B by 3.3 ms); then on a helper thread alongside
  the search, collected after it (lost by 1.7 ms: on cache-served repeat
  presses the search is faster than the focus check, and the app being
  asked slows down).
- Started on the first pick, the watcher made that pick ask the app
  itself: p95 15 ms, once 1.2 s (a new UIA client's first focus query).
  Hence the start with jumpkey.
- Windows above the target are found by walking up from it
  (`GetWindow(GW_HWNDPREV)`), not with `EnumWindows`, which copies the
  whole desktop's window list first (0.7 ms → 0.13 ms). The UIA cache
  request and condition are built only when a candidate exists.
- Cost on ordinary picks (3 scenarios × 2 patterns × 10): `menu_probe` p50
  0.22 ms, p95 0.86 ms; `menu_in_window` p50 0.00, p95 0.02 ms. The first
  version cost p50 5.7 ms, p95 17.6 ms.
- Checks: `menu-labels-win32`, `menu-in-window` (a `role=menu` in
  `check.html`, the VS Code shape), `menu-popup-chromium`.

## PR 2 as built (2026-12-14)

Owner answers for this PR: build it on PR 1's branch; `auto_reshow` on by
default; overnight-style live runs allowed.

- **No new machine state.** A step through the menus is another search of
  the same pick (like a re-search): `SearchRequest::menu_wait`
  (`MenuWait { from, close_level, tentative }`) makes the worker's search
  wait until the open menu is no longer `from`, then label it. Esc, a
  click or a hotkey cancel it like any search, and the pick keeps one
  record (`submenus`, `menu_backs`).
- **Which menu is which:** `MenuSig`, a hash of the menu's item bounds
  (order-free). No menu handle crosses into the core, and it works the
  same for popup windows and in-window menus.
- **Going in:** `perform` on a `MenuItem` with Invoke reads its
  ExpandCollapse state live (one call, menu items only, so ordinary
  picks pay nothing): `Collapsed`/`PartiallyExpanded` → `Expand()`, and
  `ActionPath::Submenu`; `Expanded` → `Submenu` as is. The machine then
  searches with `MenuWait { from: the labelled menu }`.
- **Menu bars:** Win32 menu-bar items report `Collapsed`, so they take
  the same path. **VS Code's report `LeafNode`** (measured: all eight),
  so a plain pick of any `MenuItem` whose labels weren't a menu's is
  followed by a *tentative* wait (`tentative = Some(path)`, cap 250 ms,
  keys not held back): a menu that opens gets labels and counts as a
  submenu; none → the search returns an empty snapshot and the pick ends
  as the action it was (`picked`), quietly.
- **Going up:** Backspace with nothing typed on a menu's labels → the
  worker sends Esc (tagged, so the pick's hook lets it through; only while
  the target is still in front) and waits for the menu to change. What is
  open then gets labels: the menu below, or with none left the app (a
  normal search, owner's first-level rule). The same rule covers a pick
  that started on a submenu.
- **The wait:** poll every 10 ms (popup probe, then the in-window check),
  label the first menu that differs from `from`; after 500 ms label what
  is open (owner). Measured: Win32 submenu 2 polls / ~35 ms; Vivaldi and
  VS Code similar.
- **Keys during a step** are held back (the hook goes straight to the
  Picking phase): a letter reaching an open menu would pick an item by its
  accelerator. They are dropped, not queued.
- **VS Code nests a submenu inside its parent `Menu`,** and the focus can
  stay on the parent item, so the in-window search now takes the innermost
  shown `Menu` under the focused one (one more cached call, menu picks
  only). Before the fix the submenu step labelled both menus (20 labels).
- **Vivaldi:** a submenu is its own window, topmost as expected. A
  submenu whose only item is disabled (the input's spell-check submenu)
  has nothing to label, so after 500 ms the parent is labelled again.
- **Z-order isn't a reliable "newest":** right after a Win32 submenu
  opens, `EnumWindows` can still list the parent first (seen by the
  harness, 1 in 20). jumpkey's search compares with `from` instead, so it
  doesn't depend on that.
- Checks: `menu-chain`, `menu-backspace-up`, `menu-bar` (Win32 check
  window: a popup with a submenu, and the menu bar), `menu-chain-chromium`
  (Vivaldi's context menu); VS Code by script
  (`target/step7b-test/vscode_chain.py`: menu bar → File → a submenu →
  Backspace → Backspace).

## PR 3 as built (2026-12-14)

Owner answer: A (this PR), then the small issues. Question 6 (Alt
chords) was already moot, so PR 3 is the pointer fix (#46, #51) and the
review statuses.

- **One click routine.** `app::click::plan` (core, tested on Linux) turns
  a click into pointer steps: an absolute jump to the element's centre,
  the presses, and a jump back. `windows::click_at` sends them as one
  `SendInput` batch, tagged so the pick's mouse hook ignores them. Every
  mouse click goes through it: right-click, double-click, `Action::Click`
  and the invoke cascade's last resort, which used the `uiautomation`
  crate's `click()` (a ~0.5 s glide, #51).
- **Putting the pointer back:** after everything but a right-click. A
  context menu opens at the pointer, and some apps read the pointer when
  they place it, after the click has been delivered, so moving it away
  could move the menu. In a menu, a pointer left over an item highlights
  it and can open a submenu on hover between levels; the jump back avoids
  that.
- **Why one batch:** `SetCursorPos` after `SendInput` could overtake the
  clicks, which the system handles later, and the click would land where
  the pointer was put back. Absolute units in the same batch keep the
  order.
- **Exact pixels:** Windows maps a unit `n` to `n * size / 65536` rounded
  down, so the plan rounds up. Checked live on this machine's 3-monitor
  desktop (8330×2160, starting at x = -1050): every sampled point on a
  monitor came out on the pixel asked for. Points in the gaps between
  monitors snap to a monitor, but an element centre or the user's
  pointer is never there.
- **Not changed:** the point is still the centre (UIA's clickable point
  would cost a call per click and many apps don't provide one).
- Checks: `pick-modifiers` now parks the pointer first and checks that a
  double-click puts it back on that exact pixel and a right-click leaves
  it on the button. The PR 2 build fails it (2 of 3 reps: the pointer
  stays on the button).
