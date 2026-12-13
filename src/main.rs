//! `jumpkey` — system-wide keyboard navigation overlay.
//!
//! Two leader chords:
//!
//! - `Ctrl + Shift + Space` — pick an interactable element inside the
//!   currently-focused window and invoke it.
//! - `Ctrl + Alt + Space` — pick a top-level window across all monitors
//!   and bring it to the foreground.
//!
//! While the element overlay is open, modifier keys on the *completing*
//! hint keystroke change the action:
//!
//! - **Ctrl + letter** — double-click the element.
//! - **Shift + letter** — right-click (context menu) the element.
//! - **No modifier** — standard invoke (UIA pattern cascade / left-click
//!   fallback).
//!
//! Both actions are also exposed through a system tray icon (right-click
//! the yellow "K" badge in the notification area). `Esc` cancels either
//! overlay; the tray's `Quit` entry exits the message loop.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::process::ExitCode;

// Everything below runs only in the Windows app; other targets build a
// stub `main` (see `run_windows`), so these imports are Windows-only too.
#[cfg(windows)]
use jumpkey::app::{Driver, Event};
#[cfg(windows)]
use jumpkey::Config;

#[cfg(windows)]
use jumpkey::windows::{
    config_watcher::{self, WM_USER_RELOAD_CONFIG},
    hotkey::Hotkeys,
    ipc, notification,
    shell::{self, Handles, Runtime, Shell, UiaWorker, WM_USER_INPUT, WM_USER_SCROLL, WM_USER_UIA},
    single_instance::InstanceGuard,
    startup,
    tray::{Tray, TrayCommand},
};

/// Parsed command-line flags. Hand-rolled so we don't pull in `clap` for
/// a handful of options.
#[derive(Debug, Default, Clone, Copy)]
struct Cli {
    no_tray: bool,
    /// Ask any running jumpkey in this user session to shut down cleanly,
    /// then exit. See [`ipc::send_close_signal`] for the wire-level
    /// mechanism. Mutually exclusive with the normal startup path —
    /// when set, we never even acquire the single-instance mutex.
    close: bool,
    /// Delete the on-disk log files in `%LOCALAPPDATA%\jumpkey\` and
    /// exit. Useful when triaging a recurring issue ("clear, repro,
    /// share log") or when the file has grown larger than the user
    /// is comfortable keeping around.
    clear_logs: bool,
    /// Started by the Windows "launch at login" entry (see
    /// [`startup::AUTOSTART_FLAG`]). Suppresses the "jumpkey is running"
    /// tray balloon so signing in stays quiet.
    autostart: bool,
}

fn main() -> ExitCode {
    let cli = match parse_args() {
        Ok(Some(cli)) => cli,
        Ok(None) => return ExitCode::SUCCESS, // --help / --version handled
        Err(code) => return code,
    };

    // One-shot maintenance commands run before tracing init so the
    // closer / clear-logs paths don't themselves write a single line to
    // the log they're trying to either send-to or delete.
    #[cfg(windows)]
    if cli.close {
        return run_close_command();
    }
    #[cfg(windows)]
    if cli.clear_logs {
        return run_clear_logs_command();
    }

    // Held until exit: dropping it flushes telemetry (feature builds).
    let _tracing = init_tracing();
    tracing::info!(version = env!("CARGO_PKG_VERSION"), "jumpkey starting");

    let result: anyhow::Result<()>;
    #[cfg(windows)]
    {
        result = run_windows(cli);
    }
    #[cfg(not(windows))]
    {
        let _ = cli;
        result = Err(anyhow::anyhow!(
            "no backend available for this platform yet"
        ));
    }

    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            tracing::error!(error = ?e, "jumpkey exited with error");
            ExitCode::from(1)
        }
    }
}

fn parse_args() -> Result<Option<Cli>, ExitCode> {
    let mut cli = Cli::default();
    for arg in std::env::args().skip(1) {
        match arg.as_str() {
            "-h" | "--help" => {
                print_help();
                return Ok(None);
            }
            "-V" | "--version" => {
                println!("jumpkey {}", env!("CARGO_PKG_VERSION"));
                return Ok(None);
            }
            "--no-tray" => cli.no_tray = true,
            "--close" | "--quit" => cli.close = true,
            "--clear-logs" => cli.clear_logs = true,
            "--autostart" => cli.autostart = true,
            other => {
                eprintln!("jumpkey: unknown argument: {other}");
                eprintln!("Try 'jumpkey --help' for a list of options.");
                return Err(ExitCode::from(2));
            }
        }
    }
    Ok(Some(cli))
}

