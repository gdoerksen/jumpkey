//! Roadmap step 7b spike (branch `spike/menus`, never merged): what open
//! menus look like to jumpkey in each app, and how submenus appear.
//!
//! ```powershell
//! cargo run --release --example menu_spike -- [FILTER]
//! ```
//!
//! Drives real apps with synthetic keys and mouse clicks: keep hands off
//! the PC while it runs. It opens its own Win32 window, a throwaway-profile
//! Vivaldi and VS Code, a new Windows Terminal window and an Explorer
//! folder window, and closes them at the end. It prints window classes and
//! counts only: no window titles, element names or URLs.
//!
//! Per menu it records:
//! - what a cheap hotkey-time probe sees (`GetGUIThreadInfo` flags, and the
//!   visible top-level windows of the target's process above it in z-order),
//! - where UI Automation finds the menu (a popup window, or an in-window
//!   `Menu` reached from the focused element) and how long that takes,
//! - the items' `ExpandCollapseState` (read live, and prefetched),
//! - for the first item that reports `Collapsed`: which WinEvents fire when
//!   it is expanded, when the submenu appears, and when its bounds settle.

#[cfg(not(windows))]
fn main() {}

#[cfg(windows)]
fn main() {
    if let Err(e) = spike::run() {
        eprintln!("error: {e:#}");
        std::process::exit(1);
    }
}

