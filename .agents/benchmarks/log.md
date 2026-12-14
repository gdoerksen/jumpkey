# Benchmark log

Newest first. All times are milliseconds; "p50" is the median press.
"hotkey → visible" = hotkey sent until a jumpkey window is shown
(QueryPerformanceCounter on both ends). "jumpkey CPU" / "target CPU" =
CPU used by jumpkey / by the target app's whole process tree from the
hotkey until the overlay closed.

**Machine for all entries below (2026-11-21):** Intel i5-12600K (16
logical cores), 64 GB RAM, RTX 3070, Windows build 26300 (26H2), bare
metal, AC power, **Balanced** power plan. Monitors: 3440×1440 @ 96 dpi
(primary), 1050×1680 @ 96 dpi (portrait, left), 3840×2160 @ 144 dpi
(right). Release builds.

---

## 2026-12-14: through the menus (roadmap step 7b, PR 2)

A: PR 1 (`target/ab/step7b-pr1.exe`). B: `feat/step7b-menu-chain`
(`target/ab/step7b-pr2.exe`). Release + telemetry, everyday jumpkey
closed. Run `20261214-093744-step7b-pr2-ab` (`--preset baseline`, blocks
of 5); check `*-check-step7b-pr2-full` (28 cases × 10, all 10/10).

The new work runs only after a menu item is picked (the submenu state
read in `perform`, the menu wait), so ordinary picks shouldn't move:

- Mean p50 +0.24 ms; no row over the A/A floor (2.5 % or 4 ms); B faster
  in 12 of 30 rows. Four rows over max(3 %, 2 ms), up to +3.7 ms
  (explorer-folder repeat-press, nested-menu ×2, vscode-repo
  switch-then-press:2000), scattered; terminal-split
  switch-then-press:2000 is −5.6 ms. No timeouts. jumpkey CPU per press
  29.2 vs 28.9 ms; Esc → hidden 1.65 vs 1.68 ms.
- Menu steps (telemetry, check runs): a Win32 submenu is labelled after
  2 polls, ~35–45 ms of `menu_wait`; Backspace up 1 poll.

## 2026-12-14: labels on an open menu (roadmap step 7b, PR 1)

A: PR 3 of step 7a (`target/ab/step7a-pr3.exe`, the code on `main`). B:
`feat/step7b-menu-labels` (`target/ab/step7b-pr1.exe`). Release +
telemetry, Balanced plan, everyday jumpkey closed. Final run
`20261214-*-step7b-pr1-ab5` (`--preset baseline`, blocks of 5); check
`*-step7b-pr1-final-check` (24 cases × 10, all 10/10).

The menu check runs before every element search, so it has to be nearly
free when no menu is open. Five A/B rounds got it there:

| Version | Menu check, p50 / p95 | A/B mean p50 |
|---|---|---|
| 1: all windows above the target searched; focus asked before the search | 5.7 / 17.6 | +3.3 (B slower in 27 of 30 rows) |
| 2: only floating popup windows; focus asked alongside the search, collected after | 0.8 / 1.8 + up to 5.8 waiting | +1.7 |
| 3: focus from a background watcher, started on the first pick | 0.8 / 1.8 | +0.5 (first pick after start: p95 15 ms, once 1.2 s) |
| 4: watcher started with jumpkey | 0.8 / 1.8 | +0.6, no row over the A/A floor |
| 5: walk up from the target instead of `EnumWindows`; UIA objects built lazily | **0.29 / 0.89** | **+0.3** |

