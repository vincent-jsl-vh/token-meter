//! Cross-platform current-user login autostart registration (default OFF).
//!
//! - Windows: `HKCU\Software\Microsoft\Windows\CurrentVersion\Run\TokenMeter`
//! - macOS: `~/Library/LaunchAgents/com.tokenmeter.app.plist`
//! - Linux: `$XDG_CONFIG_HOME/autostart/token-meter.desktop` (or `~/.config/autostart/token-meter.desktop`)
//!
//! Never auto-enabled unless explicitly toggled by the user.

use std::path::Path;

use anyhow::Result;

pub const AUTOSTART_VALUE_NAME: &str = "TokenMeter";
pub const MACOS_LAUNCH_AGENT_LABEL: &str = "com.tokenmeter.app";

/// Formats the quoted executable command line stored in startup entries.
pub fn format_run_command(exe_path: &Path) -> String {
    format!("\"{}\"", exe_path.display())
}

/// Builds a macOS `LaunchAgents` `.plist` manifest launching `exe_path` at login.
pub fn build_macos_launch_agent_plist(exe_path: &Path) -> String {
    let escaped = escape_xml_text(&exe_path.to_string_lossy());
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>Label</key>
    <string>{MACOS_LAUNCH_AGENT_LABEL}</string>
    <key>ProgramArguments</key>
    <array>
        <string>{escaped}</string>
    </array>
    <key>RunAtLoad</key>
    <true/>
    <key>KeepAlive</key>
    <false/>
</dict>
</plist>
"#
    )
}

/// Builds a FreeDesktop `.desktop` autostart entry for Linux desktop environments.
pub fn build_linux_desktop_entry(exe_path: &Path) -> String {
    let escaped = exe_path
        .to_string_lossy()
        .replace('\\', "\\\\")
        .replace('"', "\\\"");
    format!(
        "[Desktop Entry]\n\
         Type=Application\n\
         Version=1.0\n\
         Name=Token Meter\n\
         Comment=AI Token Usage Meter\n\
         Exec=\"{escaped}\"\n\
         Terminal=false\n\
         X-GNOME-Autostart-enabled=true\n"
    )
}

fn escape_xml_text(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            _ => out.push(ch),
        }
    }
    out
}

#[cfg(windows)]
mod imp {
    use super::*;
    use anyhow::{Context, anyhow};
    use windows::{
        Win32::{
            Foundation::{ERROR_FILE_NOT_FOUND, ERROR_SUCCESS},
            System::Registry::{
                HKEY, HKEY_CURRENT_USER, KEY_READ, KEY_SET_VALUE, REG_EXPAND_SZ, REG_SZ,
                REG_VALUE_TYPE, RegCloseKey, RegCreateKeyW, RegDeleteValueW, RegOpenKeyExW,
                RegQueryValueExW, RegSetValueExW,
            },
        },
        core::{PCWSTR, w},
    };

    const RUN_SUBKEY: PCWSTR = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Run");
    const VALUE_NAME_W: PCWSTR = w!("TokenMeter");

    struct RegKeyGuard(HKEY);

    impl Drop for RegKeyGuard {
        fn drop(&mut self) {
            if !self.0.is_invalid() {
                unsafe {
                    let _ = RegCloseKey(self.0);
                }
            }
        }
    }

    pub(super) fn encode_utf16_z_bytes(text: &str) -> Vec<u8> {
        let mut wide: Vec<u16> = text.encode_utf16().collect();
        wide.push(0);
        let mut bytes = Vec::with_capacity(wide.len() * 2);
        for unit in wide {
            bytes.extend_from_slice(&unit.to_le_bytes());
        }
        bytes
    }

    pub fn is_autostart_enabled() -> bool {
        let mut hkey = HKEY::default();
        let open_err =
            unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, RUN_SUBKEY, 0, KEY_READ, &mut hkey) };
        if open_err != ERROR_SUCCESS {
            return false;
        }
        let _guard = RegKeyGuard(hkey);

        let mut reg_type = REG_VALUE_TYPE(0);
        let mut byte_len: u32 = 0;
        let query_err = unsafe {
            RegQueryValueExW(
                hkey,
                VALUE_NAME_W,
                None,
                Some(&mut reg_type),
                None,
                Some(&mut byte_len),
            )
        };
        if query_err != ERROR_SUCCESS {
            return false;
        }
        (reg_type == REG_SZ || reg_type == REG_EXPAND_SZ) && byte_len > 2
    }

    pub fn set_autostart_enabled(enabled: bool) -> Result<()> {
        if enabled {
            let exe_path =
                std::env::current_exe().context("failed to resolve current executable path")?;
            let command = format_run_command(&exe_path);
            let bytes = encode_utf16_z_bytes(&command);

            let mut hkey = HKEY::default();
            let create_err = unsafe { RegCreateKeyW(HKEY_CURRENT_USER, RUN_SUBKEY, &mut hkey) };
            if create_err != ERROR_SUCCESS {
                return Err(anyhow!(
                    "RegCreateKeyW failed for HKCU Run key (code {})",
                    create_err.0
                ));
            }
            let _guard = RegKeyGuard(hkey);

            let set_err = unsafe { RegSetValueExW(hkey, VALUE_NAME_W, 0, REG_SZ, Some(&bytes)) };
            if set_err != ERROR_SUCCESS {
                return Err(anyhow!(
                    "RegSetValueExW failed for TokenMeter autostart (code {})",
                    set_err.0
                ));
            }
            Ok(())
        } else {
            let mut hkey = HKEY::default();
            let open_err = unsafe {
                RegOpenKeyExW(HKEY_CURRENT_USER, RUN_SUBKEY, 0, KEY_SET_VALUE, &mut hkey)
            };
            if open_err == ERROR_FILE_NOT_FOUND {
                return Ok(());
            }
            if open_err != ERROR_SUCCESS {
                return Err(anyhow!(
                    "RegOpenKeyExW failed for HKCU Run key (code {})",
                    open_err.0
                ));
            }
            let _guard = RegKeyGuard(hkey);

            let del_err = unsafe { RegDeleteValueW(hkey, VALUE_NAME_W) };
            if del_err == ERROR_SUCCESS || del_err == ERROR_FILE_NOT_FOUND {
                Ok(())
            } else {
                Err(anyhow!(
                    "RegDeleteValueW failed for TokenMeter autostart (code {})",
                    del_err.0
                ))
            }
        }
    }
}

