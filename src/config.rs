//! User configuration loaded from `%APPDATA%\jumpkey\config.toml`.
//!
//! The config is intentionally optional: if the file is missing or malformed,
//! [`Config::load_or_default`] logs a warning and returns sensible defaults
//! that match the hardcoded behavior shipped in v0.1.0. This keeps the tool
//! drop-in upgradeable — existing users who never open Settings see no
//! change in behavior.
//!
//! The app itself uses [`Config::try_load`] so it can tell "missing" from
//! "malformed": a malformed file at startup runs on defaults with a
//! warning, and a malformed file on hot reload keeps the current settings.
//!
//! All user-facing customization (hotkeys, hint alphabet, overlay colors,
//! Windows startup, scope, performance) flows through this single struct
//! so the Settings window has exactly one round-trip target.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::hint::{ConsecutiveKeys, HintStrategy};
use crate::keyboard::{Geometry, LayoutChoice};
use crate::layout_order::HintOrder;

/// Top-level configuration loaded from `config.toml`.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct Config {
    /// Global hotkey bindings.
    pub hotkeys: HotkeyBindings,
    /// Hint label generation settings.
    pub hints: HintConfig,
    /// Overlay colors (element + window pickers).
    pub colors: ColorConfig,
    /// Windows startup integration (write to Run registry key).
    pub startup: StartupConfig,
    /// Element-targeting scope (active window vs all monitors etc.).
    pub scope: ScopeConfig,
    /// Performance toggles (caching).
    pub performance: PerformanceConfig,
    /// Keyboard layout and board shape.
    pub keyboard: KeyboardConfig,
    /// Scroll mode feel (#54). Config-file only; hot-reloaded.
    pub scroll: ScrollConfig,
    /// Experiments (#35): config-file only, not in Settings, and may
    /// change or go away. Hot-reloaded.
    pub experimental: ExperimentalConfig,
    /// Menus (roadmap step 7b). Config-file only; hot-reloaded.
    pub menus: MenusConfig,
}

/// Menu behaviour (`[menus]`).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct MenusConfig {
    /// When a picked menu item opens a submenu, show labels on the
    /// submenu at once (on by default). Off: the submenu opens and the
    /// pick ends; press the hotkey again to pick in it. Needs
    /// `[experimental] label_only_menu`.
    pub auto_reshow: bool,
}

impl Default for MenusConfig {
    fn default() -> Self {
        Self { auto_reshow: true }
    }
}

/// Experiments (`[experimental]`, #35). Hand-edited only; each one either
/// becomes a real setting or is dropped.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct ExperimentalConfig {
    /// With a menu open in the app, label only the menu's items
    /// (roadmap step 7b). Off: the element picker ignores open menus.
    pub label_only_menu: bool,
}

impl Default for ExperimentalConfig {
    fn default() -> Self {
        Self {
            label_only_menu: true,
        }
    }
}

/// Scroll mode tuning (`[scroll]`). Distances are in lines, converted
/// through the Windows "lines per wheel notch" setting so scroll mode
/// feels like the user's own mouse wheel. Out-of-range values are
/// clamped when applied ([`crate::scroll::MotionConfig::clamped`]).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct ScrollConfig {
    /// Lines one tap of `h j k l` scrolls. Default `3` (one wheel notch
    /// at the Windows default).
    pub step: u32,
    /// Glide speed while a key is held, lines per second. Default `40`.
    pub speed: u32,
    /// Shift multiplies step and speed by this. Default `3`.
    pub fast_multiplier: u32,
    /// A key held this long (ms) starts gliding. Default `150`.
    pub hold_ms: u32,
    /// Time (ms) to ramp up to full glide speed. Default `150`.
    pub ramp_ms: u32,
    /// Rebound keys (`[scroll.keys]`). Left out of the file when empty.
    #[serde(skip_serializing_if = "ScrollKeyNames::is_empty")]
    pub keys: ScrollKeyNames,
}