- What cost what: UIA `GetFocusedElement` is 1.7–4 ms whatever the app;
  `EnumWindows` copies the whole desktop's window list (~0.5 ms); a
  browser keeps windows above its main one (Vivaldi's small non-popup
  windows, a fresh Edge profile's bubble) that took ~9 ms to search.
- **Final A/B:** no p50 row over the A/A floor (2.5 % or 4 ms); B faster
  in 11 of 30 rows. Six rows over max(3 %, 2 ms), up to +3.3 ms, are
  scattered with no pattern (Explorer `switch-then-press:2000` is
  −5.2 ms). No timeouts. jumpkey CPU per press 28.5 vs 28.5; Esc →
  hidden 1.67 vs 1.74.

## 2026-12-13: per-monitor overlays (roadmap step 7a, PR 2 and PR 3)

A: `main` `d418129` (`target/ab/main-d418129.exe`). B: PR 3
`feat/step7a-per-monitor` `17899af` (`target/ab/step7a-pr3.exe`; PR 2 is
below it). Release + telemetry, Balanced plan, everyday jumpkey closed.
Runs: `20261213-181439-step7a-pr3-ab` (`--preset baseline`, A/B blocks
of 5), `20261213-185916-step7a-pr3-allwin` (dense-list +
explorer-folder, `all_windows`, 20 presses),
`20261213-190341-step7a-pr3-4k` (dense-list on the 4K, repeat-press:300,
20 presses); checks `20261213-175711-check-step7a-pr3` and
`*-check-step7a-pr2`.

- **PR 2 changes no badge position.** A throwaway dump (bench module,
  never committed) laid out picks in memory on main and on PR 2:
  synthetic picks over all three monitors (scattered, dense lists,
  crowded seams, corners, window picks with title pills) and every real
  pick from four check runs, in both styles and shapes. 172 212 badges,
  0 moved, same overlaps, none off its monitor.
- **hotkey → visible (active window), 30 rows:** B faster in **30 of 30**
  rows, by 1.9–11.9 ms at p50 (mean of rows 79.1 → 73.0); no row's p95
  worse by more than max(3 %, 2 ms). Largest gains on repeat presses
  (cache hits, −15 to −40 %), where the 72 MB clear was a big share.
- **all_windows:** dense-list 227.7 → 222.7, explorer-folder 201.6 →
  196.4 (labels on two monitors: `overlay_px` 13 248 000).
- **On the 4K** (labels scaled ×1.5): repeat-press p50 28.1 → 23.9.
  Target CPU 47.9 → 67.9 ms per press there is from which presses
  missed the cache (n = 20, 3 misses each around 160 ms); the 30-row
  baseline shows target CPU 74.0 → 74.9.
- **Other:** 0 timeouts. jumpkey CPU per press 31.3 → 25.2 ms. Private
  bytes 83.0 → 33.1 MB (peak after picks 95 → 43 MB). Longest main-thread
  stall per press p50 9.0 → 3.4 ms, max 13.0 → 7.3 ms.
- **The step 7a cost** (telemetry): `overlay_px` 17 992 800 →
  4 953 600 on the primary, 8 294 400 on the 4K; first-frame `render`
  p50 8.8 → 2.7 ms; `retype` p50 11.8 → 2.9 ms, p95 14.4 → 4.0 ms (check
  runs, n = 90 / 86), one monitor redrawn per key.
- **Live check:** PR 2 21/21 cases 10/10. PR 3 20/21; `pick-click` failed
  its first two reps because the run's very first pick took 5.8 s to show
  (a cold start in the label renderer's first setup, right after a game
  had been running). Two fresh re-runs: first pick 66–68 ms, 3/3 each.
  Main had the same kind of cold first pick in the A/B (2.0 s in
  `overlay_create`). The setup is now timed as `overlay_create`
  (`part = text`, 11.8 ms warm).

## 2026-12-13: DPI manifest and overlay baseline (roadmap step 7a, PR 1)

A: `main` `3a49e8a` (`target/ab/scroll-keys.exe`). B: `feat/step7a-dpi`
(embedded Per-Monitor-V2 manifest, startup awareness check, `overlay_px`
and `retype` telemetry). Release + telemetry, Balanced plan, everyday
jumpkey closed. Runs: `20261213-130546-step7a-pr1-baseline`
(`--preset baseline`, A/B blocks of 5), `20261213-135033-step7a-pr1-allwin`
(dense-list + explorer-folder, `all_windows`, 20 presses), checks
`20261213-135505-check-step7a-pr1` and `20261213-140144-check-step7a-main-retype`.

- **DPI awareness:** B's session record says `per_monitor_v2` from the
  manifest (the string is in B's exe, not A's).
- **hotkey → visible (active window), 30 rows:** no meaningful change.
  B faster in 11 of 30 rows; 27 of 30 within max(3 %, 2 ms). The three
  outside it are cache-hit rows at ~25–40 ms: `edge-dense-list`
  repeat-press +3.7 ms is a mixed row (18 of 30 hits each; B's hits are
  2 ms *faster*, the median just lands differently); `tabs` repeat-press
  +2.0 ms and `nested-menu` switch 2000 ms +3.2 ms are p50 only, p95
  equal or better. Nothing in the change runs per press, so read as noise.
- **all_windows:** dense-list 286.4 → 284.0, explorer-folder 272.4 → 274.8.
- **Other:** 0 timeouts; Esc → hidden 1.24 / 1.26; jumpkey CPU per press
  24.3 / 24.5 ms; private bytes after start 80.4 / 80.3 MB.
- **Live check (B):** all 21 cases 10/10.
- **The cost step 7a targets** (B's telemetry, check run):
  - `overlay_px` = 17 992 800 on every pick (8330 × 2160, the whole
    virtual desktop) → a 72 MB buffer.
  - `retype` (one keystroke's redraw): p50 12.0 ms, p95 15.1 ms (n = 90).
    First-frame `render`: p50 8.7 ms on both builds.
  - `cargo bench --features bench -- frame` (300-row list after one key,
    clear + draw + `UpdateLayeredWindow`): 8.1 ms at 8330 × 2160 vs
    2.0 ms at the primary monitor's 3440 × 1440.

## 2026-12-13: admin-window hand test (roadmap step 6, PR 4b and 5)

By hand, by the owner, on the PR5 build with the review fixes
(`1f2ec72`, before the rebase), jumpkey not elevated. Targets: Task
Manager and an admin terminal. Telemetry confirmed each pick's path.

- **Element picker: nothing to pick.** Every press on an admin window
  ended `outcome = empty` (`overlay_activated = true`): Windows blocks
  UI Automation from a non-elevated process into an elevated one, so
  the search finds no elements. Not a regression: the PR4a build
  (`1a4668f`) behaves the same, and so does clicking admin UI. The
  activated overlay only matters for the window picker (EnumWindows
  sees admin windows) and for a target jumpkey can't query.
- **Window picker with an admin window in front: all 6 steps pass.**
  4 picks (the chosen window came to the front); cancels by Esc, by a
  click inside the admin window and by Alt+Tab (`focus_lost`, the
  review's stuck-labels fix), and by the same hotkey; a menu in a
  normal window stayed open with the element hotkey (no-activate path
  unchanged).
- Esc during the search, before labels show, still isn't seen for an
  admin window (documented gap).

## 2026-12-12: check before acting (roadmap step 6, PR 5)

**Verdict: no cost on the way to the labels.** The check runs after
the label is typed (one bounds read on the worker, ~1 ms), so
hotkey → visible shouldn't move, and doesn't beyond noise.

- **Builds:** A = PR 4b (`feat/step6-no-activate`, 61f7bb4 tree),
  B = PR 5 (`feat/step6-precheck`, uncommitted build). Release with
  `telemetry`.
- **Command:** `pick-bench --preset baseline --exe-a … --exe-b …`
  (`20261212-221229-ab-step6-pr5`, every scenario, 30 presses per
  build per pattern).

| Scenario | repeat-press:300 A / B | switch-then-press:300 A / B | switch-then-press:2000 A / B |
|---|---|---|---|
| dense-list | 25.4 / 26.0 | 162.0 / 161.2 | 161.6 / 161.0 |
| edge-cases | 22.0 / 22.4 | 128.1 / 128.6 | 126.4 / 129.0 |
| edge-dense-list | 19.4 / 22.8 | 161.7 / 161.4 | 166.4 / 167.4 |
| explorer-folder | 21.5 / 24.6 | 152.5 / 152.7 | 151.7 / 151.0 |
| form | 23.2 / 22.9 | 37.1 / 36.9 | 39.7 / 40.1 |
| long-feed | 24.4 / 22.9 | 240.5 / 239.6 | 235.2 / 237.2 |
| nested-menu | 23.8 / 24.1 | 35.4 / 35.8 | 38.9 / 38.8 |
| tabs | 22.7 / 24.3 | 35.2 / 35.0 | 36.5 / 38.9 |
| terminal-split | 21.3 / 22.1 | 29.2 / 29.3 | 31.2 / 34.1 |
| vscode-repo | 21.6 / 24.8 | 71.5 / 69.6 | 64.7 / 63.9 |

- All rows within ±3.4 ms; 12 of 30 faster. The +3 ms `repeat-press`
  rows are the cache-TTL edge again: both builds hit the cache on the
  same presses (18/30 on the browser lists, 30/30 on small pages), and
  the cache-hit medians differ by at most 1.5 ms either way.
- No timeouts. jumpkey CPU per press 33.0 → 33.1 ms. Esc → hidden p50
  1.12 vs 1.14 ms. `foreground_kept` 900/900. Idle 0.023 % vs 0.022 %
  of one core.
- Not measured: label → action time (the check adds one cross-process
  bounds read before acting; right-click and double-click reuse it).

**Live checks** (`step6-pr5-1`, 21 cases × 10): every case 10/10,
including the new `precheck-moved` (cached labels, mover moved: no
click, fresh labels, the new label clicks it) and
`precheck-fresh-moved` (fresh labels, mover moves while they show:
clicked at once, no second search). An earlier run of only the new
cases had one `precheck-moved` miss on the run's very first press (no
overlay within 5 s, before any re-search); it didn't recur.

---

## 2026-12-12: no-activate pick overlay (roadmap step 6, PR 4b)

**Verdict: faster everywhere, and the re-search after every pick (#48)
is gone.** The overlay no longer takes focus (except for an elevated
target); the app keeps it while labels show.

- **Builds:** A = `1a4668f` (main, PR 4a), B = PR 4b
  (`feat/step6-no-activate`, uncommitted build). Release with
  `telemetry`. pick-bench now sends Esc 20 ms after the overlay appears
  instead of waiting for jumpkey to take focus (both builds read Esc
  from the hook).
- **Commands:** `pick-bench --preset baseline --exe-a … --exe-b …`
  (`191708-ab-step6-pr4b`, every scenario, 30 presses per build) and
  `--scenario dense-list --scenario explorer-folder --scope all_windows
  --pattern switch-then-press:300 --pattern repeat-press:300`
  (`200208-ab-step6-pr4b-allwin`).

**A/B, hotkey → visible (ms), active window:**

| Scenario | repeat-press:300 A / B | switch-then-press:300 A / B | switch-then-press:2000 A / B |
|---|---|---|---|
| dense-list | 33.3 / 27.2 | 170.7 / 162.1 | 173.0 / 160.6 |
| edge-cases | 29.2 / 25.1 | 137.9 / 128.3 | 139.0 / 129.1 |
| edge-dense-list | 26.9 / 27.7 | 171.0 / 162.1 | 175.9 / 164.2 |
| explorer-folder | 27.4 / 25.6 | 162.0 / 151.6 | 161.5 / 150.7 |
| form | 30.3 / 27.2 | 48.1 / 37.1 | 51.1 / 43.5 |
| long-feed | 29.5 / 27.7 | 245.8 / 234.7 | 244.9 / 233.5 |
| nested-menu | 31.4 / 24.6 | 46.4 / 35.7 | 49.6 / 37.4 |
| tabs | 28.1 / 27.7 | 46.0 / 34.8 | 50.0 / 40.9 |
| terminal-split | 15.7 / 23.8 | 29.1 / 28.5 | 32.1 / 33.6 |
| vscode-repo | 28.6 / 25.5 | 82.3 / 68.8 | 72.3 / 65.0 |

- 27 of 30 rows faster, mostly 8–12 ms (4–25 %): taking focus cost more
  than the 0.5–3 ms the plan expected. p95 lower in 26 rows. No
  timeouts. `all_windows`: 4–10 % faster (dense-list 233.8 → 224.0,
  explorer-folder 225.7 → 213.6 on switch-then-press:300).
- **#48 gone:** target CPU between repeat presses fell ~85 % (dense-list
  43.2 → 6.8 ms, vscode-repo 150.5 → 34.0, explorer-folder 5.5 → 0.8);
  jumpkey's own between-press CPU 0.7 → 0.2 ms. The target never loses
  the foreground, so the pre-warmer isn't triggered after a pick.
- jumpkey CPU per press 45.1 → 33.1 ms (−27 %); `all_windows` 72.7 →
  60.5 ms. Esc → hidden p50 1.0–1.4 vs 1.2–2.0 ms. Idle CPU 0.038 % vs
  0.027 % of one core.
- `foreground_kept` true on every B press (300 of 300, plus 120 in
  `all_windows`).
- **terminal-split repeat-press:300 +8.1 ms** is the cache-TTL edge
  again (PR 4a entry): B got 11 cache hits to A's 18. Hits alone were
  14.3 vs 16.7 ms (n = 11), misses 29.1 vs 28.3; not settled, watch it.

**Live checks** (`step6-pr4b-2`, 10 repeats): all 19 cases pass,
including `focus-kept` (flipped in `expected-main.json`) and two new
ones. The first run (`step6-pr4b`) failed the new
`switch-to-window-pick` 10/10: with the hook taking the window
picker's hotkey, jumpkey never got `WM_HOTKEY`, and Windows refused
`SetForegroundWindow` (logged every time). The pick filter and scroll
mode now pass that chord on to `RegisterHotKey`;
`switch-to-window-pick` and the new `scroll-to-window-pick` pass 10/10.
The A/B above ran before that change, which only affects the window
hotkey during a pick or scroll mode.

**Not verified:** the elevated-target fallback (overlay takes focus)
needs a hand test in an admin window.

## 2026-12-12: pick keys from the keyboard hook (roadmap step 6, PR 4a)

**Verdict: within noise; one real cost (+0.7 ms, the hook install)
removed by overlapping it with the search.** A pick's keys, clicks, the
wheel and window changes now come from the input thread's hooks; the
overlay still takes focus (PR 4b removes that).

- **Builds:** A = `2e55831` (main, PR 3), B = PR 4a
  (`feat/step6-pick-hook`, uncommitted build). Release with `telemetry`.
- **Command:** `pick-bench --preset baseline --scenario dense-list
  --scenario vscode-repo --scenario terminal-split --exe-a … --exe-b …`
  (`175737-ab-step6-pr4a`), 30 presses per build in blocks of 5.

**A/B, hotkey → visible** (B here installs the hooks before starting the
search; see below for the final order):

| Scenario / pattern | A p50 | B p50 | diff | A p95 | B p95 |
|---|---|---|---|---|---|
| dense-list repeat-press:300 | 28.7 | 33.2 | +15.8 % | 171.2 | 168.8 |
| dense-list switch-then-press:2000 | 170.2 | 169.4 | −0.5 % | 178.3 | 176.4 |
| dense-list switch-then-press:300 | 171.0 | 169.3 | −1.0 % | 193.8 | 177.1 |
| terminal-split repeat-press:300 | 17.8 | 25.0 | +40.2 % | 32.8 | 35.5 |
| terminal-split switch-then-press:2000 | 34.6 | 34.8 | +0.8 % | 43.7 | 39.6 |
| terminal-split switch-then-press:300 | 28.4 | 28.5 | +0.4 % | 30.0 | 30.5 |
| vscode-repo repeat-press:300 | 30.9 | 30.3 | −1.8 % | 79.0 | 76.4 |
| vscode-repo switch-then-press:2000 | 72.5 | 75.0 | +3.5 % | 80.1 | 86.0 |
| vscode-repo switch-then-press:300 | 75.1 | 74.0 | −1.5 % | 95.6 | 77.9 |

- Median |difference| 1.5 %. No timeouts. Esc → hidden is faster in
  every row (p50 4.0–9.2 vs 4.4–11.5 ms): Esc no longer waits for the
  overlay's own message queue.
- jumpkey CPU per press 36.6 vs 35.5 ms. Idle CPU 0.036 % vs 0.046 % of
  one core (one 10 s sample each).
- **The repeat-press rows are not a slowdown.** Each press there is
  either a cache hit (search ~0.3 ms) or a miss (~16–145 ms): the 500 ms
  cache TTL counts from the walk's start, and the next press comes about
  30 + Esc + 10 + 300 ms later, right at the edge. The median moves with
  the hit/miss mix (terminal-split: 13 hits in B vs 18 in A). Split by
  mode, hits were +1.1 / +1.7 / −1.2 ms and misses within ±3 ms; a
  re-run of those rows (`ab-step6-pr4a-repeat`) gave equal hit counts.
  Telemetry's only significant change was hotkey → enum_start +0.78 ms
  (the hook install, `hook_install_us` p50 0.4–0.7 ms, p95 ≤ 1.7 ms).
- **Fix:** the element search now goes to the worker before the hooks
  are installed (labels still can't show first: the reply is handled on
  the main thread after that). Re-run (`ab-step6-pr4a-repeat2`):
  hotkey → enum_start +0.05 / −0.01 ms, hotkey → visible p50 +0.8 /
  +0.6 ms (dense-list / terminal-split), within the gate.
- Main-thread stall max on terminal-split repeat presses is +3.5 ms
  (p50 14.7 vs 11.2 ms), significant but under the 20 ms target; not
  yet traced (candidates: waiting for the input thread to install and
  to leave). Re-check in PR 4b, which changes the show path.

**Live checks** (`step6-pr4a-2`, 10 repeats): every case as expected,
and `menu-win32` now passes 10/10 (Esc reaches jumpkey while a Win32
popup menu is open); `expected-main.json` updated. `focus-kept` still
fails, for PR 4b. The first run (`step6-pr4a`) failed `pick-modifiers`
on every Shift repetition and 1–2 of 10 in six other cases: the hook
was installed while the hotkey's releases were already in flight, so
it never saw them. The seeded Shift then hid a real Shift, and the
seeded hotkey key made the next real press look like a repeat (taken as
a label key, or by a pick still draining). Before each event the filter
now drops held keys that `GetAsyncKeyState` says are up.

## 2026-12-12: shared input thread, scroll mode on it (roadmap step 6, PR 3)

**Verdict: no change to picking or scroll mode; idle cost unchanged.**
Scroll mode's hooks now install on one long-lived input thread instead
of a thread started per session.

- **Builds:** A = `80f2a2d` (main, PR 2b), B = PR 3
  (`feat/step6-input`, uncommitted build). Release with `telemetry`.
- **Command:** `pick-bench --preset baseline --scenario dense-list
  --scenario vscode-repo --scenario terminal-split --exe-a … --exe-b …`
  (`150823-ab-step6-pr3`): three scenarios × three patterns, 30 presses
  per build in alternating blocks of 5.

**A/B, hotkey → visible:**

| Scenario / pattern | A p50 | B p50 | diff | A p95 | B p95 |
|---|---|---|---|---|---|
| dense-list repeat-press:300 | 27.1 | 27.3 | +0.7 % | 172.8 | 173.7 |
| dense-list switch-then-press:2000 | 170.0 | 168.9 | −0.7 % | 177.3 | 175.2 |
| dense-list switch-then-press:300 | 168.8 | 169.1 | +0.2 % | 174.8 | 174.0 |
| terminal-split repeat-press:300 | 15.6 | 15.0 | −4.1 % | 29.4 | 30.5 |
| terminal-split switch-then-press:2000 | 34.5 | 32.8 | −4.9 % | 40.3 | 41.4 |
| terminal-split switch-then-press:300 | 28.7 | 28.3 | −1.5 % | 30.8 | 29.9 |
| vscode-repo repeat-press:300 | 28.7 | 28.9 | +0.8 % | 77.6 | 75.5 |
| vscode-repo switch-then-press:2000 | 72.6 | 74.6 | +2.8 % | 81.2 | 84.7 |
| vscode-repo switch-then-press:300 | 73.9 | 74.0 | +0.1 % | 122.7 | 78.7 |

- Median |difference| 0.8 %. Every row is within the gate (max(3 %,
  2 ms)): the terminal-split rows over 3 % are 0.6 and 1.7 ms. No
  timeouts.
- Esc → hidden p50 8.4 vs 9.1 ms. Main-thread stall p95 30.9 vs 31.0 ms.
- jumpkey CPU per press 36.6 vs 36.3 ms. **Idle CPU** 0.047 % vs 0.050 %
  of one core (one 10 s sample each): the idle input thread costs
  nothing measurable.

**Hook install (`hook_install_us`, new on the `scroll` record):** 0.13–
1.3 ms over 20 sessions in the scroll checks, under the 2 ms target.

**Live checks** (`step6-pr3`, 10 repeats): every case as expected.
New `scroll-basic` and `scroll-to-pick` pass 10/10 on both main and PR 3
(behaviour unchanged). `scroll-basic` first failed 5/10 because the
test box ran out of room scrolling down (jumpkey's records showed every
key handled); the check now alternates `j` and `k` and waits for the
page's scroll count.

## 2026-12-12: search on a worker, pick state machine (roadmap step 6, PR 2b)

**Verdict: same speed, and the main thread no longer stalls on the
search.** Hotkeys now close a pick instead of queueing.

- **Builds:** A = `eb99191` (main), B = PR 2b (`feat/step6-shell`,
  uncommitted build). Release with `telemetry`; B writes schema 2.
- **Command:** `pick-bench --preset baseline --exe-a … --exe-b …`
  (`131559-ab-step6-pr2b`): every scenario × three patterns,
  active-window scope, 30 presses per build in alternating blocks of 5.

**A/B, hotkey → visible p50:** 28 of 30 rows within noise (median
|difference| 1.5 %). The two outside it are `repeat-press:300` rows
going opposite ways (form −6.7 ms, terminal-split +5.0 ms). Those rows
alternate cache hit (~14 ms) and miss (~28 ms), so the median lands in
either mode; means agree (all repeat-press rows 61.3 vs 61.6 ms, every
scenario within ±1.6 ms but edge-dense-list +3.2 ms on 115). No
timeouts on either. jumpkey CPU per press 40.6 vs 40.9 ms. Esc → hidden
unchanged.

**Main thread stalls (`main_block_us_max`, hotkey → hidden):**

| Scenario (switch-then-press:300) | A p50 | B p50 |
|---|---|---|
| long-feed | 211.9 | 25.2 |
| dense-list | 145.7 | 23.8 |
| edge-dense-list | 141.3 | 13.8 |
| explorer-folder | 83.6 | 20.3 |
| vscode-repo | 69.9 | 24.3 |
| terminal-split | 14.2 | 10.0 |

All presses: p95 209 → 30 ms, max 272 → 36 ms. The plan's target was
under 20 ms; what's left is drawing the labels, which stays on the main
thread (span p50: `render` 19.4, `show_focus` 5.4, `overlay_state`
1.2 ms), not the search.

**The hop to the worker costs microseconds:** `search_queue_us` p50
15 µs (p95 73, max 228); `reply_us` p50 18 µs (p95 220 µs, max 3.6 ms);
elements_ready → labels_ready 0.05 → 0.09 ms. labels_ready → first_ulw
and first_ulw → shown unchanged (20.6 and 5.4 ms).

**Live checks** (`130803-check-step6-pr2b`, 10 repeats):
`toggle` and `toggle-during-search` 0/10 → 10/10; everything else as
on main (`focus-kept`, `menu-win32` still fail until PR 4). `rapid-x3`
showed open → closed by the hotkey → open with nothing queued, but the
check expected the second press to land during the search; on the small
check page the first labels are already up by then. The check now
accepts one or two overlays as long as one is open at the end and
nothing follows Esc: 10/10 on B, and main still fails it (queued
presses leave labels up after Esc). 150 schema-2 records, none
incomplete, no dropped fields; `cancel_by = hotkey` 30 times.

Idle CPU was measured once per build (0.45 vs 0.05 % of a core), too
few samples to read anything into.

---

## 2026-12-12: pick flow on snapshots (roadmap step 6, PR 1b)

**Verdict: no change anyone can see, once a cache race was fixed.**

- **Builds:** A = `fd3f26e` (main), B = `950c952` (PR 1b), then
  `7f81da3` (PR 1b with the fix below). Release with `telemetry`.
- **Command:** `pick-bench --preset baseline --exe-a … --exe-b …`
  (`102455-ab-step6-pr1b`): every scenario × three patterns,
  active-window scope, 30 presses per build in alternating blocks of 5.

**A/B, hotkey → visible p50:** 29 of 30 scenario × pattern rows were
within noise (median |difference| 1.5 %; the floor is about 2.5 % or
4 ms). No timeouts. jumpkey CPU per press 34.2 vs 34.4 ms; idle CPU,
Esc → hidden and main-thread stalls unchanged. The rows just over the
floor (VS Code `switch-then-press:300` +5 %, tabs
`switch-then-press:2000` +6.5 %, Explorer −2.5 to −2.8 %) didn't
repeat a pattern and are treated as noise.

**The exception: Edge `repeat-press:300`, p50 14.7 → 167 ms.** Every
block on B went hit, miss, *rejected*, hit, miss instead of main's hit,
miss, hit, miss, hit. A debug-logged rerun (`114301-edge-race`) showed
why:

- The pre-warm worker starts walking Edge just before the press does,
  and both walks take about 250–275 ms.
- Whichever walk finishes last owns the cache entry. On main the
  press finished ~15 ms after the pre-warm; on B the press's walk is
  ~14 ms faster, so the pre-warm finished ~5 ms after it and replaced
  the press's entry. The next press refuses pre-warm entries and
  walks again.
- The race is on main too; main was winning it by luck.

**Fix (`7f81da3`): the newest walk wins.** Entries record when their
walk started, and an insert only replaces an entry whose walk started
no later. Rerun (`edge-race-fixed`): B's blocks match main's (hit,
miss, hit, miss, hit, no rejections; the cache kept the press's walk
12 times), and B's misses were ~13 ms faster (about 267 vs 282 ms).

**Live checks (`--check`, `expected-main.json`):** identical to PR 0 on
both `950c952` and `7f81da3`. 9 cases pass 10/10; the 5 known failures
(`focus-kept`, `toggle`, `toggle-during-search`, `rapid-x3`,
`menu-win32`) fail the same way, for PR 2 and PR 4 to fix.

**Not re-run:** the full A/B on `7f81da3`. The fix only matters when
two walks of the same window overlap.

**Where the hour went** (wall time 60.2 min, from the records):

| Phase | Time |
|---|---|
| Restarting jumpkey between blocks (330 × ~4.5 s; startup ~2.9 s) | 26.9 min |
| Presses, `switch-then-press:2000` | 19.7 min |
| Presses, `switch-then-press:300` | 6.1 min |
| Presses, `repeat-press:300` | 3.2 min |
| Scenario changes | 2.2 min |
| Pattern changes | 1.7 min |
| Idle measurement (once per build) | 20 s |

Removing the startup splash (PR #43) should take ~2.5 s off each
restart, roughly 15 min per baseline run.

---

## 2026-11-22: baseline before step 6 (`222443-baseline-step6-pr0`)

**The reference for roadmap step 6.** It replaces `154236-baseline`,
which predates the step 2 walk speedup. Raw records:
`baseline-db1e280/` (`iterations.jsonl`, `manifest.json`, and the
`--check` results as `check-main.jsonl`).

- **App:** `db1e280` (main) plus the step 6 PR 0 harness changes. The
  only app change is the telemetry-only labels file, off unless
  `JUMPKEY_BENCH_LABELS` is set (it isn't for the benchmark).
- **Build:** release with `telemetry`.
- **Command:** `pick-bench --preset baseline`: every scenario ×
  `switch-then-press:300`, `switch-then-press:2000`, `repeat-press:300`,
  active-window scope, 30 presses each.
- **Run:** 900 presses, 0 timeouts, no power warnings.

New in this run: the responsiveness probe. It sends `WM_NULL` to
jumpkey's IPC window every 5 ms; the "stall" column is the longest gap
in which jumpkey's main thread handled no message during a press.

| Scenario | p50 2000 ms | p95 2000 ms | p50 300 ms | repeat-press: cache hits | repeat-press: misses p50 | main-thread stall p50 | jumpkey CPU | target CPU |
|---|---|---|---|---|---|---|---|---|
| long-feed | 241 | 248 | 243 | 15/30 at 26 | 233 | 206 | 81 | 235 |
| dense-list | 163 | 168 | 162 | 14/30 at 19 | 161 | 138 | 58 | 171 |
| explorer-folder | 162 | 178 | 165 | 15/30 at 25 | 175 | 84 | 50 | 123 |
| edge-dense-list | 158 | 166 | 154 | 15/30 at 14 | 260 | 137 | 53 | 139 |
| edge-cases | 134 | 139 | 135 | 15/30 at 26 | 131 | 113 | 54 | 152 |
| vscode-repo | 72 | 94 | 85 | 14/30 at 21 | 75 | 62 | 38 | 105 |
| nested-menu | 48 | 53 | 46 | 15/30 at 26 | 44 | 39 | 31 | 72 |
| tabs | 47 | 54 | 46 | 15/30 at 27 | 35 | 39 | 30 | 73 |
| form | 42 | 53 | 48 | 15/30 at 26 | 47 | 34 | 29 | 70 |
| terminal-split | 31 | 36 | 29 | 24/30 at 16 | 31 | 15 | 20 | 18 |

hotkey → visible in ms. CPU is the mean ms per press at 2000 ms. jumpkey
private bytes were 79–99 MB. Idle CPU in the 10 s after start was 0.06 %
of one core.

**Where the time goes** (`scripts/telemetry_summary.py`, dense-list at
2000 ms, p50):

| Step | ms |
|---|---|
| Search | 139 |
| Drawing the first frame | 20 |
| Showing and taking focus | 5 |
| Labels, sort, layout | < 1.5 |

The 20 ms frame is mostly clearing the buffer for the whole virtual
desktop (three monitors, #12, step 7).

**A/A noise floor** (`aa-step6-pr0`: the same exe as A and B, 30 presses
each, blocks of 5):

| Scenario | p50 A | p50 B | Difference |
|---|---|---|---|
| dense-list | 165.2 | 162.3 | 1.8 % |
| explorer-folder | 162.6 | 158.7 | 2.4 % |

The script's bootstrap marked the Explorer difference (−3.9 ms) as
significant even though both builds were identical. The bootstrap
treats presses as independent, but presses within one jumpkey start
(block) aren't. So for step 6, a change counts only if it beats both the
A/A floor (about 2.5 % or 4 ms) and the bootstrap interval.

**Live checks** (`pick-bench --check`, 14 cases × 10):

| Result | Cases |
|---|---|
| Pass 10/10 | `pick-click`, `pick-modifiers`, `prefix-backspace`, `esc-cancel`, `wheel-cancel`, `click-cancel`, `foreground-cancel`, `window-pick`, `lone-alt` |
| Fail 10/10 | `focus-kept`, `toggle`, `toggle-during-search`, `rapid-x3`, `menu-win32` |

The failures match the step 6 plan, with one worse than expected: with a
Win32 popup menu open, the overlay shows but can't take focus. Esc goes
to the menu, so the labels stay up until a wheel turn. In that state
`jumpkey --close` doesn't work either, because the overlay's nested loop
swallows the quit message. Recorded in `bench/check/expected-main.json`.

**Hook cost** (`examples/hook_cost.rs`, 1000 iterations × 2 runs; the
cost of installing the hook per pick):

| Measure | p50 | p99 |
|---|---|---|
| Installing both low-level hooks | 1.5 µs | 5 µs |
| Removing both | 1.8 µs | 3.4 µs |
| A full enter + leave through a thread with two message round trips | 22 µs | 39 µs |

**What this shows:**

- **Faster than the old baseline.** Browser pages run at 4–5× the old
  baseline's speed (step 2), and desktop apps are unchanged.
- **The search blocks the main thread.** The stall column tracks the
  search time on browser pages, which is what PR 2 removes.
- **Explorer's stall is about half its press time (84 of 162 ms).** The
  main thread handled messages partway through that search, which fits
  UI Automation's cross-process calls pumping messages on the calling
  thread. Messages dispatched mid-search are another reason to move
  searches to a worker.
- **The hook costs nothing measurable.** Installing it per pick, as
  decided for step 6, adds tens of microseconds.

---

## 2026-11-22: hook spike (roadmap step 4)

`examples/hook_spike.rs` on branch `spike/hook`, release build, same
machine. Findings and the menu matrix: architecture review #34.

**Hook latency** (`SendInput` → `WH_KEYBOARD_LL` callback, 100 tagged
events, 3 runs): p50 99–108 µs, p95 235–241 µs, max 381–522 µs. A
fourth run, started right after a build, showed p50 66 µs but p95 4.3 ms
and one event at 328 ms. That is delivery delay on a busy machine, not
time in the callback, and no key leaked.

**60 s idle wait** (`menus-wait 60`): all 9 menus still open, the overlay
still above them, and the hook still swallowing keys afterwards.

**Hook stalls** (`LowLevelHooksTimeout` not set):

| Stall in callback | Stalled key leaked | Leak after | Later keys reach hook and are swallowed |
|---|---|---|---|
| 300 ms | no | — | 5/5 |
| 1,000 ms | yes | 319 ms | 5/5 |
| 5,000 ms | yes | 318 ms | 5/5 |
| 3 / 10 / 20 × 500 ms in a row | — | — | yes (hook not removed) |

**Scroll areas** (Vivaldi, throwaway profile, 1600×1000, 5 runs; median
ms, scrollable areas found):

| Page | `FindAll(IsScrollPatternAvailable)` | one-call tree + filter | point + walk up | areas found |
|---|---|---|---|---|
| scroll-areas | 11 | 14 (238 nodes) | 2 | 2 of 6 (page, sidebar) |
| scroll-areas, marked up¹ | 11 | 14 | 2 | 5 of 6 |
| dense-list | 38 | 69 (2,111 nodes) | 3 | 1 (page) |
| long-feed | 58 | 116 (3,706 nodes) | 3 | 1 (page) |

¹ The same page with `tabindex` on the code block, `role="region"` on
the card strip and `role="group"` on the outer nested scroller. The
unmarked inner scroller stays invisible.

---

## 2026-11-22: faster browser walk (roadmap step 2 PR 3) and the spike

**Spike** (`spike-<mode>-<scenario>`, branch `spike/browser-walk` at
`ec753d8`): one build, mode from the exe name, current vs mode, 10 presses
at `switch-then-press:2000`, p50:

| Scenario | current | prune | subtree cache |
|---|---|---|---|
| dense-list | ~790 | 249 | 166 |
| long-feed | ~1,360 | 163 | 251 |
| edge-cases | ~640 | 259 | 138 |
| form | ~90 | 94 | 53 |

Prune visited 3–8× fewer nodes but lost the 3 labels of edge-cases'
fixed popover (its DOM parent is far below the viewport). Subtree cache
lost nothing. Subtree cache was chosen.

**PR 3** (`pr3-<scenario>`): branch `perf/browser-walk` vs main
`1bfa07c`, telemetry release builds, 10 presses per build:

| Scenario | p50 2000 main → PR 3 | p95 2000 | repeat-press miss (p95) | target CPU |
|---|---|---|---|---|
| dense-list | 721 → 165 | 730 → 175 | 742 → 170 | 573 → 167 |
| long-feed | 1,296 → 243 | 1,360 → 249 | 1,350 → 243 | 1,003 → 226 |
| edge-cases | 608 → 133 | 631 → 144 | 616 → 134 | 484 → 131 |
| form | 90 → 53 | 104 → 58 | 95 → 50 | 91 → 62 |
| nested-menu | 86 → 48 | 100 → 55 | 93 → 49 | 85 → 56 |
| tabs | 87 → 46 | 100 → 56 | 89 → 48 | 94 → 57 |

A/A (main vs main, dense-list): 744 vs 731, so ~2 % noise. Desktop
unchanged (explorer-folder 156 vs 154, vscode-repo 80 vs 75, 5 presses).
jumpkey private bytes +5–17 MB after big walks. `walk_diff.py`: no
missing elements on any scenario; PR 3 adds the same 4 disabled
Vivaldi buttons in some presses (see review #41). A probe build logged
those buttons as `IsEnabled=true` in 6/8 one-call fetches.

Also seen: main's first press on dense-list (the batch's first, cold
Vivaldi) still showed nothing after the #53 fix's 3 attempts (~370 ms,
6 nodes visited, no `Document`).

---

## 2026-11-21: empty first press fix (#53, roadmap step 2 PR 2)

Branch `fix/browser-empty-first-press` vs main `6168e3c`, telemetry
release builds.

- **A/B** (`pr53-ab`): the 6 Vivaldi scenarios × `switch-then-press:2000`
  and `repeat-press:300`, 10 presses per build. p50 changes from −16.5 to
  +24.8 ms (−2.7 % to +3.3 %; tabs `repeat-press` +6 ms on a 28 ms cache
  hit), i.e. noise. The branch's 108 hotkey walks all took 1 attempt.
- **Fresh page** (`fp-<build>-<scenario>-<n>`): each build alone, each
  scenario 3 times, so every run's first press hits a just-opened
  window. Main: no overlay on the first press in 2/18 (long-feed,
  nested-menu), plus 1/6 in the A/B run (dense-list). Branch: 0/18; it
  retried 3 first presses (tabs, dense-list, form), each succeeding on
  the second attempt with the full element count, at 0.7–1.3 s for the
  walk.

---

## 2026-11-21: baseline before the refactor (`154236-baseline`)

**The reference for comparing refactors.** Raw records:
`baseline-a4d2f52/`. App commit `a4d2f52` (main). `pick-bench --preset
baseline` (harness from `fix/bench-startup-wait`: waits for the splash,
retries the first press): every scenario × `switch-then-press:300`,
`switch-then-press:2000`, `repeat-press:300`, active-window scope, 30
presses each (810 presses, 0 timeouts). Throwaway browser profiles,
1600×1000 on the primary monitor (96 dpi), Balanced power plan as for
every entry here.

| Scenario | p50 2000 ms | p95 2000 ms | p50 300 ms | repeat-press: cache hits | repeat-press: misses p50 | jumpkey CPU | target CPU |
|---|---|---|---|---|---|---|---|
| long-feed | 1272 | 1324 | 1266 | 14/30 at 26 | 1263 | 421 | 994 |
| dense-list | 748 | 778 | 742 | 15/30 at 26 | 758 | 253 | 597 |
| edge-dense-list | 731 | 966 | 744 | 15/30 at 25 | 990 | 261 | 587 |
| explorer-folder | 155 | 161 | 160 | 15/30 at 25 | 155 | 48 | 111 |
| form | 89 | 96 | 90 | 13/30 at 25 | 83 | 44 | 88 |
| tabs | 86 | 91 | 84 | 15/30 at 25 | 85 | 43 | 94 |
| nested-menu | 85 | 93 | 77 | 14/30 at 26 | 85 | 42 | 90 |
| vscode-repo | 70 | 83 | 74 | 15/30 at 26 | 74 | 37 | 82 |
| terminal-split | 37 | 50 | 33 | 18/30 at 25 | 37 | 22 | 17 |

hotkey → visible in ms; CPU = mean ms per press at 2000 ms. "Cache
hits" = repeat presses under 30 ms (for Terminal a full search is barely
slower, so its split is approximate). jumpkey private bytes 75–85 MB.
Idle CPU in the 10 s after start: 2.5 % of one core.

First press after start (ms, the three jumpkey starts per scenario):

| Scenario | 1st start | 2nd | 3rd |
|---|---|---|---|
| long-feed | 1774 | 1422 | 1489 |
| form | 1224 | 121 | 114 |
| tabs | 1133 | 116 | 115 |
| dense-list | 923 | 764 | 757 |
| edge-dense-list | 852 | 849 | 852 |
| nested-menu | 118 (2nd try) | 109 | 113 |
| explorer-folder | 175 | 181 | 178 |
| vscode-repo | 119 | 99 | 106 |
| terminal-split | 68 | 70 | 63 |

On small Vivaldi pages the first press on a freshly opened page costs
~1.1–1.2 s (Chromium building its accessibility tree), later starts
~0.1 s. On the big pages the first press is within ~1.5× of a normal
press. nested-menu's first try showed nothing (see below); its 118 ms is
the second try, after the page had warmed up, so it isn't a cold value.
Startup (spawn → splash closed) 2.93 s, once 4.7 s.

In-app telemetry from the same day (PR #26, dense-list, 10 presses): 98 %
of a press is the browser walk's tree search (~930 ms, 2,111 nodes
visited for 134 elements); overlay drawing ~19 ms, show + focus ~10 ms,
labels and sort < 0.2 ms.

### What this shows

- **Waiting 300 ms or 2 s after switching makes no difference** (742 vs
  748 on dense-list): the cache-warming walk never finishes in time to
  help, so every press after a switch is a full search.
- **The cache only helps an immediate retry, and only every other
  time:** repeat presses alternate between a hit (~25 ms) and a full
  search. An entry expires 500 ms after it was stored and a hit doesn't
  refresh it, so the press after a hit misses.
- **Browser pages are 10–35× slower than desktop apps** and scale with
  page size (form 89 → dense-list 748 → long-feed 1272), not label
  count. This is the walk visiting the whole page, off-screen included
  (review #41); it's where a refactor can win the most.
- Desktop apps (UIA server-side search) are 37–155 ms; only Terminal
  meets the README's 50 ms goal at p50.
- edge-dense-list p95 (966) and its repeat-press misses (990) are well
  above its p50: Edge occasionally takes ~250 ms longer on the same page.
- **jumpkey sometimes stalls 3–5 s before its splash appears** while a
  freshly launched browser is busy (4 of the last 5 runs had at least
  one). Not investigated; something in startup before the splash is
  shown waits on other processes.
- **Open issue, user-visible: a press right after opening a page can
  show nothing.** nested-menu's first press found no elements on the
  freshly opened Vivaldi page (jumpkey logs "no interactable elements"),
  so no overlay appeared; the same happened in two runs before the
  harness retried. Likely the browser was still busy and the 50 ms
  accessibility activation timed out. pick-bench now retries and records
  `first_press_attempts`, so this stays visible in the data but isn't in
  the main numbers. Both this and the startup stall are worth fixing in
  jumpkey.

---

## 2026-11-21: smoke test of every scenario (`122329-smoke`)

App commit `7a9c8ce` (main). `pick-bench --all --pattern
switch-then-press:2000 --scope active_window --iterations 2`, throwaway
browser profiles, 1600×1000 on the primary monitor (96 dpi). **Only 2
presses each, so treat these as rough orders of magnitude, not a
baseline.**

| Scenario | App | Labels | hotkey → visible | jumpkey CPU | target CPU | first press after start |
|---|---|---|---|---|---|---|
| long-feed | Vivaldi | 65 | 1357–1404 | 467 | 1788 | 2274 |
| dense-list | Vivaldi | 135 | 733–794 | 266 | 887 | 2033 |
| edge-dense-list | Edge | 124 | 743–753 | 248 | 565 | 867 |
| vscode-repo | VS Code | 96–100 | 115–172 | 60 | 296 | 112 |
| explorer-folder | Explorer | 178 | 145–156 | 43 | 115 | 176 |
| nested-menu | Vivaldi | 58 | 84–90 | 46 | 102 | 2263 |
| tabs | Vivaldi | 66 | 81–88 | 43 | 188 | 1338 |
| form | Vivaldi | 64 | 79–90 | 42 | 96 | 2326 |
| terminal-split | Windows Terminal | 12 | 29–31 | 19 | 17 | 70 |

(Label counts from jumpkey's log, matched to scenarios by jumpkey
restarts, which happen once per scenario.)

**Correction (found later the same day):** in the first two scenarios
(dense-list, long-feed) jumpkey took ~4 s before its splash appeared.
pick-bench only waited 3 s for a window, so it pressed the hotkey before
jumpkey had registered it and timed the splash instead. Their "first
press after start" values (2033, 2274) are not real; the other rows are
unaffected (no stall in jumpkey's log), and the per-press columns are
fine. pick-bench now waits up to 15 s for the splash and records
`startup_ms`.

**Target CPU method fixed after this run:** the harness summed the
window process's whole tree. For Explorer that's the shell (69
processes: the real Vivaldi, Claude, shells, tray apps); for VS Code and
Terminal it included their shells. It now counts only descendants
running the same exe. A re-check (`144414-fixcheck`, 3 presses each)
counted 1 process for Explorer and Terminal and 10 for VS Code, with
nearly the same numbers (Explorer 118 ms, Terminal 16–19 ms, VS Code
76–366 ms target CPU), so the values above stand; the other processes
were idle.

### What this shows

- **Page size dominates.** Small pages (form, tabs, menus) take
  80–90 ms; the 500-row list ~750 ms; the long, mostly off-screen feed
  ~1.4 s with only 65 labels. Same conclusion as the dense-list runs:
  jumpkey's browser walk visits the whole page (review #41).
- **Desktop apps are fast** (Explorer 150 ms, Terminal 30 ms) because
  they use one server-side UIA search instead of the node-by-node
  browser walk. VS Code (Electron, but on the desktop path, review #39)
  is 115–170 ms.
- **The first press on a freshly opened Vivaldi page costs ~2–2.3 s**
  regardless of page size (Chromium building its accessibility tree);
  Edge's first press wasn't slow, probably because its tree was already
  built during load.
- Only Terminal is within the README's 50 ms goal.

---

## 2026-11-21: first measurements of the element picker (dense-list)

Scenario `dense-list` (Vivaldi, `bench/fixtures/dense-list.html`, 500
rows each with a link, checkbox and star button), active-window scope.

App commits: `7fc27d6` (first run), then `3ada261` (= `7fc27d6` + the
splash-hotkey fix from PR #24, squash-merged to main as `7a9c8ce`). The
fix only affects presses during the splash screen, not these timings.

| Run | Pattern | Window, DPI | Profile | Labels | n | p50 | p95 | min–max | jumpkey CPU | target CPU |
|---|---|---|---|---|---|---|---|---|---|---|
| `114111-spike` | switch-then-press:300 | not placed (likely maximized on the 4K), 144 | real | 182 | 10 | 778 | 1025 | 757–1025 | 251 | 631 |
| `115940-dense-mon-primary` | switch-then-press:300 | 1600×1000 on ultrawide, 96 | real | 134 | 10 | 901 | 928 | 883–928 | 271 | 893 |
| `120006-dense-mon-2` | switch-then-press:300 | 1600×1000 on 4K, 144 | real | 99 | 10 | 902 | 943 | 892–943 | 283 | 871 |
| `121128-aa-dense` build a | switch-then-press:2000 | 1600×1000 on ultrawide, 96 | throwaway | 134 | 20 | 870 | 934 | 763–934 | 274 | 699 |
| `121128-aa-dense` build b (same exe) | switch-then-press:2000 | 1600×1000 on ultrawide, 96 | throwaway | 134 | 20 | 872 | 915 | 783–918 | 289 | 709 |

Other measurements from the same runs:

- **First press on a freshly opened page: ~2.5 s** (2478 ms, first block
  of the A/A run, new browser profile). Later first-presses after a
  jumpkey restart, same page: 806–944 ms. Chromium builds its
  accessibility tree on first request, so the very first pick on a new
  page or tab is about 3x slower.
- **Press during the splash** (`115437-splash-fix`, with the fix): the
  overlay appeared 2.6 s after the press (rest of the 2.5 s splash + one
  search). Without the fix it never appeared until another message
  arrived (20 s in the test).
- **jumpkey memory: ~77 MB private bytes**, constant across presses. The
  overlay buffer covers the whole virtual desktop: (1050 + 3440 + 3840)
  × 2160 × 4 bytes ≈ 72 MB (review #12).
- **jumpkey idle CPU:** 0.04–0.07 % of one core normally; **3.7 %** in
  the 10 s right after a freshly started browser window settled,
  presumably the cache-warming thread reacting to window move events
  (review #10). Worth checking with in-app telemetry.
- Target process tree: 28 processes with the real Vivaldi profile, 8
  with a throwaway profile.

### What this shows

- **Every pick is a cold search, and it's slow:** ~870–900 ms
  hotkey → visible on a 500-row page, against the README's 50 ms goal.
  The 500 ms cache doesn't help normal use: entries expire 500 ms after
  they're stored, and a search takes longer than that.
- **Time follows page size, not label count.** The same window showed 99
  labels at 144 dpi and 134 at 96 dpi, with identical times (901 vs 902).
  jumpkey walks the whole page, off-screen rows included (review #41).
- **Monitor/DPI doesn't affect speed**, only how many labels fit.
- **Noise floor (A/A, n = 20 per build):** identical builds differed by
  +2.4 ms at the median, bootstrap 95 % interval −23 to +62 ms. With 20
  presses per build, only changes larger than ~60 ms (~7 %) are
  reliably detectable. Use 30+ presses for finer comparisons.
- **Vivaldi's own state matters:** with the real profile, target CPU
  moved from 631 to ~880 ms between runs an hour apart, and p50 from 778
  to 901. Runs with the real profile aren't comparable with each other;
  hence throwaway profiles in the harness from the A/A run on.

### Not comparable with later runs

The first four rows use the old default pattern (300 ms wait, racing the
cache-warming search) and/or the real browser profile. Compare future
runs against the A/A rows: `switch-then-press:2000`, throwaway profile,
1600×1000 on the primary monitor, or better, against the baseline
(`154236-baseline`, above).