fn print_help() {
    println!(
        "jumpkey {} — system-wide keyboard navigation overlay",
        env!("CARGO_PKG_VERSION")
    );
    println!();
    println!("USAGE:");
    println!("    jumpkey [FLAGS]");
    println!();
    println!("FLAGS:");
    println!("    -h, --help        Print help and exit");
    println!("    -V, --version     Print version and exit");
    println!("        --no-tray     Run without the system tray icon (hotkeys-only mode)");
    println!("        --close       Cleanly shut down a running jumpkey instance and exit");
    println!("                      (alias: --quit)");
    println!("        --clear-logs  Delete the on-disk log files and exit");
    println!("        --autostart   Launched at login: skip the \"jumpkey is running\" balloon");
    println!();
    println!("DEFAULT HOTKEYS:");
    println!("    Ctrl+Shift+Space  Pick element in foreground window");
    println!("    Ctrl+Alt+Space    Pick top-level window across all monitors");
    println!("    Esc               Cancel an open overlay");
    println!();
    println!("HINT MODIFIERS (element picker):");
    println!("    <letter>          Invoke (primary action / left-click fallback)");
    println!("    Ctrl+<letter>     Double-click the element");
    println!("    Shift+<letter>    Right-click the element (context menu)");
    println!();
    println!("LOGS (release builds):");
    println!("    Location:         %LOCALAPPDATA%\\jumpkey\\jumpkey.log[.YYYY-MM-DD]");
    println!("    Rotation:         daily, keeping the 7 most recent files");
    println!("    Manual purge:     jumpkey --clear-logs");
    println!();
    println!("ENVIRONMENT:");
    println!("    RUST_LOG          Tracing filter, e.g. `jumpkey=debug` (default: info)");
    println!();
    println!("PROJECT:");
    println!("    Repository:       {}", env!("CARGO_PKG_REPOSITORY"));
}