/// Scroll mode keys (`[scroll.keys]`), each named by the character it
/// types in the user's keyboard layout. Actions left out keep their
/// default key (the `h j k l d u` positions). Resolved and checked by
/// [`crate::keymap::ScrollKeymap::from_config`].
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub struct ScrollKeyNames {
    /// Scroll left. Default `h`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub left: Option<KeyList>,
    /// Scroll down. Default `j`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub down: Option<KeyList>,
    /// Scroll up. Default `k`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub up: Option<KeyList>,
    /// Scroll right. Default `l`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub right: Option<KeyList>,
    /// Half a page down. Default `d`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub half_down: Option<KeyList>,
    /// Half a page up. Default `u`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub half_up: Option<KeyList>,
}

impl ScrollKeyNames {
    /// No action rebound.
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }
}

/// One key (`down = "u"`) or several (`down = ["u", "n"]`).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(untagged)]
pub enum KeyList {
    /// A single key.
    One(String),
    /// Several keys for the same action.
    Many(Vec<String>),
}

impl KeyList {
    /// The key names, one or many.
    pub fn names(&self) -> &[String] {
        match self {
            Self::One(name) => std::slice::from_ref(name),
            Self::Many(names) => names,
        }
    }
}

impl Default for ScrollConfig {
    fn default() -> Self {
        Self {
            step: 3,
            speed: 40,
            fast_multiplier: 3,
            hold_ms: 150,
            ramp_ms: 150,
            keys: ScrollKeyNames::default(),
        }
    }
}

impl ScrollConfig {
    /// The motion tuning this config describes (clamped).
    pub fn motion(&self) -> crate::scroll::MotionConfig {
        crate::scroll::MotionConfig {
            step: self.step as f64,
            speed: self.speed as f64,
            fast_multiplier: self.fast_multiplier as f64,
            hold_ms: self.hold_ms as f64,
            ramp_ms: self.ramp_ms as f64,
            ..crate::scroll::MotionConfig::default()
        }
        .clamped()
    }
}

/// Physical keyboard settings. Alphabet presets resolve through the
/// layout (so "home row" means the home-row *keys*), and finger-aware
/// label rules use the geometry.
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct KeyboardConfig {
    /// Which layout to assume. Default `auto` follows the active Windows
    /// layout; pick a specific one when the keyboard remaps in firmware
    /// while Windows stays on QWERTY.
    pub layout: LayoutChoice,
    /// Board shape (`staggered`, `angle_mod`, `ortho`).
    pub geometry: Geometry,
}

/// Hotkey chord strings (parsed by [`crate::windows::hotkey::parse_hotkey`]).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct HotkeyBindings {
    /// Pick element in foreground window. Default: `Ctrl+Shift+Space`.
    pub pick_element: String,
    /// Pick window across all monitors. Default: `Ctrl+Alt+Space`.
    pub pick_window: String,
    /// Open settings dialog. Default: `Ctrl+Shift+,`.
    pub open_settings: String,
    /// Toggle scroll mode (#54). Default: `Ctrl+Alt+J`.
    pub scroll_mode: String,
}

impl Default for HotkeyBindings {
    fn default() -> Self {
        Self {
            pick_element: "Ctrl+Shift+Space".to_string(),
            pick_window: "Ctrl+Alt+Space".to_string(),
            open_settings: "Ctrl+Shift+,".to_string(),
            scroll_mode: "Ctrl+Alt+J".to_string(),
        }
    }
}

