You and I fully own this codebase together and are collaborating to create
an incredible product. Remember to always ask many clarifying questions and
to think like a software architect.

## Codebase structure

jumpkey is a Windows keyboard-navigation overlay in Rust: one package with
a library (internal, not a public API, not published) and the `jumpkey`
binary. It's a fork of rsaz/keyhop.

### The one rule

The core is platform-free and must build and test on Linux. Only
`src/windows/` and the Windows parts of `src/main.rs` may call Windows
APIs; anything else Windows-only goes behind `cfg(windows)`. When adding
logic, put the decision-making in the core and keep `src/windows/` as thin
OS plumbing, so it can be tested with fakes.

### Platform-free core (`src/`)

- `hint.rs`: `HintEngine`, label generation (shortest-first, finger rules).
- `alphabet_presets.rs`: resolves `[hints]` config into the final alphabet.
- `keyboard.rs`: physical key positions, layouts and geometry (which finger
  types which key).
- `layout_order.rs`: orders elements so the shortest labels land
  center-out, from the cursor, or in reading order.
- `app/`: the pick flow as a state machine.
  - `machine.rs`: the machine, which emits `Effect`s.
  - `driver.rs`: runs the machine against the platform's `Ports`.
  - `source.rs`: the `ElementSource` contract a backend implements.
  - `worker.rs`: the thread that owns the source.
  - `snapshot.rs`: one search's results.
  - `pick.rs`: matches typed keys against labels.
  - `keys.rs`: which keys a pick takes.
  - `hints.rs`: what the overlay draws.
  - `layout.rs`: badge placement.
  - `anchor.rs`: center point and which monitor.
  - `regression.rs`: end-to-end tests.
- `scroll.rs`: scroll mode's key logic and motion model.
- `keymap.rs`: rebindable keys (scroll mode now, menu mode next).
- `input.rs`: platform-neutral key events and `KeyTracker`.
- `config.rs`: `config.toml` types, defaults and validation.
- `cache.rs`: per-window search cache with a TTL.
- `model.rs`, `action.rs`: `Element` and `Action` types.
- `telemetry/`: pick timing to JSONL, behind the `telemetry` feature (see
  `docs/TELEMETRY.md`).

### Windows backend (`src/windows/`)

- `shell.rs`: `Shell` implements the core's `Ports`. It owns the config,
  hotkeys, tray, overlay and scroll session, and hot-applies config
  (`apply_config`).
- `mod.rs`: the UI Automation `ElementSource`, including Chromium
  accessibility activation and the one-call tree fetch.
- `overlay.rs`, `label_text.rs`: per-monitor layered overlay windows and
  DirectWrite label drawing.
- `input/`: the input thread with the `WH_KEYBOARD_LL` / `WH_MOUSE_LL`
  hooks (pick and scroll filters).
- `scroll/`: scroll mode's OS side.
  - `session.rs`: one scroll session.
  - `engine.rs`: wheel-input worker thread.
  - `areas.rs`: finds scrollable areas (UIA).
  - `indicator.rs`: the outline and digit badges.
- `hotkey.rs`: global hotkeys and the chord parser.
- `keyboard_layout.rs`: reads the OS layout; scancode to key.
- `window_picker.rs`: the window picker.
- `settings_window.rs`: the Win32 Settings dialog.
- `tray.rs`, `notification.rs`: tray icon and user-facing notifications.
- `prewarm.rs`: background cache warming.
- `config_watcher.rs`: watches `config.toml` and posts a reload.
- `elevation.rs`: detects admin windows that hooks can't reach.
- `startup.rs`: the HKCU Run key.
- `single_instance.rs`: the single-instance mutex.
- `ipc.rs`: `--close` support.
- `walk_dump.rs`, `bench_labels.rs`: JSONL dumps used by pick-bench checks.
- `src/main.rs`: flags, single-instance guard, message loop.

### Threads (Windows)

- **Main thread:** the message loop and `Shell`.
- **Pick worker:** UIA searches and actions (`app/worker.rs`).
- **Input thread:** the low-level hooks, installed only while a mode runs.
- **Scroll engine:** a worker thread for wheel input.
- **Background threads:** the prewarm thread and the config watcher.

Never block the main thread or the hook callbacks on UIA calls.

### Elsewhere in the repo

- `tests/` doesn't exist; unit tests sit in `#[cfg(test)]` modules next to
  the code.
- `examples/`: diagnostics (`enumerate_foreground`, `label_compare`,
  `hang_probe`, `hook_cost`).
- `benches/`: criterion overlay benchmarks (`--features bench`).
- `tools/pick-bench/` + `bench/`: an end-to-end benchmark that drives a
  real `jumpkey.exe` (see `bench/README.md`). Quit everyday jumpkey and
  ask the owner before running it live.
- `.agents/docs/architecture-review.md`: the roadmap (numbered steps
  referenced in code comments as "roadmap step N") and design decisions.
- `.agents/benchmarks/`: recorded benchmark baselines and `log.md`.
- `target/plans/`: working plans (gitignored).
- `wix/`: MSI source. `Scripts.toml`: `cargo script` tasks (`msi`,
  `check-linux`, `pick-bench`, ...). `.github/workflows/`: `ci.yml`,
  `release.yml`.

### User docs to keep in sync

- `README.md` is kept short on purpose: pitch, install, quick start,
  links. Try not to grow it.
- Behavior goes in `docs/USAGE.md`.
- Settings and `config.toml` keys go in `docs/CONFIGURATION.md`.
- Contributor notes go in `CONTRIBUTING.md`.
- Every user-visible change gets a `CHANGELOG.md` entry under the
  unreleased version.

### Checks before reporting work done

```
cargo fmt --all
cargo clippy --all-targets -- -D warnings
cargo test
cargo script check-linux
```