#[cfg(target_os = "macos")]
mod imp {
    use super::*;
    use anyhow::{Context, anyhow};
    use std::{fs, path::PathBuf};

    fn plist_path() -> Option<PathBuf> {
        let home = dirs::home_dir()?;
        Some(
            home.join("Library")
                .join("LaunchAgents")
                .join(format!("{MACOS_LAUNCH_AGENT_LABEL}.plist")),
        )
    }

    pub fn is_autostart_enabled() -> bool {
        plist_path().is_some_and(|p| p.is_file())
    }

    pub fn set_autostart_enabled(enabled: bool) -> Result<()> {
        let path = plist_path().ok_or_else(|| anyhow!("failed to locate macOS home directory"))?;
        if enabled {
            let exe =
                std::env::current_exe().context("failed to resolve current executable path")?;
            if let Some(parent) = path.parent() {
                fs::create_dir_all(parent)
                    .with_context(|| format!("failed to create {}", parent.display()))?;
            }
            let content = build_macos_launch_agent_plist(&exe);
            fs::write(&path, content)
                .with_context(|| format!("failed to write {}", path.display()))?;
            Ok(())
        } else {
            if path.exists() {
                fs::remove_file(&path)
                    .with_context(|| format!("failed to remove {}", path.display()))?;
            }
            Ok(())
        }
    }
}

#[cfg(target_os = "linux")]
mod imp {
    use super::*;
    use anyhow::{Context, anyhow};
    use std::{fs, path::PathBuf};

    fn desktop_entry_path() -> Option<PathBuf> {
        let base = std::env::var_os("XDG_CONFIG_HOME")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .or_else(|| dirs::home_dir().map(|h| h.join(".config")))?;
        Some(base.join("autostart").join("token-meter.desktop"))
    }

    pub fn is_autostart_enabled() -> bool {
        desktop_entry_path().is_some_and(|p| p.is_file())
    }

    pub fn set_autostart_enabled(enabled: bool) -> Result<()> {
        let path =
            desktop_entry_path().ok_or_else(|| anyhow!("failed to locate XDG autostart dir"))?;
        if enabled {
            let exe =
                std::env::current_exe().context("failed to resolve current executable path")?;
            if let Some(parent) = path.parent() {
                fs::create_dir_all(parent)
                    .with_context(|| format!("failed to create {}", parent.display()))?;
            }
            let content = build_linux_desktop_entry(&exe);
            fs::write(&path, content)
                .with_context(|| format!("failed to write {}", path.display()))?;
            Ok(())
        } else {
            if path.exists() {
                fs::remove_file(&path)
                    .with_context(|| format!("failed to remove {}", path.display()))?;
            }
            Ok(())
        }
    }
}

#[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
mod imp {
    use super::*;
    use anyhow::anyhow;

    pub fn is_autostart_enabled() -> bool {
        false
    }

    pub fn set_autostart_enabled(_enabled: bool) -> Result<()> {
        Err(anyhow!("autostart is not supported on this platform"))
    }
}

/// Checks whether current-user login autostart is currently enabled.
pub fn is_autostart_enabled() -> bool {
    imp::is_autostart_enabled()
}

/// Enables or disables current-user login autostart for `TokenMeter`.
pub fn set_autostart_enabled(enabled: bool) -> Result<()> {
    imp::set_autostart_enabled(enabled)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_quoted_exe_command() {
        let cmd = format_run_command(Path::new(r"C:\Program Files\Token Meter\token-meter.exe"));
        assert_eq!(cmd, "\"C:\\Program Files\\Token Meter\\token-meter.exe\"");
    }

    #[cfg(windows)]
    #[test]
    fn encodes_utf16_null_terminated_bytes() {
        let bytes = imp::encode_utf16_z_bytes("AB");
        assert_eq!(bytes, vec![b'A', 0, b'B', 0, 0, 0]);
    }

    #[test]
    fn builds_valid_macos_launch_agent_plist() {
        let plist = build_macos_launch_agent_plist(Path::new(
            "/Applications/Token Meter & Co.app/Contents/MacOS/token-meter",
        ));
        assert!(plist.contains("<string>com.tokenmeter.app</string>"));
        assert!(plist.contains("Token Meter &amp; Co.app"));
        assert!(plist.contains("<key>RunAtLoad</key>"));
    }

    #[test]
    fn builds_valid_linux_desktop_entry() {
        let entry = build_linux_desktop_entry(Path::new("/usr/local/bin/token-meter"));
        assert!(entry.contains("[Desktop Entry]"));
        assert!(entry.contains("Exec=\"/usr/local/bin/token-meter\""));
        assert!(entry.contains("X-GNOME-Autostart-enabled=true"));
    }

    #[test]
    fn query_autostart_does_not_panic() {
        let _ = is_autostart_enabled();
    }
}