/// Hint label generation.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct HintConfig {
    /// Characters used to build hint labels, best key first. Default: the
    /// home row in finger-comfort order, `fjdkslagh`.
    /// When empty (and a `preset` is set), the alphabet is derived from
    /// the preset/builder fields below.
    pub alphabet: String,
    /// Allocation strategy. Default: [`HintStrategy::ShortestFirst`].
    pub strategy: HintStrategy,
    /// Built-in alphabet preset selected from a small menu in Settings.
    /// When set to anything other than [`AlphabetPreset::Custom`] the
    /// `alphabet` field is rebuilt from this preset plus the modifier
    /// flags below on Save.
    pub preset: AlphabetPreset,
    /// Append the digits `0123456789` to the preset alphabet.
    pub include_numbers: bool,
    /// Append the right-hand extension keys `;'` to the preset alphabet.
    pub include_extended: bool,
    /// Strip ambiguous characters (`I`, `l`, `O`, `0`) from the final
    /// alphabet so the user can't confuse them on a busy overlay.
    pub exclude_ambiguous: bool,
    /// Free-form characters appended to the preset alphabet. Useful for
    /// keyboard layouts with handy non-ASCII keys (e.g. dead keys on
    /// AZERTY) that would otherwise be unreachable.
    pub custom_additions: String,
    /// Minimum number of single-character hints to *guarantee* on every
    /// scene, even when math-optimal allocation would skip them.
    ///
    /// When a scene has many targets (e.g. > 73 with the 9-char home
    /// row), the Vimium-style allocator skips length-1 hints because
    /// promoting one would force `n` length-`L` hints to grow by one
    /// character — net cost across the scene is higher. That's
    /// average-keystroke optimal but ergonomically surprising: users
    /// expect "shortest first" to mean "at least one single-key hint".
    ///
    /// Setting this to a positive number reserves at least that many
    /// length-1 hints, then spreads the rest of the count over the
    /// remaining prefix keys (the strongest-finger keys that can still
    /// be followed by nearly every other key — `d` then `k` on the
    /// QWERTY home row). Trades a small average-typing penalty
    /// for guaranteed one-key reach on the most-likely targets.
    ///
    /// Capped at `n − 1` at runtime (we always leave at least one
    /// prefix slot for multi-char hints when count > n). Default `7`
    /// leaves room for two prefix keys on the 9-key home row: busy
    /// scenes use 8 singles and one prefix (`d`) while that's cheapest,
    /// then 7 singles and two (`d`, `k`) once more targets need it —
    /// whichever needs fewer keystrokes. Set to `0` to
    /// fall back to the math-optimal Vimium allocation that
    /// minimises average keystrokes at the cost of one-key reach.
    #[serde(default = "default_min_singles")]
    pub min_singles: usize,
    /// Which point the shortest labels radiate out from. Default:
    /// [`HintOrder::Center`] — the one-keystroke hints land in the middle
    /// of the window where the eye usually rests, instead of the top-left
    /// corner. `reading` restores the old enumeration order.
    pub order: HintOrder,
    /// Which consecutive key pairs multi-key labels may contain. Default
    /// [`ConsecutiveKeys::NoSameFinger`]: never the same key twice in a
    /// row, nor two keys typed by the same finger (fingers come from
    /// `[keyboard]`). `no_repeat` only forbids doubles; `allow` restores
    /// the original labels.
    pub consecutive_keys: ConsecutiveKeys,
}

/// Default for [`HintConfig::min_singles`]. Lifted to a free function so
/// `#[serde(default = "...")]` can call it on a per-field basis when
/// the user's `config.toml` is missing the entry — important because
/// users upgrading from earlier [Unreleased] builds where the default
/// was `0` would otherwise lose the new behaviour silently.
fn default_min_singles() -> usize {
    7
}

impl Default for HintConfig {
    fn default() -> Self {
        Self {
            alphabet: crate::hint::DEFAULT_ALPHABET.to_string(),
            strategy: HintStrategy::default(),
            preset: AlphabetPreset::default(),
            include_numbers: false,
            include_extended: false,
            exclude_ambiguous: true,
            custom_additions: String::new(),
            min_singles: default_min_singles(),
            order: HintOrder::default(),
            consecutive_keys: ConsecutiveKeys::default(),
        }
    }
}

/// Pre-built alphabet templates the Settings dialog exposes via a
/// dropdown. Mapping to actual characters lives in
/// [`crate::alphabet_presets`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum AlphabetPreset {
    /// Home row (`fjdkslagh` on QWERTY). Default — minimum hand movement.
    #[default]
    HomeRow,
    /// Home row plus right-hand extension keys (`fjdksla;gh'`).
    HomeRowExtended,
    /// All 26 letters, home row first (`fjdkslagh rueiwoqpty vmcxzbn`).
    LowercaseAlpha,
    /// Lowercase a-z plus 0-9.
    Alphanumeric,
    /// Top-row digits 0-9.
    Numbers,
    /// Don't apply any preset — use the `alphabet` field verbatim. The
    /// modifier flags (`include_numbers`, `exclude_ambiguous`, …) are
    /// also ignored in this mode so power-users get exactly what they
    /// typed.
    Custom,
}

