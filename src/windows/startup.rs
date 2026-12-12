//! Windows "launch at login" integration via the Run registry key.
//!
//! We use `HKCU\Software\Microsoft\Windows\CurrentVersion\Run` rather than
//! the system-wide `HKLM` variant so that:
//!
//! - No admin elevation is needed (per-user install pattern).
//! - Uninstalling/removing the binary won't leave orphaned `HKLM` entries.
//! - The setting follows the user across machines if they roam profiles.
//!
//! The value name is hardcoded to `jumpkey` so we don't have to guess at
//! enable/disable time. The value data is the quoted absolute path to the
//! currently-running executable (captured via [`std::env::current_exe`])
//! followed by [`AUTOSTART_FLAG`], so a launch at login can be told apart
//! from one the user started (only the latter shows the "running" balloon).

use anyhow::{Context, Result};
use windows::core::PCWSTR;
use windows::Win32::Foundation::ERROR_FILE_NOT_FOUND;
use windows::Win32::System::Registry::{
    RegCloseKey, RegDeleteValueW, RegOpenKeyExW, RegQueryValueExW, RegSetValueExW, HKEY,
    HKEY_CURRENT_USER, KEY_READ, KEY_SET_VALUE, REG_SZ,
};

const RUN_KEY: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Run";
const VALUE_NAME: &str = "jumpkey";

/// Command-line flag the Run entry passes, marking a launch at login.
pub const AUTOSTART_FLAG: &str = "--autostart";

/// Whether jumpkey is currently registered to launch with Windows. Returns
/// `Ok(false)` when the value is missing (the common state); `Err` only on
/// genuine registry failures (corruption, ACL surprises) since users may
/// poll this on UI open and we don't want a benign "missing" to look like
/// a real problem.
pub fn is_enabled() -> Result<bool> {
    let mut hkey = HKEY::default();
    let subkey = to_wide(RUN_KEY);
    let value_name = to_wide(VALUE_NAME);

    unsafe {
        let r = RegOpenKeyExW(
            HKEY_CURRENT_USER,
            PCWSTR(subkey.as_ptr()),
            0,
            KEY_READ,
            &mut hkey,
        );
        if r.is_err() {
            return Err(anyhow::anyhow!(
                "RegOpenKeyExW failed: 0x{:08X}",
                r.0 as u32
            ));
        }

        let r = RegQueryValueExW(hkey, PCWSTR(value_name.as_ptr()), None, None, None, None);
        let _ = RegCloseKey(hkey);

        if r == ERROR_FILE_NOT_FOUND {
            Ok(false)
        } else if r.is_ok() {
            Ok(true)
        } else {
            Err(anyhow::anyhow!(
                "RegQueryValueExW failed: 0x{:08X}",
                r.0 as u32
            ))
        }
    }
}

/// Enable or disable Windows startup integration for the current user.
///
/// On enable: writes `HKCU\...\Run\jumpkey = "<absolute exe path>"`.
/// On disable: deletes the value (idempotent — removing a missing value
/// is treated as success so the Settings window can call this
/// unconditionally on save).
pub fn set_enabled(enable: bool) -> Result<()> {
    if enable {
        enable_startup()
    } else {
        disable_startup()
    }
}

/// If jumpkey is registered to launch at login but the entry doesn't match
/// what [`set_enabled`] writes today (an entry written before
/// [`AUTOSTART_FLAG`] existed, or one pointing at an older exe path),
/// rewrite it. Leaves a missing entry alone: the user turned it off.
pub fn refresh_if_enabled() -> Result<()> {
    let Some(current) = read_value()? else {
        return Ok(());
    };
    let expected = run_command()?;
    if current != expected {
        tracing::info!(old = %current, new = %expected, "updating Windows startup entry");
        enable_startup()?;
    }
    Ok(())
}

/// The value data the Run entry should hold: `"<exe>" --autostart`.
fn run_command() -> Result<String> {
    let exe = std::env::current_exe().context("getting current_exe path")?;
    let exe_str = exe
        .to_str()
        .ok_or_else(|| anyhow::anyhow!("exe path is not valid UTF-8: {exe:?}"))?;
    Ok(format_run_command(exe_str))
}

fn format_run_command(exe: &str) -> String {
    format!("\"{exe}\" {AUTOSTART_FLAG}")
}

