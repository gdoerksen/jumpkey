# Telemetry (in-app timing)

jumpkey can record where the time goes in every hotkey press, and how
the picker is used in practice (how soon after switching windows you
press, how often you press again). It's a development tool for
measuring performance before and after changes, not something that
ships to users:

- Only in builds with the `telemetry` cargo feature. Off by default and
  never in the released MSI. Without the feature the instrumentation
  compiles to nothing.
- Nothing leaves the machine: jumpkey has no network code. Records are
  JSON lines in local files; analysis happens in separate scripts.
- No window titles, element names, URLs or page text. Records hold ids,
  counts, timings, enum values and exe file names only (see
  [Privacy](#privacy)).

The black-box benchmark (`tools/pick-bench`, see `bench/README.md`)
measures the same presses from outside the process; telemetry explains
its numbers.

## Running it

```powershell
cargo script run-telemetry
```

This quits the running jumpkey, installs a telemetry build over the copy
in `~/.cargo/bin` (`cargo install --features telemetry`, so the
launch-at-startup entry keeps pointing at the same path and telemetry
keeps running after a reboot) and starts it. Use jumpkey as usual.
`cargo script install` switches back to the normal build.

Records go to `%LOCALAPPDATA%\jumpkey\telemetry\telemetry.YYYY-MM-DD.jsonl`
(one file per day, 14 days kept). With the feature on, the normal log
(`%LOCALAPPDATA%\jumpkey\jumpkey.*.log`) also gets one summary line per
press:

```
telemetry: pick element 1062.4 ms (picked): refresh_layout 0.0, capture_ctx 0.0, enumerate 861.1, sort 0.2, labels 2.3, overlay_state 9.0, render 6.8, show 0.3, perform 21.5; shown at 884.7 ms
```

## Records

One JSON object per line. Every record has `record` (its kind),
`schema` (format version, currently 3) and `session` (random id per
jumpkey run). `bench/schema-example.jsonl` has one example of each; a
test checks the real output against it.

### `session`

Written once at startup.

| Field | Meaning |
|---|---|
| `app_version`, `git_sha`, `git_dirty`, `profile` | Which build. `git_sha` is `unknown` outside a git checkout. |
| `pid` | Process id, to match harness runs. |
| `start_unix_nano` | Wall-clock start. |
| `qpc_hz`, `tsc_hz` | Clock rates: `QueryPerformanceCounter` ticks/s and CPU cycle-counter rate (`null` if not calibrated). |
| `machine` | CPU model, cores, RAM, Windows build, VM guess, display adapter, monitors (position, size, DPI), power source and plan. `host_hash` is a hash of the computer name, never the name. Same fields as the harness's run manifest. |
| `config` | Scope mode, hint order, alphabet length, caching on/off, cache TTL, max elements. |
| `dpi_awareness` | How the process scales on high-DPI monitors: `per_monitor_v2` (expected, from the embedded manifest), `per_monitor`, `system`, `unaware` or `unknown`. Anything but `per_monitor_v2` can put labels off their targets on scaled monitors (#28). |

### `pick`

One per pick of the element picker (`attributes.kind = "element"`) or
window picker (`"window"`), from its hotkey until it ends (after the
action ran, or after Esc). A hotkey that closes the labels showing
doesn't start a pick, so it has no record of its own.

Since schema 2 the search and the action run on a worker thread
(`jumpkey-uia`); the main thread only shows the labels and reads the
keys. The worker's spans are in the same record, with their own
`thread`.

Since schema 3 the overlay doesn't take focus: the app keeps it, and
the keys come from the input thread's keyboard hook (`jumpkey-input`).
`shown` and `key_complete` keep their names with that meaning (see
Milestones).

| Field | Meaning |
|---|---|
| `trace_id`, `seq` | Ids within the session. |
| `start_unix_nano`, `start_qpc` | When the handler started. `start_qpc` is a raw system-wide QPC value, comparable with the harness's QPC timestamps. |
| `dur_us` | Hotkey handled → pick ended, including the time the labels waited for your keys. |
| `thread`, `cpu_cycles`, `cpu_us` | The main thread's id and the CPU it used on this pick (inclusive of its child spans). Schema 1 counted the search too, which then ran on the main thread; from schema 2 the worker's CPU is in its own spans (`search_job`, `perform`). |
| `attributes` | See below. |
| `events` | Milestones: `{name, t_us, span}`, `t_us` relative to `start_qpc` (negative for `hotkey`, which happened before the handler started). |
| `spans` | Child spans: `{id, parent, name, start_us, dur_us, thread, cpu_cycles, cpu_us, attributes}`. The root is id 0. |
| `dropped_fields` | Fields removed by the privacy filter. Should be 0; anything else is a bug in the instrumentation. |
| `incomplete` | `true` if the pick never finished (written at shutdown, or after 10 minutes). |
| `record_build_us` | Time spent building this record (overhead check). |

`pick` attributes:

| Attribute | Meaning |
|---|---|
| `kind` | `element` or `window`. |
| `scope` | Scope mode at the time. |
| `count` | Hints shown. |
| `outcome` | `picked`, `cancelled`, `empty` (nothing to show), `error` (the search or the overlay failed), or `interrupted` (jumpkey exited while the action ran). `picked` also covers a label typed whose action didn't run because the element was stale (see `researches` and the last `perform` span's `precheck`). |
| `cancel_by` | Only when `outcome` is `cancelled`: how the pick was closed, while searching or while the labels showed. `esc`: Esc pressed. `click`: a mouse button was pressed (the click still reaches the app). `focus_lost`: another window came to the front (Alt+Tab, the Windows key, another window taking focus); for an admin window's pick (`overlay_activated`), also a click inside that window while the labels show, since the labels had the focus. `wheel`: the mouse wheel was turned. `lock`: the session locked or the desktop switched. `hotkey`: the same picker's hotkey again. `other_hotkey`: another of jumpkey's hotkeys (the other picker, scroll mode, Settings), which then runs. `stalled`: jumpkey's main thread didn't take input for 2 s, so the keyboard hook gave the keys back. `backspace`: Backspace with nothing typed, on labels that aren't a menu's. `quit`: jumpkey exited. Keys, clicks, the wheel and window changes come from the input thread's hooks. |
| `modifier` | Modifier on the completing keystroke: `none`, `ctrl`, `shift` (element picker). |
| `keystrokes`, `backspaces` | Characters typed and backspaces pressed in the overlay. |
| `from_cache` | The search was served from the element cache. |
| `menu_source` | Element picks whose labels were on an open menu's items (roadmap step 7b): `popup` (the menu is its own window: Win32, Chromium, XAML and WinUI menus) or `in_window` (drawn inside the app's window and found from the focus, as in VS Code). Absent otherwise. |
| `search_queue_us` | How long the search waited for the worker (it runs one job at a time; a cancelled pick's search still finishes first). Element picker only, when the search finished. |
| `reply_us` | How long the search's result waited for the main loop. |
| `researches` | Times this pick searched again because the element picked was stale (gone, or moved with labels from the cache) when its action was about to run; 0 normally, at most 2. Each round adds a `search_job` and a `perform` span, and repeats the milestones from `enum_start` on. |
| `submenus` | Submenus this pick went into (roadmap step 7b): a picked menu item opened a submenu and, with `[menus] auto_reshow` on, the pick searched again for it. Each adds a `search_job` with a `menu_wait` span, and repeats the milestones from `enum_start` on. |
| `menu_backs` | Menu levels this pick closed with Backspace (nothing typed, labels on a menu). Each adds a `search_job` with a `menu_wait` span. |
| `overlay_px` | Pixels in the overlay windows this pick drew into, cleared and handed to Windows on a full frame: the monitors with labels (one window per monitor since step 7a; before, the whole virtual desktop, #12). |
| `overlay_activated` | The target window is elevated, so the keyboard hook can't see its keys and this pick's overlay took focus instead. |
| `hook_install_us` | Time to start the pick's input on the input thread: install the keyboard and mouse hooks and the WinEvents, and read the held keys. |
| `hotkey_source` | `message`: `WM_HOTKEY` was seen by the main loop and `queue_ms` / the `hotkey` milestone are exact. `dispatch`: the pick started some other way (a pick hotkey pressed in scroll mode), so the `hotkey` milestone is when it was handled. |
| `queue_ms` | How long `WM_HOTKEY` waited in the queue before the main loop got it. |
| `since_foreground_change_ms` | Time since a different window last came to the front. Focus returning to the same window (e.g. when the overlay closes) doesn't count as a change. Absent until the first change after startup. |
| `since_last_pick_ms` | Time since the previous press finished. Absent for the first press. |
| `same_window_as_last_pick` | Whether the foreground window is the same as at the previous press. |
| `process_cpu_cycles` | CPU used by all of jumpkey's threads during the press (includes the parallel walk workers). |
| `private_bytes_before`, `private_bytes_after` | jumpkey's private memory at start and end. |

### `scroll`

One per scroll mode session, written when it ends. Same envelope as
`pick` (`trace_id`, `dur_us`, `cpu_cycles` …), no child spans or
milestones. Attributes:

| Field | Meaning |
|---|---|
| `areas` | Scrollable areas offered (after filtering, at most 9). Absent if discovery hadn't finished. |
| `discover_ms` | Time to find all areas (`FindAll` on a worker). |
| `first_from` | Where the instant first area came from: `point` (under the cursor), `focus` (the focused element) or `window` (no scrollable element; the client area). |
| `keys` | Scroll keys pressed: `h j k l` presses, jumps and area switches. |
| `hook_install_us` | Time to enter scroll mode on the input thread: install the keyboard and mouse hooks and the WinEvents, and read the held keys. |
| `duration_ms` | How long scroll mode was on. |
| `exit_by` | How it ended: `esc`, `hotkey`, `click`, `unused_keys` (three unused keys in a row), `foreground` (another window came to the front), `pick` / `settings` (that hotkey was pressed), `lock` (session locked or the desktop switched), `quit` (jumpkey exited). |

### Spans

| Span | What it covers | Attributes |
|---|---|---|
| `refresh_layout` | Checking the keyboard layout, rebuilding the alphabet if it changed. | `rebuilt` |
| `capture_ctx` | Snapshot of foreground window, cursor, monitor. | |
| `search_job` | The search on the worker thread (parent of `menu_probe`, `menu_in_window`, `menu_wait` and `enumerate`). | `queue_us` |
| `menu_probe` | Looking for a menu open in the target's app in its own popup window, before the search (element picks with `label_only_menu` on). When it finds one, its items are the labels and there is no `enumerate`. `tries`: 2 when a Win32 menu was open but had no items yet, and it looked again after 60 ms. | `tries` |
| `menu_windows` | Inside `menu_probe`: listing the target process's windows above it and searching the menu-like ones (floating popups) for menu items. | `candidates` |
| `menu_in_window` | Looking for a menu drawn inside the window (VS Code), when `menu_probe` found no popup menu, before the search. If it finds one, its items are the labels and there is no `enumerate`. | |
| `menu_wait` | A search after a step through the menus (a submenu opened, or Backspace closed a level): waiting for the open menu to change, then its items are the labels. `close_level`: Backspace, so Esc was sent to the app first. `polls`: looks at the open menu (one every 10 ms). `changed`: false when 500 ms passed with the same menu open, which was then labelled anyway. With no menu left, an `enumerate` follows. | `close_level`, `polls`, `changed` |
| `menu_focus` | Inside `menu_in_window`: deciding from the background focus watcher whether the keyboard focus is in a menu. `checked_now`: the focus had changed since the watcher last looked, so this pick asked the app (a few ms). | `checked_now` |
| `enum_windows` | Listing top-level windows for the window picker (main thread). | |
| `enumerate` | Finding the elements (all scopes). | `cache` (`miss`, `hit`, `hit_rejected` = only the pre-warm worker's entry was fresh, so the window was walked again; active-window scope only), `collected` |
| `list_windows` | Listing and planning top-level windows (multi-window scopes). | `candidates`, `planned` |
| `parallel_walks` | Walking other apps' windows on worker threads. | `groups` |
| `worker` | One worker's share (one app), including its UI Automation setup. | `pid`, `windows` |
| `walk` | One window's UI Automation walk. | `kind` (`browser`/`desktop`), `foreground`, `process.executable.name`, `visited`, `pre_dedup`, `collected`, `max_depth`, `hit_depth_cap`, `hit_element_cap`, `attempts` (1 + retries of a browser page that looked unbuilt, #53), `documents` and `empty_documents` (page documents seen, and on-screen ones with no children, in the last attempt), `tree_cached` (browser: the whole tree was fetched in one call; `false` = node-by-node fallback), `not_responding` (`true` when the window's app wasn't responding: skipped without walking, or the walk stopped after a UI Automation call timed out; absent otherwise) |
| `activate`, `root`, `search`, `dedup` | Inside `walk`: waking Chromium's accessibility, fetching the root element, the tree search, removing nested duplicates. Browser walks fetch the root together with the whole tree inside `search` (span `fetch_tree`); `root` then only appears on the fallback path. | |
| `register` | Numbering a walk's elements into snapshot slots. | `n` |
| `sort`, `labels` | Ordering elements by distance, generating labels. | `n` |
| `overlay_create` | First use only: the label renderer (`part` = `text`, once per run), or a monitor's overlay window and its buffer (`part` = `window`, the first pick with labels on that monitor, or after it moved or resized). | `part` |
| `overlay_state` | Laying out and preparing the hints. | `n` |
| `render` | Drawing the first frame and handing it to Windows, on every monitor with labels. | `monitors` (how many) |
| `retype` | Redrawing the labels after a key changed what's typed, including the hand-off to Windows. Only monitors whose visible labels changed are redrawn; one left with no match is hidden instead. | `monitors_redrawn` |
| `show` | Showing the overlay without taking focus (schema 1–2: `show_focus`, which also took keyboard focus). `activated`: it took focus anyway, for an elevated target. `monitors`: how many windows showed. | `activated`, `monitors` |
| `perform` | Running the chosen action, on the worker thread. `precheck`: the check before acting. `ok`: where its label was. `moved_acted`: moved, but acted on, since its labels came from a search for this pick. `gone`, `moved`: not acted on (`ok` false; the pick searches again, or gives up after 2). `skipped`: not checked. Window picks don't record it. | `action`, `queue_us`, `invoke_path`, `precheck`, `ok` |

Span names and attributes may change as the code changes (bump `schema`
when one is renamed or removed). The milestones below are the stable
part.

### Milestones (contract)

Any refactor of the pick path must keep emitting these, at the same
meaning, so measurements from before and after can be compared. The
analysis scripts treat a missing milestone as an error. A pick that
searched again (`researches` > 0) repeats the milestones from
`enum_start` on; the first occurrence is the one intervals use, so
hotkey → `shown` stays the time to the first labels.

| Milestone | Element picker | Window picker | Meaning |
|---|---|---|---|
| `hotkey` | ✓ | ✓ | The main loop received `WM_HOTKEY` (see `hotkey_source`). |
| `enum_start` | ✓ | | Element search sent to the worker. |
| `elements_ready` | ✓ | | Elements found (on the worker; `reply_us` later the main thread has them). |
| `labels_ready` | ✓ | ✓ | Labels assigned (the window picker has it from schema 2). |
| `first_ulw` | ✓ | ✓ | First frame handed to Windows (`UpdateLayeredWindow`), not yet visible. |
| `shown` | ✓ | ✓ | Overlay shown. From schema 3 it doesn't take focus (the app keeps it), except for an elevated target (`overlay_activated`); schema 1–2 also took keyboard focus, so `first_ulw → shown` is shorter from 3. |
| `key_complete` | ✓ | ✓ | The labels closed: label completed, Esc, or a click, wheel or window change. From schema 3 it is when the keyboard hook saw that input, not when the main loop handled it. |
| `action_done` | ✓ | ✓ | Action finished (only when something was picked; on the worker for elements). |

`elements_ready`, `labels_ready` are absent when nothing was found
(`outcome = "empty"`).

## Privacy

The telemetry layer keeps number and true/false fields, and string
fields only from a short whitelist (`kind`, `scope`, `outcome`,
`cancel_by`, `first_from`, `exit_by`, `modifier`, `cache`, `action`, `precheck`,
`menu_source`, `invoke_path`, `hotkey_source`, `process.executable.name`,
`milestone`, `part`), cut to 64 characters. Any other
string field (a title, an element name) is dropped and counted in
`dropped_fields`. Window handles are compared in memory
(`same_window_as_last_pick`) but never written.

## Overhead

With the feature off: none (nothing is compiled). With it on: about 20–40
spans per press, each costing well under a microsecond plus two CPU
cycle-counter reads; the record is built after the press on the main
thread (`record_build_us`, typically under 0.1 ms) and written by a
background thread.

## Adding instrumentation

Use the macros from `src/telemetry/mod.rs`; they compile to nothing
without the feature, so call sites need no `cfg`:

```rust
use jumpkey::{tel_event, tel_record, tel_span};

let span = tel_span!("enumerate", collected = tracing::field::Empty).entered();
// ...
tel_record!(span, "collected", elements.len() as u64);
tel_event!("elements_ready");
```

- Declare fields you'll record later as `tracing::field::Empty`.
- Work on another thread needs an explicit parent: capture
  `tel_current!()` (or a pick's `PickTrace::span()`) before handing
  off, then `tel_span!(parent: &parent, "name")` on the worker.
- On the main thread, enter the pick's trace (`PickTrace::enter`)
  around work for that pick: picks overlap (a hotkey can start one
  while another's action runs), so the current span isn't enough.
- New string fields must be added to the whitelist (`STRING_FIELDS` in
  `src/telemetry/layer.rs`), and must never hold user content.
- Update `bench/schema-example.jsonl` when adding record-level or root
  attribute fields.