/// Overlay color presets for both pickers.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(default)]
pub struct ColorConfig {
    /// Element picker colors.
    pub element: BadgeColors,
    /// Window picker colors.
    pub window: BadgeColors,
}

/// Hex color strings (`#RRGGBB`) for one badge style. Empty strings mean
/// "use the hardcoded default for this preset" so users can override one
/// color without listing all six.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(default)]
pub struct BadgeColors {
    /// Background color of the matchable badge.
    pub badge_bg: String,
    /// Text color of the matchable badge.
    pub badge_fg: String,
    /// Border color around both pills.
    pub border: String,
    /// Per-window opacity for the overlay, expressed as a percentage
    /// (0..=100). `0` means "use the preset default" so existing config
    /// files keep their previous behaviour. Values below ~50 quickly
    /// become unreadable; the settings UI clamps to a sensible range.
    pub opacity: u8,
    /// Tri-state override for "draw an arrow from each badge to the
    /// element it represents". `None` means "use the preset default"
    /// (on for elements, off for windows) so existing TOML files keep
    /// their previous look. Set explicitly to override per picker.
    pub show_leader: Option<bool>,
    /// Optional pen color for the leader line + arrowhead, as a hex
    /// `#RRGGBB`. Empty string → use the preset default.
    pub leader_color: String,
    /// Badge label height in pixels at 100 % display scaling. Each
    /// monitor scales it by its own scaling, so labels keep the same
    /// apparent size everywhere. `0` means the preset (13 for elements,
    /// 30 for windows).
    pub font_size: u8,
    /// Badge shape: `"rect"` (corner badge) or `"callout"` (rounded
    /// label below the element with a tail pointing at it). Empty string
    /// → preset default (callout for elements, rect for windows).
    pub shape: String,
}

/// Windows startup integration.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(default)]
pub struct StartupConfig {
    /// Whether the Run-registry shim is currently installed. The Settings
    /// window mirrors this back to the registry on Save; the in-process
    /// flag is here so we have a single source of truth for the UI.
    pub launch_at_startup: bool,
}

/// Element-targeting scope. Picks which set of windows the element
/// picker enumerates when the user fires its leader chord.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct ScopeConfig {
    /// Scope mode. See [`ScopeMode`].
    pub mode: ScopeMode,
    /// Hard cap on elements collected per enumeration, applied across
    /// the entire scope. Prevents "all windows" mode on a busy desktop
    /// from producing a wall of badges that can't be parsed visually.
    pub max_elements: usize,
}

impl Default for ScopeConfig {
    fn default() -> Self {
        Self {
            mode: ScopeMode::default(),
            max_elements: 300,
        }
    }
}

/// Which set of windows the element picker enumerates. Defaults to
/// [`Self::ActiveWindow`] (the v0.3.0 behaviour) so existing users see
/// no change after upgrade.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ScopeMode {
    /// Only the foreground window (legacy behaviour).
    #[default]
    ActiveWindow,
    /// All visible top-level windows on the focused window's monitor
    /// (the cursor's monitor when the desktop has focus).
    ActiveMonitor,
    /// All visible top-level windows across every monitor.
    AllWindows,
}

/// Performance / caching toggles.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct PerformanceConfig {
    /// When `true`, the backend caches enumeration results per HWND for
    /// `cache_ttl_ms` milliseconds. Repeated invocations on the same
    /// window (e.g. cancelling and retrying) skip the UIA tree walk
    /// entirely.
    pub enable_caching: bool,
    /// Lifetime of a cache entry in milliseconds. Lower values are
    /// safer (the UI is less likely to drift from reality) but reduce
    /// the cache hit rate.
    pub cache_ttl_ms: u64,
}