#[cfg(windows)]
fn run_windows(cli: Cli) -> anyhow::Result<()> {
    use ::windows::Win32::System::Threading::GetCurrentThreadId;
    use ::windows::Win32::UI::WindowsAndMessaging::{
        DispatchMessageW, GetMessageW, PostQuitMessage, TranslateMessage, MSG,
    };

    // Before any window exists (review #28); the manifest normally did
    // it already.
    #[cfg_attr(not(feature = "telemetry"), allow(unused_variables))]
    let dpi_awareness = jumpkey::windows::ensure_dpi_awareness();

    // Refuse to start a second copy in the same session — two instances
    // would race for the same global hotkeys and double-stack tray icons.
    let _instance = match InstanceGuard::acquire()? {
        Some(guard) => guard,
        None => {
            eprintln!("jumpkey is already running in this session.");
            eprintln!("Use the existing tray icon, the `--close` flag, or quit it first.");
            // Exit successfully so launchers / autostart shims don't show
            // an error dialog when the user double-clicks twice.
            return Ok(());
        }
    };

    // The main thread joins the MTA: it drops UI Automation elements the
    // worker found (a cancelled pick's results), and COM objects from the
    // MTA may only be released by a thread in it. (Before the worker,
    // the main thread joined it by creating its own UI Automation client.)
    // SAFETY: first COM call on this thread; balanced by process exit.
    let com = unsafe {
        ::windows::Win32::System::Com::CoInitializeEx(
            None,
            ::windows::Win32::System::Com::COINIT_MULTITHREADED,
        )
    };
    if com.is_err() {
        tracing::warn!(error = ?com, "couldn't join the COM multithreaded apartment");
    }

    // Hidden IPC window so a future `jumpkey --close` can find this
    // process and ask it to shut down. Held alive until the message
    // loop exits; dropping it destroys the window.
    let _ipc_window = match ipc::create() {
        Ok(w) => Some(w),
        Err(e) => {
            tracing::warn!(error = ?e, "failed to create IPC window; --close will not work");
            None
        }
    };

    // A broken config.toml starts jumpkey on defaults but leaves the file
    // alone (nothing saves it unless the user does), and the user is told
    // just before hotkeys are registered (below).
    let (config, startup_config_error) = match Config::try_load() {
        Ok(Some(cfg)) => {
            tracing::info!("loaded config from disk");
            (cfg, None)
        }
        Ok(None) => {
            tracing::info!("no config file found, using defaults");
            (Config::default(), None)
        }
        Err(e) => {
            tracing::warn!(error = ?e, "config file is invalid, using defaults");
            (Config::default(), Some(e))
        }
    };
    // Resolve the alphabet from the preset + flags every launch so users
    // who hand-edit `[hints]` to switch presets don't have to delete the
    // stale `alphabet` field by hand. Settings dialog Save also writes
    // a resolved value, so this is just defence-in-depth.
    let runtime = Runtime::new(&config);

    // The search and the action run on the UI Automation worker; the
    // pre-warm worker fills the same cache.
    let cache = jumpkey::windows::shared_cache(
        config.performance.enable_caching,
        config.performance.cache_ttl_ms,
    );
    let uia = UiaWorker::start(cache.clone(), config.scope.max_elements)?;
    // Keyboard and mouse hooks run on this thread, installed only while
    // a mode runs. Started now so a failure shows at startup.
    let input = jumpkey::windows::input::InputThread::start()?;

    // Phase 4: spin up the foreground-tracking pre-warm worker so the
    // hotkey path can serve from a hot cache. Held in a binding whose
    // `Drop` unhooks `SetWinEventHook` on shutdown. Failure is
    // non-fatal: the synchronous hotkey path still works, just with
    // cold-cache UIA latency on each press.
    // `telemetry` feature: foreground-change tracking + the `session`
    // record (see src/telemetry/). Dropped (unhooked) on exit.
    #[cfg(feature = "telemetry")]
    let _telemetry = jumpkey::telemetry::start(jumpkey::telemetry::SessionInfo {
        scope: format!("{:?}", config.scope.mode),
        hint_order: format!("{:?}", config.hints.order),
        alphabet_len: runtime.alphabet_len(),
        caching: config.performance.enable_caching,
        cache_ttl_ms: config.performance.cache_ttl_ms,
        max_elements: config.scope.max_elements,
        dpi_awareness: dpi_awareness.to_string(),
    });

    let _prewarm =
        match jumpkey::windows::prewarm::Prewarmer::start(cache.clone(), config.scope.max_elements)
        {
            Ok(p) => Some(p),
            Err(e) => {
                tracing::warn!(error = ?e, "prewarm worker unavailable; hotkeys will run cold");
                None
            }
        };

    // Register hotkeys from config. Conflicts (e.g. another app already
    // owns the chord) are surfaced to the user but don't abort startup —
    // partial registration is better than nothing, and the user can fix
    // the broken chord in Settings.
    //
    // A broken config.toml is reported first: it explains why the chords
    // (and everything else) are the defaults, which may also conflict.
    if let Some(e) = startup_config_error {
        shell::notify_config_error(&e, "Using default settings for now");
    }
    let outcome = Hotkeys::register_from_config(&config.hotkeys)?;
    let hotkeys = outcome.hotkeys;
    if !outcome.conflicts.is_empty() {
        shell::notify_hotkey_conflicts(&outcome.conflicts);
    }

    // Hot-reload watcher. Best-effort: failure leaves jumpkey fully
    // functional but missing the live-edit-`config.toml` convenience.
    // Held in a binding so its `Drop` only fires when `run_windows`
    // returns. The Settings dialog also triggers reload (without
    // depending on the watcher), so users on locked-down profiles
    // where filesystem watching fails still get hot-reload via Save.
    // SAFETY: no preconditions.
    let main_thread_id = unsafe { GetCurrentThreadId() };
    let _config_watcher = match config_watcher::spawn(main_thread_id) {
        Ok(w) => w,
        Err(e) => {
            tracing::warn!(error = ?e, "config hot-reload watcher unavailable");
            None
        }
    };

    // The tray is opt-in via `--no-tray` and best-effort otherwise: if it
    // can't be created (e.g. headless CI, no Explorer shell) we still want
    // the hotkeys to work.
    let tray = if cli.no_tray {
        tracing::info!("--no-tray: running without system tray icon");
        None
    } else {
        match Tray::build(&config.hotkeys) {
            Ok(t) => Some(t),
            Err(e) => {
                tracing::warn!(error = ?e, "tray icon unavailable; continuing with hotkeys only");
                None
            }
        }
    };

    println!("jumpkey {} is running.", env!("CARGO_PKG_VERSION"));
    println!("  Pick element : {}", config.hotkeys.pick_element);
    println!("  Pick window  : {}", config.hotkeys.pick_window);
    println!("  Open settings: {}", config.hotkeys.open_settings);
    println!("  Scroll mode  : {}", config.hotkeys.scroll_mode);
    println!("  Cancel       : Esc (inside overlay)");
    #[cfg(debug_assertions)]
    {
        if tray.is_some() {
            println!(
                "  Quit         : Tray menu → Quit, `jumpkey --close`, or Ctrl + C in this terminal"
            );
        } else {
            println!("  Quit         : `jumpkey --close`, or Ctrl + C in this terminal");
        }
    }
    #[cfg(not(debug_assertions))]
    {
        if tray.is_some() {
            println!("  Quit         : Tray menu → Quit, or `jumpkey --close`");
        } else {
            println!("  Quit         : `jumpkey --close`");
        }
    }
    println!();
    println!("Switch focus to any app, then press a leader.");

    // No splash window: hotkeys work as soon as they're registered. A
    // manual start gets a tray balloon instead (#49); a launch at login
    // stays quiet. Entries written before `--autostart` existed are
    // rewritten first so the next login is recognised as one.
    if let Err(e) = startup::refresh_if_enabled() {
        tracing::warn!(error = ?e, "couldn't check the Windows startup entry");
    }
    if let Some(tray) = tray.as_ref().filter(|_| !cli.autostart) {
        if let Err(e) = tray.show_running_balloon(&config.hotkeys) {
            tracing::warn!(error = ?e, "couldn't show the startup balloon");
        }
    }
    let _ready = match ipc::signal_ready() {
        Ok(r) => Some(r),
        Err(e) => {
            tracing::debug!(error = ?e, "ready event unavailable");
            None
        }
    };
    tracing::info!(autostart = cli.autostart, "startup complete");

    let mut shell = Shell::new(config, runtime, hotkeys, tray, cache, uia, input);
    let mut driver: Driver<Handles> = Driver::new();

    // Win32 message loop. `GetMessageW` is required on this thread for the
    // global-hotkey crate's hidden message window to receive `WM_HOTKEY`,
    // and for tray-icon's notification window to receive shell callbacks.
    // Every message is followed by `Shell::pump`, which hands the pick
    // machine whatever the message queued (keys, worker replies, hotkeys,
    // tray clicks); the machine never blocks, so this stays the only loop
    // apart from modal dialogs.
    let mut msg = MSG::default();
    loop {
        let r = unsafe { GetMessageW(&mut msg, None, 0, 0) };
        if r.0 == 0 || r.0 == -1 {
            // 0 = WM_QUIT (clean shutdown via PostQuitMessage), -1 = error.
            break;
        }
        // Telemetry: note when a WM_HOTKEY arrived (no-op without the
        // `telemetry` feature).
        jumpkey::telemetry::note_message(msg.message, msg.time);

        // Thread messages (NULL hwnd) are ours: DispatchMessage would
        // only route them through DefWindowProc.
        if msg.hwnd.0.is_null() && msg.message == WM_USER_RELOAD_CONFIG {
            shell.reload_config();
        } else if msg.hwnd.0.is_null() && msg.message == WM_USER_SCROLL {
            shell.scroll_wake(&mut driver);
        } else if msg.hwnd.0.is_null()
            && (msg.message == WM_USER_UIA || msg.message == WM_USER_INPUT)
        {
            // A worker reply or a pick's input: `pump` takes it.
        } else {
            unsafe {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }

        for cmd in shell.pump(&mut driver) {
            match cmd {
                TrayCommand::ViewLog => {
                    #[cfg(not(debug_assertions))]
                    {
                        if let Err(e) = open_log_file() {
                            tracing::error!(error = ?e, "failed to open log file");
                            notification::error("jumpkey: couldn't open log", &format!("{e}"));
                        }
                    }
                    #[cfg(debug_assertions)]
                    {
                        notification::info(
                            "View Log unavailable",
                            "Debug builds write logs to stderr, not to a file. \
                            Run the release build to use this option.",
                        );
                    }
                }
                TrayCommand::Quit => {
                    tracing::info!("quit requested from tray");
                    unsafe { PostQuitMessage(0) };
                }
                // `pump` turns it into a command.
                TrayCommand::OpenSettings => {}
            }
        }
    }

    // Close whatever is open (labels, scroll mode) and write every
    // pick's record.
    driver.handle(Event::Quit, &mut shell);
    Ok(())
}

/// Keeps the telemetry writer alive until exit (feature builds only);
/// dropping it writes any open trace and flushes the file.
struct TracingGuard {
    #[cfg(all(feature = "telemetry", windows))]
    _telemetry: Option<jumpkey::telemetry::TelemetryGuard>,
}

/// Set up logging: the normal log (stderr in debug builds, daily files
/// in `%LOCALAPPDATA%\jumpkey\` in release builds) and, with the
/// `telemetry` feature, the telemetry layer. Each has its own filter,
/// so `RUST_LOG` only affects the log and telemetry spans never show up
/// in it.
fn init_tracing() -> TracingGuard {
    use tracing_subscriber::{
        fmt, layer::SubscriberExt, util::SubscriberInitExt, EnvFilter, Layer,
    };

    #[allow(unused_mut)]
    let mut filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"));
    // Telemetry spans and events go to their own layer, never the log.
    #[cfg(all(feature = "telemetry", windows))]
    if let Ok(off) = format!("{}=off", jumpkey::telemetry::TARGET).parse() {
        filter = filter.add_directive(off);
    }
    let log = fmt::layer()
        .with_target(false)
        // Colours only on the debug console, never in log files.
        .with_ansi(cfg!(debug_assertions))
        .with_writer(log_writer())
        .with_filter(filter);
    let registry = tracing_subscriber::registry().with(log);

    #[cfg(all(feature = "telemetry", windows))]
    {
        let (layer, guard) = match jumpkey::telemetry::layer() {
            Some((layer, guard)) => (Some(layer), Some(guard)),
            None => (None, None),
        };
        registry.with(layer).init();
        TracingGuard { _telemetry: guard }
    }
    #[cfg(not(all(feature = "telemetry", windows)))]
    {
        registry.init();
        TracingGuard {}
    }
}

/// Where the normal log goes: stderr in debug builds; in release builds
/// daily-rotated files with a 7-file ceiling (the old `rolling::never`
/// appended forever and produced multi-hundred-megabyte files on
/// long-running installs), or stderr if `%LOCALAPPDATA%` isn't writable.
fn log_writer() -> tracing_subscriber::fmt::writer::BoxMakeWriter {
    use tracing_subscriber::fmt::writer::BoxMakeWriter;

    #[cfg(not(debug_assertions))]
    {
        use tracing_appender::rolling::{RollingFileAppender, Rotation};
        if let Some(log_dir) = get_log_dir() {
            if std::fs::create_dir_all(&log_dir).is_ok() {
                let appender = RollingFileAppender::builder()
                    .rotation(Rotation::DAILY)
                    .filename_prefix("jumpkey")
                    .filename_suffix("log")
                    .max_log_files(7)
                    .build(&log_dir);
                if let Ok(file_appender) = appender {
                    return BoxMakeWriter::new(file_appender);
                }
            }
        }
    }
    BoxMakeWriter::new(std::io::stderr)
}

/// Directory holding all jumpkey log files. Returns `None` when
/// `%LOCALAPPDATA%` is unset (very rare — typically only on heavily
/// restricted service accounts).
#[cfg(not(debug_assertions))]
fn get_log_dir() -> Option<std::path::PathBuf> {
    use std::env;
    let appdata = env::var("LOCALAPPDATA").ok()?;
    let mut path = std::path::PathBuf::from(appdata);
    path.push("jumpkey");
    Some(path)
}

/// Path to the *most recent* log file. With daily rotation this is
/// today's file, named `jumpkey.YYYY-MM-DD.log`. We pick "newest by
/// mtime" rather than computing today's name explicitly so the lookup
/// keeps working across timezone changes / clock skew / files written
/// by an earlier process.
#[cfg(not(debug_assertions))]
fn get_latest_log_file() -> Option<std::path::PathBuf> {
    use std::fs;
    let dir = get_log_dir()?;
    let entries = fs::read_dir(&dir).ok()?;
    entries
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().starts_with("jumpkey"))
        .filter_map(|e| {
            let meta = e.metadata().ok()?;
            let modified = meta.modified().ok()?;
            Some((e.path(), modified))
        })
        .max_by_key(|(_, mtime)| *mtime)
        .map(|(path, _)| path)
}

