//! A tiny UI Automation reader: where is the fixture element with a
//! given AutomationId (an HTML `id` in Chromium) on screen?
//!
//! `check` mode uses it to find which label jumpkey drew over a known
//! button: jumpkey's labels file gives `{label, rect}` with no names,
//! and both sides read the same `BoundingRectangle` property, so the
//! rectangles match exactly. Only the harness's own fixture pages are
//! read, by id; nothing else is looked at, except where a menu's items
//! with a submenu are (rectangles only, never names).

use anyhow::{Context, Result};
use windows::core::VARIANT;
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED,
};
use windows::Win32::UI::Accessibility::{
    CUIAutomation, ExpandCollapseState_Collapsed, IUIAutomation, TreeScope_Descendants,
    UIA_AutomationIdPropertyId, UIA_ControlTypePropertyId,
    UIA_ExpandCollapseExpandCollapseStatePropertyId, UIA_MenuItemControlTypeId,
};

use super::window::hwnd;

pub struct Uia {
    automation: IUIAutomation,
}

impl Uia {
    pub fn new() -> Result<Self> {
        // SAFETY: COM init on this thread (S_FALSE if already done is fine).
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            let automation: IUIAutomation =
                CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER)
                    .context("creating the UI Automation client")?;
            Ok(Self { automation })
        }
    }

    /// Where the menu items under `window` that have a closed submenu
    /// are (`[x, y, w, h]`, in tree order).
    pub fn submenu_items(&self, window: isize) -> Vec<[i32; 4]> {
        // SAFETY: COM calls on interfaces created on this thread.
        unsafe {
            let found = (|| {
                let root = self.automation.ElementFromHandle(hwnd(window)).ok()?;
                let item = self
                    .automation
                    .CreatePropertyCondition(
                        UIA_ControlTypePropertyId,
                        &VARIANT::from(UIA_MenuItemControlTypeId.0),
                    )
                    .ok()?;
                let closed = self
                    .automation
                    .CreatePropertyCondition(
                        UIA_ExpandCollapseExpandCollapseStatePropertyId,
                        &VARIANT::from(ExpandCollapseState_Collapsed.0),
                    )
                    .ok()?;
                let both = self.automation.CreateAndCondition(&item, &closed).ok()?;
                root.FindAll(TreeScope_Descendants, &both).ok()
            })();
            let Some(found) = found else {
                return Vec::new();
            };
            let n = found.Length().unwrap_or(0);
            (0..n)
                .filter_map(|i| {
                    let r = found.GetElement(i).ok()?.CurrentBoundingRectangle().ok()?;
                    (r.right > r.left && r.bottom > r.top).then_some([
                        r.left,
                        r.top,
                        r.right - r.left,
                        r.bottom - r.top,
                    ])
                })
                .collect()
        }
    }

    /// Diagnostics: control type ids of every element under `window`,
    /// with how many, plus each element's size flag (types only).
    pub fn describe(&self, window: isize) -> String {
        use windows::Win32::UI::Accessibility::IUIAutomationCondition;
        // SAFETY: COM calls on interfaces created on this thread.
        unsafe {
            let Ok(root) = self.automation.ElementFromHandle(hwnd(window)) else {
                return "no root".into();
            };
            let cond: IUIAutomationCondition = match self.automation.CreateTrueCondition() {
                Ok(c) => c,
                Err(_) => return "no condition".into(),
            };
            let Ok(all) = root.FindAll(TreeScope_Descendants, &cond) else {
                return "findall failed".into();
            };
            let n = all.Length().unwrap_or(0);
            let mut counts = std::collections::BTreeMap::new();
            let mut items = Vec::new();
            for i in 0..n {
                if let Ok(el) = all.GetElement(i) {
                    let t = el.CurrentControlType().map(|t| t.0).unwrap_or(0);
                    let sized = el
                        .CurrentBoundingRectangle()
                        .is_ok_and(|r| r.right > r.left && r.bottom > r.top);
                    let off = el
                        .CurrentIsOffscreen()
                        .map(|b| b.as_bool())
                        .unwrap_or(false);
                    *counts.entry((t, sized, off)).or_insert(0) += 1;
                    if t == 50011 {
                        let r = el.CurrentBoundingRectangle().unwrap_or_default();
                        let en = el.CurrentIsEnabled().map(|b| b.as_bool()).unwrap_or(false);
                        items.push((r.left, r.top, r.right - r.left, r.bottom - r.top, en));
                    }
                }
            }
            format!("{n} elements: {counts:?} items {items:?}")
        }
    }

    /// Screen rect `[x, y, w, h]` of the element under `window` whose
    /// AutomationId is `id`, or `None` if there's no such element.
    pub fn rect_of_id(&self, window: isize, id: &str) -> Option<[i32; 4]> {
        // SAFETY: COM calls on interfaces created on this thread.
        unsafe {
            let root = self.automation.ElementFromHandle(hwnd(window)).ok()?;
            let cond = self
                .automation
                .CreatePropertyCondition(UIA_AutomationIdPropertyId, &VARIANT::from(id))
                .ok()?;
            let el = root.FindFirst(TreeScope_Descendants, &cond).ok()?;
            let r = el.CurrentBoundingRectangle().ok()?;
            (r.right > r.left && r.bottom > r.top).then_some([
                r.left,
                r.top,
                r.right - r.left,
                r.bottom - r.top,
            ])
        }
    }
}
