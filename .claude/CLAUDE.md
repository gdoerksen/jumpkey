You and I fully own this codebase together and are collaborating to create
an incredible product. Remember to always ask many clarifying questions and
to think like a software architect.

## Codebase structure

jumpkey is a Windows keyboard-navigation overlay in Rust: one package with
a library (internal, not a public API, not published) and the `jumpkey`
binary. It started as a fork of rsaz/keyhop and is now independent.

### The one rule

The core is platform-free and must build and test on Linux. Only
`src/windows/` and the Windows parts of `src/main.rs` may call Windows
APIs; anything else Windows-only goes behind `cfg(windows)`. When adding
logic, put the decision-making in the core and keep `src/windows/` as thin
OS plumbing, so it can be tested with fakes.

### Finding your way

Every source file opens with a `//!` summary, so
`grep -r -m1 '^//!' src` gives a map of the code. The layout in brief:

- `src/` (platform-free core): hint labels (`hint.rs`,
  `alphabet_presets.rs`, `keyboard.rs`, `layout_order.rs`), scroll mode's
  logic (`scroll.rs`, `keymap.rs`, `input.rs`), config, cache and the
  shared types.
- `src/app/`: the pick flow as a state machine. `machine.rs` emits
  `Effect`s, `driver.rs` runs them against the platform's `Ports`, and
  `source.rs` is the `ElementSource` contract a backend implements.
- `src/windows/`: Win32 plumbing. `shell.rs` (`Shell`) implements `Ports`
  and owns the config, hotkeys, tray, overlay and scroll session; `mod.rs`
  is the UI Automation `ElementSource`.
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

### Adding a config setting

Nothing checks that one new field reaches every place it needs. Touch all
of these:

1. `src/config.rs`: the field, its default and serde attributes.
2. `src/windows/settings_window.rs`, if it's in the dialog: create the
   control in `show`, read it back in `collect_config`, and check it in
   `validate` if it can be invalid.
3. `Shell::apply_config` in `src/windows/shell.rs`: push it into the
   live subsystem. Skipping this makes a setting that only applies after
   a restart.
4. `src/windows/tray.rs`, if the tray shows it (hotkeys do).
5. `docs/CONFIGURATION.md` and `CHANGELOG.md`.

### Running jumpkey to test

Only one jumpkey runs per Windows session. A second copy prints
"already running" and exits, so `cargo run` does nothing while the
owner's everyday jumpkey is running. Ask before closing it, then run
`jumpkey --close`. On the bench machine PowerToys holds the default
chords, so use other hotkeys there.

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