/// The Run entry's current data, or `None` when there is no entry.
fn read_value() -> Result<Option<String>> {
    let subkey = to_wide(RUN_KEY);
    let value_name = to_wide(VALUE_NAME);
    let mut hkey = HKEY::default();

    unsafe {
        let r = RegOpenKeyExW(
            HKEY_CURRENT_USER,
            PCWSTR(subkey.as_ptr()),
            0,
            KEY_READ,
            &mut hkey,
        );
        if r.is_err() {
            anyhow::bail!("RegOpenKeyExW failed: 0x{:08X}", r.0 as u32);
        }

        // Size first, then the data. Run entries are short; a value that
        // grows between the two calls just fails this best-effort check.
        let mut byte_len = 0u32;
        let r = RegQueryValueExW(
            hkey,
            PCWSTR(value_name.as_ptr()),
            None,
            None,
            None,
            Some(&mut byte_len),
        );
        if r == ERROR_FILE_NOT_FOUND {
            let _ = RegCloseKey(hkey);
            return Ok(None);
        }
        if r.is_err() {
            let _ = RegCloseKey(hkey);
            anyhow::bail!("RegQueryValueExW failed: 0x{:08X}", r.0 as u32);
        }

        let mut buf = vec![0u16; (byte_len as usize).div_ceil(2)];
        let r = RegQueryValueExW(
            hkey,
            PCWSTR(value_name.as_ptr()),
            None,
            None,
            Some(buf.as_mut_ptr() as *mut u8),
            Some(&mut byte_len),
        );
        let _ = RegCloseKey(hkey);
        if r.is_err() {
            anyhow::bail!("RegQueryValueExW failed: 0x{:08X}", r.0 as u32);
        }

        let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        Ok(Some(String::from_utf16_lossy(&buf[..end])))
    }
}

fn enable_startup() -> Result<()> {
    let command = run_command()?;
    let exe_str = command.as_str();

    let subkey = to_wide(RUN_KEY);
    let value_name = to_wide(VALUE_NAME);
    let mut value_data = to_wide(exe_str);

    let mut hkey = HKEY::default();

    unsafe {
        let r = RegOpenKeyExW(
            HKEY_CURRENT_USER,
            PCWSTR(subkey.as_ptr()),
            0,
            KEY_SET_VALUE,
            &mut hkey,
        );
        if r.is_err() {
            anyhow::bail!("RegOpenKeyExW failed: 0x{:08X}", r.0 as u32);
        }

        // Length in bytes including the trailing NUL.
        let byte_len = value_data.len() * std::mem::size_of::<u16>();
        let bytes = std::slice::from_raw_parts_mut(value_data.as_mut_ptr() as *mut u8, byte_len);
        let r = RegSetValueExW(hkey, PCWSTR(value_name.as_ptr()), 0, REG_SZ, Some(bytes));
        let _ = RegCloseKey(hkey);

        if r.is_err() {
            anyhow::bail!("RegSetValueExW failed: 0x{:08X}", r.0 as u32);
        }
    }

    tracing::info!(command = %exe_str, "registered for Windows startup");
    Ok(())
}

fn disable_startup() -> Result<()> {
    let subkey = to_wide(RUN_KEY);
    let value_name = to_wide(VALUE_NAME);

    let mut hkey = HKEY::default();

    unsafe {
        let r = RegOpenKeyExW(
            HKEY_CURRENT_USER,
            PCWSTR(subkey.as_ptr()),
            0,
            KEY_SET_VALUE,
            &mut hkey,
        );
        if r.is_err() {
            anyhow::bail!("RegOpenKeyExW failed: 0x{:08X}", r.0 as u32);
        }

        let r = RegDeleteValueW(hkey, PCWSTR(value_name.as_ptr()));
        let _ = RegCloseKey(hkey);

        if r == ERROR_FILE_NOT_FOUND {
            // Nothing to remove — that's fine.
            tracing::debug!("startup key already absent");
            return Ok(());
        }
        if r.is_err() {
            anyhow::bail!("RegDeleteValueW failed: 0x{:08X}", r.0 as u32);
        }
    }

    tracing::info!("removed Windows startup registration");
    Ok(())
}

fn to_wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn run_command_quotes_path_and_marks_autostart() {
        assert_eq!(
            format_run_command(r"C:\Program Files\jumpkey\jumpkey.exe"),
            r#""C:\Program Files\jumpkey\jumpkey.exe" --autostart"#
        );
    }
}
