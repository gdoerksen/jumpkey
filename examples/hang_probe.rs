//! Reproduce an element search against a window that stops responding.
//!
//! Two modes, run in two terminals (or the first in the background):
//!
//! ```powershell
//! # A test window with 8 buttons. It answers for 3 s, then stops
//! # pumping messages for 60 s (Windows marks it "not responding" after
//! # about 5 s), then answers again until closed.
//! cargo run --release --example hang_probe -- window 3 60
//!
//! # Search that window with jumpkey's own backend once a second and
//! # print how long each search took. With `HANG_PROBE_ALL` set, search
//! # every window (all-windows scope) instead of only that one.
//! cargo run --release --example hang_probe -- probe <hwnd> 40 [connection_ms] [transaction_ms]
//! ```
//!
//! The window prints its HWND (decimal) on start. Nothing here reads
//! titles or names: only counts and timings are printed.

#[cfg(windows)]
fn main() -> anyhow::Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let num = |i: usize, default: u64| -> u64 {
        args.get(i).and_then(|s| s.parse().ok()).unwrap_or(default)
    };
    match args.first().map(String::as_str) {
        Some("window") => imp::window(num(1, 3), num(2, 60)),
        Some("probe") => imp::probe(
            num(1, 0),
            num(2, 40),
            num(3, 0) as u32,
            num(4, 0) as u32,
            std::env::var_os("HANG_PROBE_ALL").is_some(),
        ),
        _ => anyhow::bail!("usage: hang_probe window <live_s> <hang_s> | probe <hwnd> <seconds>"),
    }
}

#[cfg(not(windows))]
fn main() {
    eprintln!("hang_probe is Windows-only");
}

#[cfg(windows)]
mod imp {
    use std::time::{Duration, Instant};

    use jumpkey::app::{ElementSource, PickContext, SearchRequest, WindowRef};
    use jumpkey::config::ScopeMode;
    use jumpkey::windows::WindowsBackend;
    use windows::core::w;
    use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, DispatchMessageW, GetMessageW, IsHungAppWindow,
        PeekMessageW, PostQuitMessage, RegisterClassW, SendMessageTimeoutW, ShowWindow,
        TranslateMessage, HMENU, MSG, PM_REMOVE, SMTO_ABORTIFHUNG, SW_SHOWNOACTIVATE,
        WINDOW_EX_STYLE, WM_DESTROY, WM_NULL, WM_QUIT, WNDCLASSW, WS_CHILD, WS_OVERLAPPEDWINDOW,
        WS_VISIBLE,
    };

    unsafe extern "system" fn wndproc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
        if m == WM_DESTROY {
            PostQuitMessage(0);
            return LRESULT(0);
        }
        DefWindowProcW(h, m, w, l)
    }

    pub fn window(live_s: u64, hang_s: u64) -> anyhow::Result<()> {
        // SAFETY: plain Win32 window creation on this thread; every
        // handle passed in was just created here.
        unsafe {
            let inst = GetModuleHandleW(None)?;
            let class = w!("JumpkeyHangProbe");
            RegisterClassW(&WNDCLASSW {
                lpfnWndProc: Some(wndproc),
                hInstance: inst.into(),
                lpszClassName: class,
                ..Default::default()
            });
            let hwnd = CreateWindowExW(
                WINDOW_EX_STYLE(0),
                class,
                w!("hang probe"),
                WS_OVERLAPPEDWINDOW,
                100,
                100,
                420,
                260,
                None,
                None,
                inst,
                None,
            )?;
            for i in 0..8 {
                CreateWindowExW(
                    WINDOW_EX_STYLE(0),
                    w!("BUTTON"),
                    w!("button"),
                    WS_CHILD | WS_VISIBLE,
                    10 + (i % 4) * 100,
                    10 + (i / 4) * 60,
                    90,
                    40,
                    hwnd,
                    HMENU(std::ptr::null_mut()),
                    inst,
                    None,
                )?;
            }
            let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
            println!("hwnd {}", hwnd.0 as usize);

            let mut msg = MSG::default();
            let live_until = Instant::now() + Duration::from_secs(live_s);
            while Instant::now() < live_until {
                while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                    if msg.message == WM_QUIT {
                        return Ok(());
                    }
                    let _ = TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            println!("hanging for {hang_s} s");
            std::thread::sleep(Duration::from_secs(hang_s));
            println!("answering again");
            while GetMessageW(&mut msg, None, 0, 0).as_bool() {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
        Ok(())
    }

    pub fn probe(
        hwnd: u64,
        seconds: u64,
        conn_ms: u32,
        trans_ms: u32,
        all_windows: bool,
    ) -> anyhow::Result<()> {
        // jumpkey's warnings (which call failed, and its error) to stderr.
        tracing_subscriber::fmt()
            .with_env_filter("warn")
            .with_writer(std::io::stderr)
            .init();
        let mut backend = WindowsBackend::with_config(false, 0, 300)?;
        // Optional override of jumpkey's own UI Automation timeouts.
        if conn_ms > 0 && trans_ms > 0 {
            println!(
                "UIA timeouts {conn_ms}/{trans_ms} ms: {:?}",
                backend
                    .set_uia_timeouts(conn_ms, trans_ms)
                    .map_err(|e| format!("{e:#}"))
            );
        }
        let target = WindowRef(hwnd);
        let req = SearchRequest {
            scope: if all_windows {
                ScopeMode::AllWindows
            } else {
                ScopeMode::ActiveWindow
            },
            ctx: PickContext {
                target: Some(target),
                target_frame: None,
                cursor: None,
                active_monitor: None,
            },
            fresh: true,
            menus: false,
            follow_submenus: false,
            menu_wait: None,
        };
        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(seconds) {
            let hwnd = jumpkey::windows::hwnd_of(target);
            // SAFETY: no preconditions; a stale HWND just reads false.
            let hung = unsafe { IsHungAppWindow(hwnd) }.as_bool();
            let p = Instant::now();
            let mut out = 0usize;
            // SAFETY: WM_NULL carries no pointers; `out` is a live local.
            let answered = unsafe {
                SendMessageTimeoutW(
                    hwnd,
                    WM_NULL,
                    WPARAM(0),
                    LPARAM(0),
                    SMTO_ABORTIFHUNG,
                    200,
                    Some(&mut out),
                )
            }
            .0 != 0;
            let ping_us = p.elapsed().as_micros();
            let t = Instant::now();
            let result = backend.search(&req);
            let took = t.elapsed();
            let found = match &result {
                Ok(s) => format!("{} elements", s.len()),
                Err(e) => format!("error {e:#}"),
            };
            println!(
                "t={:>5.1}s hung_before={hung} ping {answered} {ping_us} us; search took {:>8.1} ms: {found}",
                start.elapsed().as_secs_f64(),
                took.as_secs_f64() * 1000.0,
            );
            std::thread::sleep(Duration::from_secs(1));
        }
        Ok(())
    }
}