#[cfg(windows)]
mod spike {
    use std::collections::{BTreeMap, HashSet};
    use std::fmt::Write as _;
    use std::path::PathBuf;
    use std::process::{Child, Command, Stdio};
    use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering::SeqCst};
    use std::sync::{mpsc, Mutex};
    use std::thread;
    use std::time::{Duration, Instant};

    use anyhow::{Context, Result};
    use uiautomation::patterns::{UIExpandCollapsePattern, UIInvokePattern, UIPatternType};
    use uiautomation::types::{ControlType, ExpandCollapseState, Handle, TreeScope, UIProperty};
    use uiautomation::variants::Variant;
    use uiautomation::{UIAutomation, UIElement};
    use windows::core::{w, PCWSTR};
    use windows::Win32::Foundation::{BOOL, HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::System::Threading::{
        AttachThreadInput, GetCurrentProcessId, GetCurrentThreadId,
    };
    use windows::Win32::UI::Accessibility::{SetWinEventHook, HWINEVENTHOOK};
    use windows::Win32::UI::Input::KeyboardAndMouse::*;
    use windows::Win32::UI::WindowsAndMessaging::*;

    // ---- WinEvent recorder ---------------------------------------------------

    #[derive(Clone, Copy)]
    struct Ev {
        at: Instant,
        event: u32,
        hwnd: isize,
        obj: i32,
    }

    static RECORDING: AtomicBool = AtomicBool::new(false);
    static PIDS: Mutex<Vec<u32>> = Mutex::new(Vec::new());
    static EVENTS: Mutex<Vec<Ev>> = Mutex::new(Vec::new());

    unsafe extern "system" fn win_event(
        _h: HWINEVENTHOOK,
        event: u32,
        hwnd: HWND,
        obj: i32,
        _child: i32,
        _tid: u32,
        _time: u32,
    ) {
        if !RECORDING.load(SeqCst) {
            return;
        }
        let at = Instant::now();
        let mut pid = 0;
        if !hwnd.0.is_null() {
            GetWindowThreadProcessId(hwnd, Some(&mut pid));
        }
        if !PIDS.lock().unwrap().contains(&pid) {
            return;
        }
        EVENTS.lock().unwrap().push(Ev {
            at,
            event,
            hwnd: hwnd.0 as isize,
            obj,
        });
    }

    fn start_event_thread() {
        let (tx, rx) = mpsc::channel();
        thread::spawn(move || unsafe {
            for (a, b) in [
                (EVENT_SYSTEM_MENUSTART, EVENT_SYSTEM_MENUPOPUPEND),
                (EVENT_OBJECT_SHOW, EVENT_OBJECT_HIDE),
                (EVENT_OBJECT_FOCUS, EVENT_OBJECT_FOCUS),
                (EVENT_OBJECT_STATECHANGE, EVENT_OBJECT_LOCATIONCHANGE),
            ] {
                let _ = SetWinEventHook(a, b, None, Some(win_event), 0, 0, WINEVENT_OUTOFCONTEXT);
            }
            let _ = tx.send(());
            let mut msg = MSG::default();
            while GetMessageW(&mut msg, None, 0, 0).0 > 0 {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        });
        let _ = rx.recv();
    }

    fn record(pids: &[u32]) {
        *PIDS.lock().unwrap() = pids.to_vec();
        EVENTS.lock().unwrap().clear();
        RECORDING.store(true, SeqCst);
    }

    fn stop_recording() -> Vec<Ev> {
        RECORDING.store(false, SeqCst);
        std::mem::take(&mut *EVENTS.lock().unwrap())
    }

    fn ev_name(e: &Ev) -> Option<&'static str> {
        let win = e.obj == OBJID_WINDOW.0;
        Some(match e.event {
            EVENT_SYSTEM_MENUSTART => "menustart",
            EVENT_SYSTEM_MENUEND => "menuend",
            EVENT_SYSTEM_MENUPOPUPSTART => "popupstart",
            EVENT_SYSTEM_MENUPOPUPEND => "popupend",
            EVENT_OBJECT_SHOW if win => "show-win",
            EVENT_OBJECT_SHOW => "show-obj",
            EVENT_OBJECT_HIDE if win => "hide-win",
            EVENT_OBJECT_FOCUS => "focus",
            EVENT_OBJECT_STATECHANGE => "state",
            EVENT_OBJECT_LOCATIONCHANGE if win => "move-win",
            _ => return None,
        })
    }

    /// "name@first_ms(count)" in order of first occurrence.
    fn summarize(evs: &[Ev], t0: Instant) -> String {
        let mut first: BTreeMap<&str, (u128, usize)> = BTreeMap::new();
        for e in evs {
            let Some(n) = ev_name(e) else { continue };
            let ms = e.at.saturating_duration_since(t0).as_millis();
            let s = first.entry(n).or_insert((ms, 0));
            s.1 += 1;
        }
        let mut v: Vec<_> = first.into_iter().collect();
        v.sort_by_key(|(_, (ms, _))| *ms);
        if v.is_empty() {
            return "none".into();
        }
        v.iter()
            .map(|(n, (ms, c))| format!("{n}@{ms}({c})"))
            .collect::<Vec<_>>()
            .join(" ")
    }

    /// First time (ms after `t0`) a named event fired for `hwnd` (any if None).
    fn first_ms(evs: &[Ev], t0: Instant, name: &str, hwnd: Option<isize>) -> Option<u128> {
        evs.iter()
            .filter(|e| ev_name(e) == Some(name) && hwnd.map_or(true, |h| h == e.hwnd))
            .map(|e| e.at.saturating_duration_since(t0).as_millis())
            .min()
    }

    // ---- windows -------------------------------------------------------------

    #[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
    struct Win(isize);

    impl Win {
        fn h(self) -> HWND {
            HWND(self.0 as _)
        }
        fn class(self) -> String {
            let mut b = [0u16; 128];
            let n = unsafe { GetClassNameW(self.h(), &mut b) };
            String::from_utf16_lossy(&b[..n.max(0) as usize])
        }
        fn pid(self) -> u32 {
            let mut p = 0;
            unsafe { GetWindowThreadProcessId(self.h(), Some(&mut p)) };
            p
        }
        fn visible(self) -> bool {
            unsafe { IsWindowVisible(self.h()).as_bool() }
        }
        fn rect(self) -> RECT {
            let mut r = RECT::default();
            unsafe {
                let _ = GetWindowRect(self.h(), &mut r);
            }
            r
        }
        fn area(self) -> i64 {
            let r = self.rect();
            (r.right - r.left).max(0) as i64 * (r.bottom - r.top).max(0) as i64
        }
        fn alive(self) -> bool {
            unsafe { IsWindow(self.h()).as_bool() }
        }
    }

    /// Top-level windows, topmost first.
    fn top_windows() -> Vec<Win> {
        unsafe extern "system" fn cb(h: HWND, l: LPARAM) -> BOOL {
            (*(l.0 as *mut Vec<Win>)).push(Win(h.0 as isize));
            true.into()
        }
        let mut v: Vec<Win> = Vec::new();
        unsafe {
            let _ = EnumWindows(Some(cb), LPARAM(&mut v as *mut _ as isize));
        }
        v
    }

    fn foreground() -> Win {
        Win(unsafe { GetForegroundWindow() }.0 as isize)
    }

    fn force_foreground(w: Win) -> bool {
        unsafe {
            if IsIconic(w.h()).as_bool() {
                let _ = ShowWindow(w.h(), SW_RESTORE);
            }
            let fg = GetForegroundWindow();
            let me = GetCurrentThreadId();
            let other = GetWindowThreadProcessId(fg, None);
            let attached =
                other != 0 && other != me && AttachThreadInput(me, other, true).as_bool();
            let _ = BringWindowToTop(w.h());
            let _ = SetForegroundWindow(w.h());
            if attached {
                let _ = AttachThreadInput(me, other, false);
            }
            sleep(300);
            foreground() == w
        }
    }

    fn place(w: Win, x: i32, y: i32, cx: i32, cy: i32) {
        unsafe {
            let _ = ShowWindow(w.h(), SW_RESTORE);
            let _ = SetWindowPos(w.h(), None, x, y, cx, cy, SWP_NOZORDER | SWP_NOACTIVATE);
        }
    }

    fn close(w: Win) {
        unsafe {
            let _ = PostMessageW(w.h(), WM_CLOSE, WPARAM(0), LPARAM(0));
        }
    }

    fn wait_new_window(
        before: &HashSet<Win>,
        secs: u64,
        pred: impl Fn(Win) -> bool,
    ) -> Option<Win> {
        let t = Instant::now();
        while t.elapsed() < Duration::from_secs(secs) {
            if let Some(w) = top_windows()
                .into_iter()
                .find(|w| !before.contains(w) && w.visible() && pred(*w))
            {
                return Some(w);
            }
            sleep(200);
        }
        None
    }

    fn sleep(ms: u64) {
        thread::sleep(Duration::from_millis(ms));
    }

    // ---- input ---------------------------------------------------------------

    const SC_ESC: u16 = 0x01;
    const SC_F10: u16 = 0x44;
    const SC_SPACE: u16 = 0x39;
    const SC_SHIFT: u16 = 0x2A;
    const SC_CTRL: u16 = 0x1D;
    const SC_ALT: u16 = 0x38;
    const SC_DOWN: u16 = 0x50; // extended
    const SC_L: u16 = 0x26;
    const SC_A: u16 = 0x1E;
    const SC_F: u16 = 0x21;

    fn key(sc: u16, ext: bool, up: bool) {
        let mut flags = KEYEVENTF_SCANCODE;
        if ext {
            flags |= KEYEVENTF_EXTENDEDKEY;
        }
        if up {
            flags |= KEYEVENTF_KEYUP;
        }
        let i = INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: VIRTUAL_KEY(0),
                    wScan: sc,
                    dwFlags: flags,
                    time: 0,
                    dwExtraInfo: 0,
                },
            },
        };
        unsafe {
            SendInput(&[i], std::mem::size_of::<INPUT>() as i32);
        }
        sleep(15);
    }

    fn tap(sc: u16, ext: bool) {
        key(sc, ext, false);
        key(sc, ext, true);
    }

    fn chord(mods: &[u16], sc: u16, ext: bool) {
        for &m in mods {
            key(m, false, false);
        }
        tap(sc, ext);
        for &m in mods.iter().rev() {
            key(m, false, true);
        }
    }

    fn mouse(flags: MOUSE_EVENT_FLAGS) {
        let i = INPUT {
            r#type: INPUT_MOUSE,
            Anonymous: INPUT_0 {
                mi: MOUSEINPUT {
                    dwFlags: flags,
                    ..Default::default()
                },
            },
        };
        unsafe {
            SendInput(&[i], std::mem::size_of::<INPUT>() as i32);
        }
    }

    fn right_click(x: i32, y: i32, shift: bool) {
        unsafe {
            let _ = SetCursorPos(x, y);
        }
        sleep(80);
        if shift {
            key(SC_SHIFT, false, false);
        }
        mouse(MOUSEEVENTF_RIGHTDOWN);
        sleep(30);
        mouse(MOUSEEVENTF_RIGHTUP);
        if shift {
            key(SC_SHIFT, false, true);
        }
    }

    /// A plain left click.
    fn left_click(x: i32, y: i32) {
        unsafe {
            let _ = SetCursorPos(x, y);
        }
        sleep(80);
        mouse(MOUSEEVENTF_LEFTDOWN);
        sleep(30);
        mouse(MOUSEEVENTF_LEFTUP);
    }

    fn esc(n: usize) {
        for _ in 0..n {
            tap(SC_ESC, false);
            sleep(150);
        }
    }

    // ---- the cheap hotkey-time probe ---------------------------------------

    struct Probe {
        flags: u32,
        owner_is_target: bool,
        /// Visible windows of the target's process above it, topmost first.
        above: Vec<Win>,
        us: u128,
    }

    fn probe(target: Win, pids: &[u32]) -> Probe {
        let t = Instant::now();
        let tid = unsafe { GetWindowThreadProcessId(target.h(), None) };
        let mut gi = GUITHREADINFO {
            cbSize: std::mem::size_of::<GUITHREADINFO>() as u32,
            ..Default::default()
        };
        let ok = unsafe { GetGUIThreadInfo(tid, &mut gi) }.is_ok();
        let mut above = Vec::new();
        for w in top_windows() {
            if w == target {
                break;
            }
            if w.visible() && pids.contains(&w.pid()) && w.area() > 0 {
                above.push(w);
            }
        }
        let owner_root = unsafe { GetAncestor(gi.hwndMenuOwner, GA_ROOT) };
        Probe {
            flags: if ok { gi.flags.0 } else { 0 },
            owner_is_target: ok && owner_root.0 as isize == target.0,
            above,
            us: t.elapsed().as_micros(),
        }
    }

    fn flag_names(f: u32) -> String {
        let mut v = Vec::new();
        if f & GUI_INMENUMODE.0 != 0 {
            v.push("menu");
        }
        if f & GUI_POPUPMENUMODE.0 != 0 {
            v.push("popup");
        }
        if f & GUI_SYSTEMMENUMODE.0 != 0 {
            v.push("sys");
        }
        if v.is_empty() {
            "-".into()
        } else {
            v.join("+")
        }
    }

    fn classes(ws: &[Win]) -> String {
        if ws.is_empty() {
            return "-".into();
        }
        let mut m: BTreeMap<String, usize> = BTreeMap::new();
        for w in ws {
            *m.entry(w.class()).or_default() += 1;
        }
        m.into_iter()
            .map(|(c, n)| if n > 1 { format!("{c}×{n}") } else { c })
            .collect::<Vec<_>>()
            .join(", ")
    }

    // ---- finding the menu with UI Automation -------------------------------

    struct Found {
        root: UIElement,
        /// The popup window it is in, if any.
        popup: Option<Win>,
        source: String,
        items: Vec<UIElement>,
        search_ms: f64,
        framework: String,
    }

    fn cond(uia: &UIAutomation, ct: ControlType) -> Result<uiautomation::core::UICondition> {
        Ok(uia.create_property_condition(
            UIProperty::ControlType,
            Variant::from(ct as i32),
            None,
        )?)
    }

    fn items_under(uia: &UIAutomation, root: &UIElement) -> (Vec<UIElement>, &'static str) {
        for (ct, n) in [
            (ControlType::MenuItem, "MenuItem"),
            (ControlType::ListItem, "ListItem"),
        ] {
            if let Ok(c) = cond(uia, ct) {
                let v = root
                    .find_all(TreeScope::Descendants, &c)
                    .unwrap_or_default();
                if !v.is_empty() {
                    return (v, n);
                }
            }
        }
        (Vec::new(), "-")
    }

    fn count_in_window(uia: &UIAutomation, w: Win, ct: ControlType) -> usize {
        uia.element_from_handle(Handle::from(w.0))
            .ok()
            .zip(cond(uia, ct).ok())
            .and_then(|(r, c)| r.find_all(TreeScope::Descendants, &c).ok())
            .map(|v| v.len())
            .unwrap_or(0)
    }

    /// Control types from the focused element up (no names).
    fn ancestors(uia: &UIAutomation) -> String {
        let (Ok(mut el), Ok(walker)) = (uia.get_focused_element(), uia.get_control_view_walker())
        else {
            return "-".into();
        };
        let mut v = Vec::new();
        for _ in 0..14 {
            v.push(format!("{:?}", el.get_control_type().ok()));
            match walker.get_parent(&el) {
                Ok(p) => el = p,
                Err(_) => break,
            }
        }
        v.join(" < ")
    }

    /// Control types under a window, with counts (no names).
    fn histogram(uia: &UIAutomation, w: Win) -> String {
        let Ok(root) = uia.element_from_handle(Handle::from(w.0)) else {
            return "no element".into();
        };
        let Ok(c) = uia.create_true_condition() else {
            return "-".into();
        };
        let all = root
            .find_all(TreeScope::Descendants, &c)
            .unwrap_or_default();
        let mut m: BTreeMap<String, usize> = BTreeMap::new();
        for el in &all {
            *m.entry(format!("{:?}", el.get_control_type().ok()))
                .or_default() += 1;
        }
        if m.is_empty() {
            return "empty".into();
        }
        m.into_iter()
            .map(|(k, n)| format!("{k}×{n}"))
            .collect::<Vec<_>>()
            .join(", ")
    }

    fn ms(t: Instant) -> f64 {
        t.elapsed().as_secs_f64() * 1000.0
    }

    /// What jumpkey could do at hotkey time: try each window above the
    /// target (no baseline), then the focused element's menu ancestor.
    fn find_menu(uia: &UIAutomation, target: Win, p: &Probe) -> Option<Found> {
        let t = Instant::now();
        for (i, w) in p.above.iter().enumerate() {
            let Ok(root) = uia.element_from_handle(Handle::from(w.0)) else {
                continue;
            };
            let (items, kind) = items_under(uia, &root);
            if !items.is_empty() {
                return Some(Found {
                    framework: root.get_framework_id().unwrap_or_default(),
                    root,
                    popup: Some(*w),
                    source: format!("popup #{i} of {} ({}) {kind}", p.above.len(), w.class()),
                    items,
                    search_ms: ms(t),
                });
            }
        }
        let focus = uia.get_focused_element().ok()?;
        let walker = uia.get_control_view_walker().ok()?;
        let mut el = focus;
        let mut list = None;
        for depth in 0..20 {
            let ct = el.get_control_type().ok();
            match ct {
                Some(ControlType::Menu) | Some(ControlType::MenuBar) => {
                    let (items, kind) = items_under(uia, &el);
                    let what = if ct == Some(ControlType::Menu) {
                        "Menu"
                    } else {
                        "MenuBar"
                    };
                    return Some(Found {
                        framework: el.get_framework_id().unwrap_or_default(),
                        root: el,
                        popup: None,
                        source: format!("focus → {what} ancestor (up {depth}) {kind}"),
                        items,
                        search_ms: ms(t),
                    });
                }
                Some(ControlType::List) if list.is_none() => list = Some((el.clone(), depth)),
                _ => {}
            }
            let in_target = el
                .get_native_window_handle()
                .map(|h| {
                    let h: isize = h.into();
                    h == target.0
                })
                .unwrap_or(false);
            if in_target {
                break;
            }
            match walker.get_parent(&el) {
                Ok(p) => el = p,
                Err(_) => break,
            }
        }
        let (l, depth) = list?;
        let (items, kind) = items_under(uia, &l);
        Some(Found {
            framework: l.get_framework_id().unwrap_or_default(),
            root: l,
            popup: None,
            source: format!("focus → List ancestor (up {depth}) {kind}"),
            items,
            search_ms: ms(t),
        })
    }

    #[derive(Default)]
    struct Ec {
        collapsed: usize,
        expanded: usize,
        partial: usize,
        leaf: usize,
        none: usize,
        invoke: usize,
        offscreen: usize,
    }

    impl Ec {
        fn add(&mut self, s: Option<ExpandCollapseState>) {
            match s {
                Some(ExpandCollapseState::Collapsed) => self.collapsed += 1,
                Some(ExpandCollapseState::Expanded) => self.expanded += 1,
                Some(ExpandCollapseState::PartiallyExpanded) => self.partial += 1,
                Some(ExpandCollapseState::LeafNode) => self.leaf += 1,
                None => self.none += 1,
            }
        }
        fn show(&self) -> String {
            format!(
                "C{} E{} P{} L{} none{} · inv{} · off{}",
                self.collapsed,
                self.expanded,
                self.partial,
                self.leaf,
                self.none,
                self.invoke,
                self.offscreen
            )
        }
    }

    fn live_state(el: &UIElement) -> Option<ExpandCollapseState> {
        el.get_pattern::<UIExpandCollapsePattern>()
            .ok()
            .and_then(|p| p.get_state().ok())
    }

    fn live_stats(items: &[UIElement]) -> (Ec, f64) {
        let t = Instant::now();
        let mut ec = Ec::default();
        for el in items {
            ec.add(live_state(el));
            if el.get_pattern::<UIInvokePattern>().is_ok() {
                ec.invoke += 1;
            }
            if el.is_offscreen().unwrap_or(false) {
                ec.offscreen += 1;
            }
        }
        (ec, ms(t))
    }

    /// The items again, with the state prefetched in one cached call, as a
    /// search would.
    fn prefetched(uia: &UIAutomation, root: &UIElement, kind_menu: bool) -> Option<(Ec, f64)> {
        let req = uia.create_cache_request().ok()?;
        for p in [
            UIProperty::ControlType,
            UIProperty::BoundingRectangle,
            UIProperty::IsOffscreen,
            UIProperty::ExpandCollapseExpandCollapseState,
        ] {
            req.add_property(p).ok()?;
        }
        req.add_pattern(UIPatternType::ExpandCollapse).ok()?;
        let c = cond(
            uia,
            if kind_menu {
                ControlType::MenuItem
            } else {
                ControlType::ListItem
            },
        )
        .ok()?;
        let t = Instant::now();
        let v = root
            .find_all_build_cache(TreeScope::Descendants, &c, &req)
            .ok()?;
        let took = ms(t);
        let mut ec = Ec::default();
        for el in &v {
            let s = el
                .get_cached_pattern::<UIExpandCollapsePattern>()
                .ok()
                .and_then(|p| p.get_cached_state().ok());
            ec.add(s);
        }
        Some((ec, took))
    }

    fn uia_rect(el: &UIElement) -> Option<(i32, i32, i32, i32)> {
        el.get_bounding_rectangle()
            .ok()
            .map(|r| (r.get_left(), r.get_top(), r.get_right(), r.get_bottom()))
    }

    fn win_rect(w: Win) -> (i32, i32, i32, i32) {
        let r = w.rect();
        (r.left, r.top, r.right, r.bottom)
    }

    // ---- submenu timing --------------------------------------------------------

    struct Sub {
        expand_ms: f64,
        appear_ms: Option<f64>,
        settle30_ms: Option<f64>,
        last_move_ms: Option<f64>,
        moves: usize,
        how: String,
        events: String,
        popupstart_ms: Option<u128>,
        state_after: String,
        l2: String,
        flags_after: String,
    }

    fn submenu(
        uia: &UIAutomation,
        target: Win,
        pids: &[u32],
        f: &Found,
        p1: &Probe,
    ) -> Option<Sub> {
        // By bounds, not IsOffscreen: VS Code's menu items claim to be
        // offscreen while drawn.
        let pick = f.items.iter().find(|el| {
            live_state(el) == Some(ExpandCollapseState::Collapsed)
                && uia_rect(el).is_some_and(|(l, t, r, b)| r > l && b > t)
        })?;
        let before: HashSet<Win> = p1.above.iter().copied().collect();
        let menu_cond = cond(uia, ControlType::Menu).ok()?;
        let menus_before = f
            .root
            .find_all(TreeScope::Descendants, &menu_cond)
            .map(|v| v.len())
            .unwrap_or(0);
        let window_root = uia.element_from_handle(Handle::from(target.0)).ok();
        let window_menus_before = window_root
            .as_ref()
            .and_then(|r| r.find_all(TreeScope::Descendants, &menu_cond).ok())
            .map(|v| v.len())
            .unwrap_or(0);

        record(pids);
        let t0 = Instant::now();
        let ok = pick
            .get_pattern::<UIExpandCollapsePattern>()
            .and_then(|p| p.expand())
            .is_ok();
        let expand_ms = ms(t0);
        if !ok {
            stop_recording();
            return Some(Sub {
                expand_ms,
                appear_ms: None,
                settle30_ms: None,
                last_move_ms: None,
                moves: 0,
                how: "Expand() failed".into(),
                events: String::new(),
                popupstart_ms: None,
                state_after: "-".into(),
                l2: "-".into(),
                flags_after: "-".into(),
            });
        }

        enum New {
            Win(Win),
            El(UIElement),
        }
        let mut new: Option<New> = None;
        let mut appear = None;
        let mut last_rect = None;
        let mut last_move = None;
        let mut settle30 = None;
        let mut moves = 0usize;
        let mut last_uia_poll = Instant::now() - Duration::from_secs(1);
        let mut how = String::new();
        while t0.elapsed() < Duration::from_millis(2000) {
            let now_ms = ms(t0);
            if new.is_none() {
                if let Some(w) = probe(target, pids)
                    .above
                    .into_iter()
                    .find(|w| !before.contains(w))
                {
                    how = format!("new window ({})", w.class());
                    new = Some(New::Win(w));
                } else if f.popup.is_none() && last_uia_poll.elapsed() >= Duration::from_millis(15)
                {
                    last_uia_poll = Instant::now();
                    if let Ok(v) = f.root.find_all(TreeScope::Descendants, &menu_cond) {
                        if v.len() > menus_before {
                            how = "new Menu under the open menu".into();
                            new = v.into_iter().last().map(New::El);
                        }
                    }
                }
                if new.is_some() {
                    appear = Some(now_ms);
                }
            }
            if let Some(n) = &new {
                let r = match n {
                    New::Win(w) => Some(win_rect(*w)),
                    New::El(e) => uia_rect(e),
                };
                if r != last_rect {
                    if last_rect.is_some() {
                        moves += 1;
                    }
                    last_rect = r;
                    last_move = Some(now_ms);
                } else if settle30.is_none() && now_ms - last_move.unwrap_or(now_ms) >= 30.0 {
                    settle30 = Some(now_ms);
                }
                // Watch for late moves for 1 s after it appeared.
                if now_ms - appear.unwrap_or(now_ms) > 1000.0 {
                    break;
                }
            }
            sleep(2);
        }
        let evs = stop_recording();
        if new.is_none() {
            if let Some(r) = &window_root {
                let n = r
                    .find_all(TreeScope::Descendants, &menu_cond)
                    .map(|v| v.len())
                    .unwrap_or(0);
                how = format!(
                    "nothing seen in 2 s (window Menu elements {window_menus_before} → {n})"
                );
            }
        }
        let state_after = match live_state(pick) {
            Some(s) => format!("{s:?}"),
            None => "-".into(),
        };
        let l2 = match &new {
            Some(New::Win(w)) => uia
                .element_from_handle(Handle::from(w.0))
                .ok()
                .map(|r| {
                    let (items, kind) = items_under(uia, &r);
                    let (ec, _) = live_stats(&items);
                    format!("{} {kind} ({})", items.len(), ec.show())
                })
                .unwrap_or("-".into()),
            Some(New::El(e)) => {
                let (items, kind) = items_under(uia, e);
                let (ec, _) = live_stats(&items);
                format!("{} {kind} ({})", items.len(), ec.show())
            }
            None => "-".into(),
        };
        let popup_hwnd = match &new {
            Some(New::Win(w)) => Some(w.0),
            _ => None,
        };
        Some(Sub {
            expand_ms,
            appear_ms: appear,
            settle30_ms: settle30,
            last_move_ms: last_move,
            moves,
            how,
            events: summarize(&evs, t0),
            popupstart_ms: first_ms(&evs, t0, "popupstart", popup_hwnd)
                .or_else(|| first_ms(&evs, t0, "popupstart", None)),
            state_after,
            l2,
            flags_after: flag_names(probe(target, pids).flags),
        })
    }

    // ---- own Win32 window --------------------------------------------------

    static CTX_MENU: AtomicIsize = AtomicIsize::new(0);

    unsafe extern "system" fn own_proc(h: HWND, m: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
        match m {
            WM_CONTEXTMENU => {
                let mut r = RECT::default();
                let _ = GetWindowRect(h, &mut r);
                let menu = HMENU(CTX_MENU.load(SeqCst) as _);
                let _ = TrackPopupMenu(
                    menu,
                    TPM_LEFTALIGN | TPM_RIGHTBUTTON,
                    r.left + 60,
                    r.top + 90,
                    0,
                    h,
                    None,
                );
                LRESULT(0)
            }
            WM_DESTROY => {
                PostQuitMessage(0);
                LRESULT(0)
            }
            _ => DefWindowProcW(h, m, wp, lp),
        }
    }

    unsafe fn popup(items: &[(&str, Option<HMENU>)]) -> HMENU {
        let m = CreatePopupMenu().unwrap();
        for (i, (text, sub)) in items.iter().enumerate() {
            let wide: Vec<u16> = text.encode_utf16().chain([0]).collect();
            let _ = match sub {
                Some(s) => {
                    AppendMenuW(m, MF_POPUP | MF_STRING, s.0 as usize, PCWSTR(wide.as_ptr()))
                }
                None => AppendMenuW(m, MF_STRING, 100 + i, PCWSTR(wide.as_ptr())),
            };
        }
        m
    }

    fn spawn_own_window() -> Win {
        let (tx, rx) = mpsc::channel();
        thread::spawn(move || unsafe {
            let hinst: HINSTANCE = GetModuleHandleW(None).unwrap().into();
            let class = w!("JkMenuSpike");
            let wc = WNDCLASSW {
                lpfnWndProc: Some(own_proc),
                hInstance: hinst,
                lpszClassName: class,
                hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
                ..Default::default()
            };
            RegisterClassW(&wc);
            let deep = popup(&[("Deep one", None), ("Deep two", None)]);
            let recent = popup(&[("One", None), ("Two", None), ("More", Some(deep))]);
            let file = popup(&[("New", None), ("Recent", Some(recent)), ("Exit", None)]);
            let edit = popup(&[("Undo", None), ("Copy", None), ("Paste", None)]);
            let bar = CreateMenu().unwrap();
            let _ = AppendMenuW(bar, MF_POPUP | MF_STRING, file.0 as usize, w!("&File"));
            let _ = AppendMenuW(bar, MF_POPUP | MF_STRING, edit.0 as usize, w!("&Edit"));
            let more = popup(&[("Alpha", None), ("Beta", None)]);
            let ctx = popup(&[
                ("Cut", None),
                ("Copy", None),
                ("More", Some(more)),
                ("Paste", None),
            ]);
            CTX_MENU.store(ctx.0 as isize, SeqCst);
            let h = CreateWindowExW(
                WINDOW_EX_STYLE(0),
                class,
                w!("jumpkey menu spike"),
                WS_OVERLAPPEDWINDOW | WS_VISIBLE,
                300,
                200,
                700,
                450,
                None,
                bar,
                hinst,
                None,
            )
            .unwrap();
            let _ = tx.send(Win(h.0 as isize));
            let mut msg = MSG::default();
            while GetMessageW(&mut msg, None, 0, 0).0 > 0 {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        });
        rx.recv().unwrap()
    }

    // ---- launched apps ---------------------------------------------------------

    struct App {
        child: Option<Child>,
        win: Win,
        scratch: Option<PathBuf>,
    }

    impl Drop for App {
        fn drop(&mut self) {
            if self.win.alive() {
                close(self.win);
                sleep(800);
            }
            if let Some(c) = &mut self.child {
                let _ = Command::new("taskkill")
                    .args(["/F", "/T", "/PID", &c.id().to_string()])
                    .output();
                let _ = c.wait();
            }
            if let Some(d) = &self.scratch {
                sleep(500);
                let _ = std::fs::remove_dir_all(d);
            }
        }
    }

    fn scratch_dir(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join("jk-menu-spike").join(name);
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn fixture_url(name: &str) -> String {
        let root = env!("CARGO_MANIFEST_DIR").replace('\\', "/");
        format!("file:///{root}/bench/fixtures/{name}")
    }

    fn visible_set() -> HashSet<Win> {
        top_windows().into_iter().collect()
    }

    fn launch_vivaldi() -> Result<App> {
        let profile = scratch_dir("vivaldi");
        let exe = std::env::var("LOCALAPPDATA")? + r"\Vivaldi\Application\vivaldi.exe";
        let before = visible_set();
        let child = Command::new(exe)
            .arg(format!("--user-data-dir={}", profile.display()))
            .args([
                "--no-first-run",
                "--no-default-browser-check",
                "--new-window",
                "--window-position=80,80",
                "--window-size=1600,1000",
                &fixture_url("form.html"),
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .context("starting Vivaldi")?;
        let win = wait_new_window(&before, 25, |w| {
            let r = w.rect();
            w.class() == "Chrome_WidgetWin_1" && r.right - r.left > 800
        });
        let mut app = App {
            child: Some(child),
            win: Win(0),
            scratch: Some(profile),
        };
        app.win = win.context("no Vivaldi window")?;
        Ok(app)
    }

    fn launch_vscode() -> Result<App> {
        let dir = scratch_dir("vscode");
        let user = dir.join("user");
        std::fs::create_dir_all(user.join("User"))?;
        std::fs::write(
            user.join("User").join("settings.json"),
            r#"{
  "window.titleBarStyle": "custom",
  "workbench.startupEditor": "none",
  "security.workspace.trust.enabled": false,
  "telemetry.telemetryLevel": "off",
  "update.mode": "none",
  "window.restoreWindows": "none",
  "workbench.tips.enabled": false
}"#,
        )?;
        let file = dir.join("notes.txt");
        std::fs::write(&file, "menu spike\n".repeat(20))?;
        let exe = r"C:\Program Files\Microsoft VS Code\Code.exe";
        let before = visible_set();
        let child = Command::new(exe)
            .arg(format!("--user-data-dir={}", user.display()))
            .arg(format!("--extensions-dir={}", dir.join("ext").display()))
            .args([
                "--new-window",
                "--disable-workspace-trust",
                "--skip-welcome",
                "--skip-release-notes",
                "--disable-extensions",
            ])
            .arg(&file)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .context("starting VS Code")?;
        let pid = child.id();
        let win = wait_new_window(&before, 40, |w| {
            w.class() == "Chrome_WidgetWin_1" && w.pid() == pid && w.area() > 400_000
        });
        let mut app = App {
            child: Some(child),
            win: Win(0),
            scratch: Some(dir),
        };
        app.win = win.context("no VS Code window")?;
        sleep(4000);
        place(app.win, 120, 100, 1500, 950);
        Ok(app)
    }

    fn launch_terminal() -> Result<App> {
        let before = visible_set();
        Command::new("wt.exe")
            .args(["-w", "new"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .context("starting Windows Terminal")?;
        let win = wait_new_window(&before, 20, |w| {
            w.class() == "CASCADIA_HOSTING_WINDOW_CLASS"
        })
        .context("no Terminal window")?;
        sleep(2500);
        place(win, 200, 150, 1200, 800);
        Ok(App {
            child: None,
            win,
            scratch: None,
        })
    }

    fn launch_explorer() -> Result<App> {
        let before = visible_set();
        let folder = concat!(env!("CARGO_MANIFEST_DIR"), r"\bench\fixtures\folder");
        Command::new("explorer.exe").arg(folder).spawn()?;
        let win = wait_new_window(&before, 20, |w| w.class() == "CabinetWClass")
            .context("no Explorer window")?;
        sleep(2000);
        place(win, 260, 180, 1100, 750);
        sleep(500);
        Ok(App {
            child: None,
            win,
            scratch: None,
        })
    }

    fn find_first(uia: &UIAutomation, w: Win, ct: ControlType) -> Option<UIElement> {
        let root = uia.element_from_handle(Handle::from(w.0)).ok()?;
        root.find_first(TreeScope::Descendants, &cond(uia, ct).ok()?)
            .ok()
    }

    fn center(el: &UIElement) -> Option<(i32, i32)> {
        let (l, t, r, b) = uia_rect(el)?;
        (r > l && b > t).then_some(((l + r) / 2, (t + b) / 2))
    }

    /// The fixture page's Document (Vivaldi's own UI is a Document too, so
    /// match the page by its `file:` value; only compared, never printed).
    fn find_page(uia: &UIAutomation, w: Win) -> Option<UIElement> {
        let t = Instant::now();
        while t.elapsed() < Duration::from_secs(8) {
            if let (Ok(root), Ok(c)) = (
                uia.element_from_handle(Handle::from(w.0)),
                cond(uia, ControlType::Document),
            ) {
                for d in root
                    .find_all(TreeScope::Descendants, &c)
                    .unwrap_or_default()
                {
                    let v = d
                        .get_property_value(UIProperty::ValueValue)
                        .ok()
                        .and_then(|v| v.get_string().ok())
                        .unwrap_or_default();
                    if v.starts_with("file:") {
                        return Some(d);
                    }
                }
            }
            sleep(250);
        }
        None
    }

    // ---- cases -----------------------------------------------------------------

    struct Env {
        uia: UIAutomation,
        own: Win,
        vivaldi: Option<Win>,
        vscode: Option<Win>,
        terminal: Option<Win>,
        explorer: Option<Win>,
    }

    type OpenFn = Box<dyn Fn(&Env, Win)>;

    struct Case {
        app: &'static str,
        menu: &'static str,
        target: fn(&Env) -> Option<Win>,
        /// Count ListItems in the whole window before and after opening.
        count_lists: bool,
        /// Ways to open it, tried in order until something opens.
        open: Vec<OpenFn>,
    }

    fn is_open(uia: &UIAutomation, target: Win, pids: &[u32], before: &Probe) -> bool {
        let p = probe(target, pids);
        if p.flags != 0 || p.above.iter().any(|w| !before.above.contains(w)) {
            return true;
        }
        let Ok(f) = uia.get_focused_element() else {
            return false;
        };
        let Ok(walker) = uia.get_control_view_walker() else {
            return false;
        };
        let mut el = f;
        for _ in 0..6 {
            if matches!(
                el.get_control_type(),
                Ok(ControlType::MenuItem | ControlType::Menu)
            ) {
                return true;
            }
            match walker.get_parent(&el) {
                Ok(p) => el = p,
                Err(_) => break,
            }
        }
        false
    }

    fn opt(v: Option<f64>) -> String {
        v.map(|x| format!("{x:.0}")).unwrap_or("-".into())
    }

    fn run_case(env: &Env, case: &Case, out: &mut String) {
        let head = format!("### {} · {}\n\n", case.app, case.menu);
        out.push_str(&head);
        print!("{head}");
        let Some(target) = (case.target)(env) else {
            let s = "- skipped: app not available\n\n";
            out.push_str(s);
            print!("{s}");
            return;
        };
        let pids = vec![target.pid()];
        let mut lines = Vec::new();
        if !force_foreground(target) {
            lines
                .push("- skipped: could not bring the app to the front (no keys sent)".to_string());
        } else {
            let p0 = probe(target, &pids);
            lines.push(format!(
                "- probe before opening: flags {}, above {} [{}]",
                flag_names(p0.flags),
                p0.above.len(),
                classes(&p0.above)
            ));
            let list_base = case
                .count_lists
                .then(|| count_in_window(&env.uia, target, ControlType::ListItem));
            let mut opened = None;
            record(&pids);
            let mut t_open = Instant::now();
            for (i, open) in case.open.iter().enumerate() {
                if foreground() != target && !force_foreground(target) {
                    break;
                }
                t_open = Instant::now();
                open(env, target);
                let t = Instant::now();
                while t.elapsed() < Duration::from_millis(1500) {
                    if is_open(&env.uia, target, &pids, &p0) {
                        opened = Some(i);
                        break;
                    }
                    sleep(10);
                }
                if opened.is_some() {
                    break;
                }
            }
            sleep(500);
            let evs = stop_recording();
            match opened {
                Some(i) => lines.push(format!(
                    "- opened (way {}), events from the open key: {}",
                    i + 1,
                    summarize(&evs, t_open)
                )),
                None => lines.push(format!(
                    "- not detected as open after {} way(s); looking anyway. Events: {}",
                    case.open.len(),
                    summarize(&evs, t_open)
                )),
            }
            let p1 = probe(target, &pids);
            lines.push(format!(
                "- probe with the menu open ({} µs): flags {}, menu owner is target {}, above {} [{}]",
                p1.us,
                flag_names(p1.flags),
                p1.owner_is_target,
                p1.above.len(),
                classes(&p1.above)
            ));
            if let Ok(f) = env.uia.get_focused_element() {
                lines.push(format!(
                    "- UIA focus: {:?} ({})",
                    f.get_control_type().ok(),
                    f.get_framework_id().unwrap_or_default()
                ));
            }
            if let Some(base) = list_base {
                lines.push(format!(
                    "- window-wide ListItem count: {base} before → {} with it open",
                    count_in_window(&env.uia, target, ControlType::ListItem)
                ));
            }
            match find_menu(&env.uia, target, &p1) {
                None => {
                    lines.push("- menu: NOT FOUND by UIA".into());
                    lines.push(format!("- focus ancestors: {}", ancestors(&env.uia)));
                    for (i, w) in p1.above.iter().enumerate() {
                        lines.push(format!(
                            "- window above #{i} ({}): {}",
                            w.class(),
                            histogram(&env.uia, *w)
                        ));
                    }
                }
                Some(f) => {
                    let (ec, read_ms) = live_stats(&f.items);
                    lines.push(format!(
                        "- menu: {} · framework {} · found in {:.1} ms",
                        f.source, f.framework, f.search_ms
                    ));
                    lines.push(format!(
                        "- items: {} · {} · live reads {:.1} ms",
                        f.items.len(),
                        ec.show(),
                        read_ms
                    ));
                    let kind_menu = f.source.ends_with("MenuItem");
                    if let Some((pec, pms)) = prefetched(&env.uia, &f.root, kind_menu) {
                        lines.push(format!(
                            "- prefetched search: {:.1} ms · {}",
                            pms,
                            pec.show()
                        ));
                    }
                    match submenu(&env.uia, target, &pids, &f, &p1) {
                        None => lines.push("- submenu: no visible Collapsed item to expand".into()),
                        Some(s) => {
                            lines.push(format!(
                                "- submenu: Expand() {:.1} ms · {} · appeared {} ms · settled (30 ms rule) {} ms · last move {} ms ({} moves)",
                                s.expand_ms,
                                s.how,
                                opt(s.appear_ms),
                                opt(s.settle30_ms),
                                opt(s.last_move_ms),
                                s.moves
                            ));
                            lines.push(format!(
                                "- submenu signals: {} · popupstart {} ms · item state after {} · flags after {}",
                                s.events,
                                s.popupstart_ms.map(|v| v.to_string()).unwrap_or("-".into()),
                                s.state_after,
                                s.flags_after
                            ));
                            lines.push(format!("- submenu items: {}", s.l2));
                        }
                    }
                }
            }
            esc(4);
            sleep(300);
            let p2 = probe(target, &pids);
            if p2.flags != 0 || p2.above.iter().any(|w| !p0.above.contains(w)) {
                esc(3);
                lines.push("- note: menu still open after 4× Esc".into());
            }
        }
        for l in lines {
            println!("{l}");
            let _ = writeln!(out, "{l}");
        }
        println!();
        out.push('\n');
    }

    pub fn run() -> Result<()> {
        unsafe {
            let _ = windows::Win32::UI::HiDpi::SetProcessDpiAwarenessContext(
                windows::Win32::UI::HiDpi::DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
            );
        }
        let only: Option<String> = std::env::args().nth(1).map(|s| s.to_lowercase());
        let wants = |app: &str| {
            only.as_deref()
                .map_or(true, |f| app.to_lowercase().contains(f))
        };
        let uia = UIAutomation::new()?;
        start_event_thread();
        let mut cursor = POINT::default();
        unsafe {
            let _ = GetCursorPos(&mut cursor);
        }

        let own = spawn_own_window();
        sleep(500);
        let vivaldi = if wants("vivaldi") {
            Some(launch_vivaldi()?)
        } else {
            None
        };
        if let Some(v) = &vivaldi {
            sleep(4000);
            let _ = find_page(&uia, v.win);
        }
        let vscode = if wants("vs code") {
            match launch_vscode() {
                Ok(a) => Some(a),
                Err(e) => {
                    println!("VS Code: {e:#}");
                    None
                }
            }
        } else {
            None
        };
        let terminal = if wants("terminal") {
            launch_terminal().ok()
        } else {
            None
        };
        let explorer = if wants("explorer") {
            launch_explorer().ok()
        } else {
            None
        };
        let env = Env {
            uia: uia.clone(),
            own,
            vivaldi: vivaldi.as_ref().map(|a| a.win),
            vscode: vscode.as_ref().map(|a| a.win),
            terminal: terminal.as_ref().map(|a| a.win),
            explorer: explorer.as_ref().map(|a| a.win),
        };

        let shift_f10: fn() -> OpenFn = || Box::new(|_, _| chord(&[SC_SHIFT], SC_F10, false));
        let cases: Vec<Case> = vec![
            Case {
                app: "Vivaldi",
                menu: "main menu",
                target: |e| e.vivaldi,
                count_lists: false,
                open: vec![
                    Box::new(|_, _| tap(SC_ALT, false)),
                    Box::new(|_, _| tap(SC_F10, false)),
                ],
            },
            Case {
                app: "Vivaldi",
                menu: "page context",
                target: |e| e.vivaldi,
                count_lists: false,
                open: vec![Box::new(|e, t| {
                    if let Some(d) = find_page(&e.uia, t) {
                        let _ = d.set_focus();
                    }
                    sleep(200);
                    chord(&[SC_SHIFT], SC_F10, false);
                })],
            },
            Case {
                app: "Vivaldi",
                menu: "tab context",
                target: |e| e.vivaldi,
                count_lists: false,
                open: vec![Box::new(|e, t| {
                    if let Some((x, y)) =
                        find_first(&e.uia, t, ControlType::TabItem).and_then(|el| center(&el))
                    {
                        right_click(x, y, false);
                    }
                })],
            },
            Case {
                app: "Vivaldi",
                menu: "<select>",
                target: |e| e.vivaldi,
                count_lists: true,
                open: vec![Box::new(|e, t| {
                    let Some(d) = find_page(&e.uia, t) else {
                        return;
                    };
                    let Ok(c) = cond(&e.uia, ControlType::ComboBox) else {
                        return;
                    };
                    if let Ok(cb) = d.find_first(TreeScope::Descendants, &c) {
                        let _ = cb.set_focus();
                        sleep(150);
                        chord(&[SC_ALT], SC_DOWN, true);
                    }
                })],
            },
            Case {
                app: "Vivaldi",
                menu: "address suggestions",
                target: |e| e.vivaldi,
                count_lists: true,
                open: vec![Box::new(|_, _| {
                    chord(&[SC_CTRL], SC_L, false);
                    sleep(300);
                    tap(SC_A, false);
                    sleep(600);
                })],
            },
            Case {
                app: "VS Code",
                menu: "menu bar File",
                target: |e| e.vscode,
                count_lists: false,
                open: vec![
                    Box::new(|_, _| chord(&[SC_ALT], SC_F, false)),
                    Box::new(|_, _| {
                        tap(SC_F10, false);
                        sleep(200);
                        tap(SC_DOWN, true);
                    }),
                ],
            },
            Case {
                app: "VS Code",
                menu: "editor context",
                target: |e| e.vscode,
                count_lists: false,
                open: vec![shift_f10()],
            },
            Case {
                app: "Windows Terminal",
                menu: "new-tab dropdown",
                target: |e| e.terminal,
                count_lists: false,
                open: vec![
                    Box::new(|_, _| chord(&[SC_CTRL, SC_SHIFT], SC_SPACE, false)),
                    // Click the arrow half of the new-tab split button.
                    Box::new(|e, t| {
                        if let Some((_, tp, r, b)) = find_first(&e.uia, t, ControlType::SplitButton)
                            .and_then(|el| uia_rect(&el))
                        {
                            left_click(r - 8, (tp + b) / 2);
                        }
                    }),
                ],
            },
            Case {
                app: "Windows Terminal",
                menu: "tab context",
                target: |e| e.terminal,
                count_lists: false,
                open: vec![Box::new(|e, t| {
                    if let Some((x, y)) =
                        find_first(&e.uia, t, ControlType::TabItem).and_then(|el| center(&el))
                    {
                        right_click(x, y, false);
                    }
                })],
            },
            Case {
                app: "Explorer",
                menu: "background context (Win11)",
                target: |e| e.explorer,
                count_lists: false,
                open: vec![Box::new(|_, t| {
                    let r = t.rect();
                    right_click(r.right - 80, r.bottom - 80, false);
                })],
            },
            Case {
                app: "Explorer",
                menu: "background context (classic, Shift)",
                target: |e| e.explorer,
                count_lists: false,
                open: vec![Box::new(|_, t| {
                    let r = t.rect();
                    right_click(r.right - 80, r.bottom - 80, true);
                })],
            },
            Case {
                app: "Own Win32",
                menu: "menu bar File",
                target: |e| Some(e.own),
                count_lists: false,
                open: vec![Box::new(|_, t| unsafe {
                    let _ = PostMessageW(
                        t.h(),
                        WM_SYSCOMMAND,
                        WPARAM(SC_KEYMENU as usize),
                        LPARAM('f' as isize),
                    );
                })],
            },
            Case {
                app: "Own Win32",
                menu: "context (TrackPopupMenu)",
                target: |e| Some(e.own),
                count_lists: false,
                open: vec![Box::new(|_, t| unsafe {
                    let _ = PostMessageW(t.h(), WM_CONTEXTMENU, WPARAM(t.0 as usize), LPARAM(-1));
                })],
            },
        ];

        let mut out = String::new();
        let _ = writeln!(
            out,
            "# Menu spike results\n\nPID of this run's own window: own process ({}).\n",
            unsafe { GetCurrentProcessId() }
        );
        for case in cases.iter().filter(|c| wants(c.app)) {
            run_case(&env, case, &mut out);
        }

        unsafe {
            let _ = SetCursorPos(cursor.x, cursor.y);
        }
        close(own);
        drop(explorer);
        drop(terminal);
        drop(vscode);
        drop(vivaldi);

        let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("target/step7b-spike");
        std::fs::create_dir_all(&dir)?;
        let path = dir.join("results.md");
        std::fs::write(&path, out)?;
        println!("written to {}", path.display());
        Ok(())
    }
}
