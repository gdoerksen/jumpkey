# Contributing to jumpkey

Issues and PRs are welcome.

## Building from source

You need:

- Rust stable with the `x86_64-pc-windows-msvc` toolchain (the regular Rust install on Windows sets this up), and
- Visual Studio Build Tools with the "Desktop development with C++" workload, which provides `link.exe`.

```powershell
git clone https://github.com/gdoerksen/jumpkey
cd jumpkey
cargo run              # debug build, with a console showing live logs
cargo run --release    # release build: no console, logs to %LOCALAPPDATA%\jumpkey\
cargo install --path . # install to ~/.cargo/bin
```

If you see `error: linker 'link.exe' not found`, install the Build Tools.

## Before you push

```powershell
cargo fmt --all
cargo clippy --all-targets -- -D warnings
cargo test
cargo script check-linux     # the core must still build on Linux
```

`cargo script` comes from [`cargo-run`](https://crates.io/crates/cargo-run) (`cargo install --locked cargo-run`); the scripts live in [`Scripts.toml`](Scripts.toml). `check-linux` runs clippy for Linux and, if WSL has Rust installed, the tests inside WSL. CI runs them either way.

## How the code is laid out

jumpkey is one package with a library and a binary. The library is internal structure, so benchmarks, examples and tests can reach the code. It is not a public API, and the crate isn't published to crates.io.

The code splits into a **platform-free core** and a **Windows backend**:

| Where | What |
| --- | --- |
| `src/hint.rs`, `alphabet_presets.rs`, `keyboard.rs`, `layout_order.rs` | Hint labels: which keys, which order, finger rules, keyboard layouts. |
| `src/app/` | The pick flow as a state machine: searching, matching typed keys, placing badges, checking the target before acting. Tested with fakes. |
| `src/scroll.rs`, `keymap.rs`, `input.rs` | Scroll mode's logic, rebindable keys and platform-neutral key events. |
| `src/config.rs`, `cache.rs`, `model.rs`, `action.rs` | Config file, per-window search cache, and the shared element and action types. |
| `src/telemetry/` | Optional pick timing (`telemetry` feature, off in releases; see [docs/TELEMETRY.md](docs/TELEMETRY.md)). |
| `src/windows/` | Everything Win32: UI Automation search, hotkeys, keyboard hook, overlay drawing, tray, Settings dialog, scroll engine, config watcher. `shell.rs` connects it to the core. |
| `src/main.rs` | The binary: flags, single-instance guard, message loop. |

**The rule:** only `src/windows/` and the Windows parts of `main.rs` may call Windows APIs. Anything else that is Windows-only goes behind `cfg(windows)`. This keeps the core testable on Linux and leaves room for other backends.

Other folders:

- `examples/`: small diagnostic programs (`enumerate_foreground`, `label_compare`, `hang_probe`, `hook_cost`).
- `benches/`: criterion benchmarks for overlay drawing (`cargo bench --features bench`).
- `tools/pick-bench/` and `bench/`: an end-to-end benchmark that drives a real `jumpkey.exe` (see [bench/README.md](bench/README.md)).
- `wix/`: the MSI installer source.
- `docs/`: user docs and release runbooks.

## Building the installer

```powershell
cargo install --locked cargo-run cargo-wix
scoop install wixtoolset3              # or WiX 3.14 from wixtoolset.org

cargo script msi                       # cargo build --release + cargo wix
cargo script msi-only                  # MSI only (assumes target/release/jumpkey.exe is current)
cargo script msi-show                  # list target/wix/*.msi
cargo script msi-clean                 # remove target/wix
```

The `msi` script finds WiX from `$env:WIX`, scoop's `wixtoolset3`, or the standard Program Files paths. See [RELEASE_PROCESS.md](RELEASE_PROCESS.md) for cutting a release.