impl Default for PerformanceConfig {
    fn default() -> Self {
        Self {
            enable_caching: true,
            cache_ttl_ms: 500,
        }
    }
}

impl Config {
    /// Path to the config file under `%APPDATA%\jumpkey\config.toml`.
    /// Returns `None` if `APPDATA` isn't set (very unusual on Windows; we
    /// just fall back to defaults in that case).
    pub fn file_path() -> Option<PathBuf> {
        let appdata = std::env::var_os("APPDATA")?;
        let mut path = PathBuf::from(appdata);
        path.push("jumpkey");
        path.push("config.toml");
        Some(path)
    }

    /// Load config from disk, falling back to defaults on any failure.
    /// Logs a warning (via `tracing`) when the file exists but is invalid
    /// so users editing TOML by hand can spot mistakes in the log file.
    pub fn load_or_default() -> Self {
        match Self::try_load() {
            Ok(Some(cfg)) => {
                tracing::info!("loaded config from disk");
                cfg
            }
            Ok(None) => {
                tracing::info!("no config file found, using defaults");
                Self::default()
            }
            Err(e) => {
                tracing::warn!(error = ?e, "config file is invalid, using defaults");
                Self::default()
            }
        }
    }

    /// Attempt to load the config. Returns `Ok(None)` when the file simply
    /// doesn't exist (the common first-run case), `Err` for malformed TOML
    /// or I/O failures. A parse error's message names the line and column,
    /// so callers can show it to the user as is.
    ///
    /// Callers that already have a working config (the hot-reload path)
    /// must keep it on `Err` rather than fall back to defaults: a typo or
    /// a half-written file would otherwise reset every live setting.
    pub fn try_load() -> anyhow::Result<Option<Self>> {
        let Some(path) = Self::file_path() else {
            return Ok(None);
        };
        Self::load_from(&path)
    }

    /// [`Self::try_load`] for an explicit path.
    pub fn load_from(path: &std::path::Path) -> anyhow::Result<Option<Self>> {
        if !path.exists() {
            return Ok(None);
        }
        let text = std::fs::read_to_string(path)?;
        let cfg: Config = toml::from_str(&text)?;
        Ok(Some(cfg))
    }

    /// Serialize and write the config to `%APPDATA%\jumpkey\config.toml`,
    /// creating the directory if needed. See [`Self::save_to`].
    pub fn save(&self) -> anyhow::Result<()> {
        let path = Self::file_path()
            .ok_or_else(|| anyhow::anyhow!("APPDATA env var not set; cannot save config"))?;
        self.save_to(&path)?;
        tracing::info!(?path, "config saved");
        Ok(())
    }

