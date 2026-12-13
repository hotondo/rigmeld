use crate::probe::SystemApp;

#[cfg(windows)]
pub fn scan_uninstall_registry() -> Vec<SystemApp> {
    use std::path::PathBuf;
    use winreg::enums::{HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_READ};
    use winreg::RegKey;

    let mut apps = Vec::new();
    let locations = [
        (
            HKEY_LOCAL_MACHINE,
            r"SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall",
            true,
        ),
        (
            HKEY_LOCAL_MACHINE,
            r"SOFTWARE\WOW6432Node\Microsoft\Windows\CurrentVersion\Uninstall",
            true,
        ),
        (
            HKEY_CURRENT_USER,
            r"SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall",
            false,
        ),
    ];

    for (hive, subkey, system_wide) in locations {
        let root = RegKey::predef(hive);
        let Ok(uninstall_key) = root.open_subkey_with_flags(subkey, KEY_READ) else {
            continue;
        };

        for name in uninstall_key.enum_keys().flatten() {
            let Ok(app_key) = uninstall_key.open_subkey_with_flags(&name, KEY_READ) else {
                continue;
            };
            let Ok(display_name) = app_key.get_value::<String, _>("DisplayName") else {
                continue;
            };
            if display_name.trim().is_empty() {
                continue;
            }
            let version = app_key.get_value::<String, _>("DisplayVersion").ok();
            let publisher = app_key.get_value::<String, _>("Publisher").ok();
            let install_location = app_key
                .get_value::<String, _>("InstallLocation")
                .ok()
                .filter(|s| !s.trim().is_empty())
                .map(PathBuf::from);
            let product_code = if name.starts_with('{') && name.ends_with('}') {
                Some(name.clone())
            } else {
                None
            };

            apps.push(SystemApp {
                display_name,
                version,
                publisher,
                install_location,
                product_code,
                system_wide,
            });
        }
    }

    apps
}

#[cfg(not(windows))]
pub fn scan_uninstall_registry() -> Vec<SystemApp> {
    Vec::new()
}

#[cfg(windows)]
pub fn is_elevated() -> bool {
    // Lightweight heuristic: try opening HKLM\SOFTWARE with write access, or check `net session`.
    use winreg::enums::{HKEY_LOCAL_MACHINE, KEY_WRITE};
    use winreg::RegKey;
    RegKey::predef(HKEY_LOCAL_MACHINE)
        .open_subkey_with_flags(r"SOFTWARE\Microsoft\Windows\CurrentVersion", KEY_WRITE)
        .is_ok()
}

#[cfg(not(windows))]
pub fn is_elevated() -> bool {
    false
}