#[cfg(not(debug_assertions))]
fn open_log_file() -> anyhow::Result<()> {
    if let Some(log_path) = get_latest_log_file() {
        std::process::Command::new("notepad.exe")
            .arg(&log_path)
            .spawn()?;
    }
    Ok(())
}

/// Implementation of `jumpkey --close`. Looks for the hidden IPC window
/// the running instance creates ([`ipc::create`]) and posts `WM_CLOSE`
/// to it. The running instance's message loop turns that into a
/// graceful shutdown — the same path the tray-menu "Quit" entry takes.
///
/// Always exits the closer process with code 0 even when no instance
/// was found, so wrapping `jumpkey --close` in startup / cleanup
/// scripts doesn't error out when jumpkey wasn't running.
#[cfg(windows)]
fn run_close_command() -> ExitCode {
    match ipc::send_close_signal() {
        Ok(true) => {
            println!("jumpkey: shutdown signal sent.");
            ExitCode::SUCCESS
        }
        Ok(false) => {
            println!("jumpkey: no running instance found.");
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("jumpkey: failed to signal running instance: {e}");
            ExitCode::from(1)
        }
    }
}

/// Implementation of `jumpkey --clear-logs`. Removes every file under
/// the log directory whose name starts with `jumpkey` (today's file plus
/// any rolled-over daily archives). Leaves the directory itself in
/// place so the next run can write straight back to it without an
/// extra `create_dir_all`.
///
/// In debug builds logs go to stderr only — there's nothing to delete,
/// so the command is a no-op that prints a hint instead of pretending
/// it did something.
#[cfg(windows)]
fn run_clear_logs_command() -> ExitCode {
    #[cfg(debug_assertions)]
    {
        eprintln!("jumpkey: --clear-logs has nothing to do in debug builds (logs go to stderr).");
        ExitCode::SUCCESS
    }
    #[cfg(not(debug_assertions))]
    {
        use std::fs;
        let Some(dir) = get_log_dir() else {
            eprintln!("jumpkey: %LOCALAPPDATA% is not set; nothing to clear.");
            return ExitCode::from(1);
        };
        if !dir.exists() {
            println!("jumpkey: log directory does not exist; nothing to clear.");
            return ExitCode::SUCCESS;
        }
        let entries = match fs::read_dir(&dir) {
            Ok(entries) => entries,
            Err(e) => {
                eprintln!("jumpkey: cannot read log directory {}: {e}", dir.display());
                return ExitCode::from(1);
            }
        };
        let mut removed = 0usize;
        let mut errors = 0usize;
        for entry in entries.flatten() {
            let name = entry.file_name();
            if !name.to_string_lossy().starts_with("jumpkey") {
                continue;
            }
            match fs::remove_file(entry.path()) {
                Ok(()) => removed += 1,
                Err(e) => {
                    // Common case: the running jumpkey has the current
                    // file open with FILE_SHARE_READ but not _DELETE.
                    // Worth surfacing so the user knows to run --close
                    // first or shut down via the tray.
                    eprintln!("jumpkey: could not delete {}: {e}", entry.path().display());
                    errors += 1;
                }
            }
        }
        println!(
            "jumpkey: removed {removed} log file(s) from {}.",
            dir.display()
        );
        if errors > 0 {
            eprintln!(
                "jumpkey: {errors} file(s) could not be deleted (is jumpkey still running? \
                Run `jumpkey --close` first)."
            );
            return ExitCode::from(1);
        }
        ExitCode::SUCCESS
    }
}