    /// Write the config to `path` atomically: write a sibling temp file,
    /// then rename it over `path` (which replaces it on Windows), so the
    /// hot-reload watcher never reads a half-written file. If the rename
    /// fails (e.g. an editor holds the file open without delete sharing),
    /// fall back to writing `path` directly rather than failing the save.
    pub fn save_to(&self, path: &std::path::Path) -> anyhow::Result<()> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let text = toml::to_string_pretty(self)?;
        // The watcher treats any `config.toml*` name as the config, so
        // the temp file's own events only trigger the usual debounced
        // reload, which then reads the finished file.
        let mut tmp = path.as_os_str().to_owned();
        tmp.push(".tmp");
        let tmp = std::path::PathBuf::from(tmp);
        std::fs::write(&tmp, &text)?;
        if let Err(e) = std::fs::rename(&tmp, path) {
            tracing::warn!(error = ?e, "atomic config save failed; writing in place");
            let _ = std::fs::remove_file(&tmp);
            std::fs::write(path, &text)?;
        }
        Ok(())
    }

    /// Delete the config file. Used by the "Reset to Defaults" button —
    /// next launch will load defaults again.
    pub fn delete_file() -> anyhow::Result<()> {
        let Some(path) = Self::file_path() else {
            return Ok(());
        };
        if path.exists() {
            std::fs::remove_file(&path)?;
            tracing::info!(?path, "config file deleted");
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_round_trip_through_toml() {
        let cfg = Config::default();
        let text = toml::to_string_pretty(&cfg).unwrap();
        let parsed: Config = toml::from_str(&text).unwrap();
        assert_eq!(cfg, parsed);
    }

    #[test]
    fn missing_sections_fall_back_to_defaults() {
        let text = "[hotkeys]\npick_element = \"Ctrl+Alt+K\"\n";
        let cfg: Config = toml::from_str(text).unwrap();
        assert_eq!(cfg.hotkeys.pick_element, "Ctrl+Alt+K");
        // Other fields keep their defaults.
        assert_eq!(cfg.hotkeys.pick_window, "Ctrl+Alt+Space");
        assert_eq!(cfg.hints.alphabet, crate::hint::DEFAULT_ALPHABET);
        assert_eq!(cfg.hints.strategy, HintStrategy::ShortestFirst);
        assert_eq!(cfg.hints.order, HintOrder::Center);
        assert_eq!(cfg.scope.mode, ScopeMode::ActiveWindow);
        assert_eq!(cfg.scope.max_elements, 300);
        assert!(cfg.performance.enable_caching);
        assert_eq!(cfg.performance.cache_ttl_ms, 500);
    }

    #[test]
    fn scroll_section_defaults_and_parses() {
        let cfg: Config = toml::from_str("").unwrap();
        assert_eq!(cfg.hotkeys.scroll_mode, "Ctrl+Alt+J");
        assert_eq!(cfg.scroll, ScrollConfig::default());
        let cfg: Config = toml::from_str("[scroll]\nspeed = 80\n").unwrap();
        assert_eq!(cfg.scroll.speed, 80);
        assert_eq!(cfg.scroll.step, 3);
        let m = ScrollConfig {
            speed: 0,
            ..ScrollConfig::default()
        }
        .motion();
        assert!(m.speed >= 1.0, "clamped");
    }

    #[test]
    fn submenus_get_labels_unless_turned_off() {
        let cfg = Config::default();
        assert!(cfg.menus.auto_reshow);
        let cfg: Config = toml::from_str("[menus]\nauto_reshow = false\n").unwrap();
        assert!(!cfg.menus.auto_reshow);
    }

    #[test]
    fn label_only_menu_is_on_unless_turned_off() {
        let cfg: Config = toml::from_str("").unwrap();
        assert!(cfg.experimental.label_only_menu);
        let cfg: Config = toml::from_str("[experimental]\nlabel_only_menu = false\n").unwrap();
        assert!(!cfg.experimental.label_only_menu);
    }

    #[test]
    fn scroll_keys_parse_and_round_trip() {
        let text = "[scroll]\nspeed = 80\n\n[scroll.keys]\nleft = \"y\"\ndown = [\"u\", \"n\"]\n";
        let cfg: Config = toml::from_str(text).unwrap();
        assert_eq!(cfg.scroll.speed, 80);
        assert_eq!(cfg.scroll.keys.left, Some(KeyList::One("y".into())));
        assert_eq!(
            cfg.scroll.keys.down,
            Some(KeyList::Many(vec!["u".into(), "n".into()]))
        );
        assert_eq!(cfg.scroll.keys.up, None);
        let back: Config = toml::from_str(&toml::to_string_pretty(&cfg).unwrap()).unwrap();
        assert_eq!(back, cfg);
        // A typo in an action name is an error, not silently ignored.
        assert!(toml::from_str::<Config>("[scroll.keys]\ndwon = \"u\"\n").is_err());
    }

    #[test]
    fn unbound_scroll_keys_stay_out_of_the_file() {
        let text = toml::to_string_pretty(&Config::default()).unwrap();
        assert!(!text.contains("[scroll.keys]"), "{text}");
    }

    #[test]
    fn empty_toml_is_all_defaults() {
        let cfg: Config = toml::from_str("").unwrap();
        assert_eq!(cfg, Config::default());
    }

    #[test]
    fn scope_mode_serializes_as_snake_case() {
        let cfg = ScopeConfig {
            mode: ScopeMode::AllWindows,
            max_elements: 100,
        };
        let text = toml::to_string(&cfg).unwrap();
        assert!(
            text.contains("all_windows"),
            "expected snake_case in {text:?}"
        );
    }

    #[test]
    fn legacy_config_without_scope_or_performance_loads() {
        // Older config files only had hotkeys, hints, colors, startup.
        // They must continue to deserialize cleanly into the new struct
        // — anything missing falls back to defaults.
        let text = r#"
            [hotkeys]
            pick_element = "Ctrl+Shift+Space"
            pick_window  = "Ctrl+Alt+Space"
            [hints]
            alphabet = "asdfghjkl"
            [colors.element]
            badge_bg = ""
            [colors.window]
            badge_bg = ""
            [startup]
            launch_at_startup = false
        "#;
        let cfg: Config = toml::from_str(text).unwrap();
        assert_eq!(cfg.scope, ScopeConfig::default());
        assert_eq!(cfg.performance, PerformanceConfig::default());
    }

    #[test]
    fn keyboard_section_parses_and_defaults() {
        let cfg: Config = toml::from_str("").unwrap();
        assert_eq!(cfg.keyboard.layout, LayoutChoice::Auto);
        assert_eq!(cfg.keyboard.geometry, Geometry::Staggered);
        let cfg: Config =
            toml::from_str("[keyboard]\nlayout = \"colemak_dh\"\ngeometry = \"angle_mod\"")
                .unwrap();
        assert_eq!(cfg.keyboard.layout, LayoutChoice::ColemakDh);
        assert_eq!(cfg.keyboard.geometry, Geometry::AngleMod);
    }

    #[test]
    fn consecutive_keys_defaults_and_parses() {
        let cfg: Config = toml::from_str("").unwrap();
        assert_eq!(cfg.hints.consecutive_keys, ConsecutiveKeys::NoSameFinger);
        let cfg: Config = toml::from_str("[hints]\nconsecutive_keys = \"allow\"").unwrap();
        assert_eq!(cfg.hints.consecutive_keys, ConsecutiveKeys::Allow);
        let cfg: Config = toml::from_str("[hints]\nconsecutive_keys = \"no_repeat\"").unwrap();
        assert_eq!(cfg.hints.consecutive_keys, ConsecutiveKeys::NoRepeat);
    }

    #[test]
    fn hint_order_parses_from_toml() {
        let cfg: Config = toml::from_str("[hints]\norder = \"cursor\"").unwrap();
        assert_eq!(cfg.hints.order, HintOrder::Cursor);
        let cfg: Config = toml::from_str("[hints]\norder = \"reading\"").unwrap();
        assert_eq!(cfg.hints.order, HintOrder::Reading);
    }

    /// A fresh, empty directory under the system temp dir, unique to
    /// this test (process id + name), removed first if left over.
    fn scratch_dir(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("jumpkey-test-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn load_from_missing_file_is_none() {
        let dir = scratch_dir("missing");
        assert!(Config::load_from(&dir.join("config.toml"))
            .unwrap()
            .is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn load_from_bad_toml_is_err_naming_the_line() {
        let dir = scratch_dir("bad");
        let path = dir.join("config.toml");
        std::fs::write(&path, "[scope]\nmode = \"active_window\"\n[hints\n").unwrap();
        let err = Config::load_from(&path).expect_err("malformed TOML must not load");
        let msg = format!("{err:#}");
        assert!(msg.contains("line 3"), "error should name the line: {msg}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn save_to_round_trips_and_leaves_no_temp_file() {
        let dir = scratch_dir("save");
        let path = dir.join("jumpkey").join("config.toml");
        let mut cfg = Config::default();
        cfg.hints.order = HintOrder::Reading;
        cfg.save_to(&path).unwrap();
        // Overwrite an existing file too (rename must replace it).
        cfg.hints.order = HintOrder::Cursor;
        cfg.save_to(&path).unwrap();
        let loaded = Config::load_from(&path).unwrap().expect("file was saved");
        assert_eq!(loaded, cfg);
        let names: Vec<_> = std::fs::read_dir(path.parent().unwrap())
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(names, vec![std::ffi::OsString::from("config.toml")]);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
