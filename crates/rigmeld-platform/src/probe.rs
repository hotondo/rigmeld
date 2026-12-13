use async_trait::async_trait;
use rigmeld_provider_api::{CommandRunner, Platform};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// Provenance hint inferred from filesystem path / shim layout.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PathProvenanceHint {
    Provider(String),
    SystemOs,
    ManualOrUnknown,
}

/// An executable discovered by scanning PATH in precedence order.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiscoveredBinary {
    /// Executable base name (lowercase on Windows, exact on Unix, without `.exe`).
    pub name: String,
    /// Full path to the binary or shim.
    pub path: PathBuf,
    /// Resolved symlink target if this path is a symlink.
    pub resolved_target: Option<PathBuf>,
    /// 0-based index in PATH (lower index = higher precedence).
    pub path_order: usize,
    /// Heuristic provenance derived from the path or OS ownership query.
    pub provenance_hint: PathProvenanceHint,
    /// Optional OS package owner (e.g., from `pacman -Qo`).
    pub os_package_owner: Option<String>,
}

/// An application discovered from OS-level registries (e.g., Windows Uninstall keys).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SystemApp {
    pub display_name: String,
    pub version: Option<String>,
    pub publisher: Option<String>,
    pub install_location: Option<PathBuf>,
    pub product_code: Option<String>,
    pub system_wide: bool,
}

/// Abstraction over OS-level probes so discovery can be tested deterministically.
#[async_trait]
pub trait OsProbe: Send + Sync {
    /// Scan PATH in order for the given executable names (if `target_names` is empty, scans all).
    async fn scan_path_ordered(&self, target_names: &[String]) -> Vec<DiscoveredBinary>;

    /// Scan OS-level application registries (Windows HKLM/HKCU Uninstall keys, etc.).
    async fn scan_system_apps(&self) -> Vec<SystemApp>;

    /// Check whether the current process is already running with elevated privileges.
    fn is_elevated(&self) -> bool;

    /// Current target platform.
    fn platform(&self) -> Platform;
}

/// Infer which manager likely owns a binary based on its directory/shim path.
pub fn infer_path_provenance(path: &Path) -> PathProvenanceHint {
    let normalized = path.to_string_lossy().replace('\\', "/").to_lowercase();

    if normalized.contains("/scoop/shims/") || normalized.contains("/scoop/apps/") {
        return PathProvenanceHint::Provider("scoop".to_string());
    }
    if normalized.contains("/mise/shims/") || normalized.contains("/mise/installs/") {
        return PathProvenanceHint::Provider("mise".to_string());
    }
    if normalized.contains("/chocolatey/bin/") || normalized.contains("/chocolatey/lib/") {
        return PathProvenanceHint::Provider("choco".to_string());
    }
    if normalized.contains("/.bun/bin/") {
        return PathProvenanceHint::Provider("bun".to_string());
    }
    if normalized.contains("/npm/") || normalized.contains("/node_modules/.bin/") {
        return PathProvenanceHint::Provider("npm".to_string());
    }
    if normalized.contains("/winget/links/") || normalized.contains("/winget/packages/") {
        return PathProvenanceHint::Provider("winget".to_string());
    }
    if normalized.contains("/.local/bin/") {
        // Check if uv receipt exists adjacent or in uv tool directory; otherwise may be uv or manual.
        // Discovery engine refines this against `uv` inventory.
        return PathProvenanceHint::ManualOrUnknown;
    }
    if normalized.starts_with("/usr/bin/")
        || normalized.starts_with("/bin/")
        || normalized.starts_with("c:/windows/system32/")
    {
        return PathProvenanceHint::SystemOs;
    }

    PathProvenanceHint::ManualOrUnknown
}

/// Production OS probe using live filesystem, PATH, Windows Registry, and Linux package ownership.
pub struct NativeOsProbe {
    runner: Arc<dyn CommandRunner>,
    platform: Platform,
}

impl NativeOsProbe {
    pub fn new(runner: Arc<dyn CommandRunner>) -> Self {
        Self {
            runner,
            platform: Platform::current(),
        }
    }

    pub fn with_platform(mut self, platform: Platform) -> Self {
        self.platform = platform;
        self
    }
}

#[async_trait]
impl OsProbe for NativeOsProbe {
    async fn scan_path_ordered(&self, target_names: &[String]) -> Vec<DiscoveredBinary> {
        let mut results = Vec::new();
        let Some(path_var) = std::env::var_os("PATH") else {
            return results;
        };

        let targets_lower: Vec<String> = target_names.iter().map(|s| s.to_lowercase()).collect();
        let filter_active = !targets_lower.is_empty();

        for (order_idx, dir) in std::env::split_paths(&path_var).enumerate() {
            if !dir.is_dir() {
                continue;
            }
            if filter_active {
                for target in target_names {
                    let candidates = candidate_filenames(target, self.platform);
                    for fname in candidates {
                        let full_path = dir.join(&fname);
                        if full_path.is_file() {
                            let resolved = std::fs::canonicalize(&full_path).ok().filter(|p| p != &full_path);
                            let provenance = resolved
                                .as_deref()
                                .map(infer_path_provenance)
                                .filter(|h| !matches!(h, PathProvenanceHint::ManualOrUnknown))
                                .unwrap_or_else(|| infer_path_provenance(&full_path));

                            results.push(DiscoveredBinary {
                                name: target.to_lowercase(),
                                path: full_path,
                                resolved_target: resolved,
                                path_order: order_idx,
                                provenance_hint: provenance,
                                os_package_owner: None,
                            });
                            break;
                        }
                    }
                }
            } else if let Ok(entries) = std::fs::read_dir(&dir) {
                for entry in entries.flatten() {
                    let full_path = entry.path();
                    if !full_path.is_file() {
                        continue;
                    }
                    if let Some(stem) = executable_stem(&full_path, self.platform) {
                        let resolved = std::fs::canonicalize(&full_path).ok().filter(|p| p != &full_path);
                        let provenance = infer_path_provenance(&full_path);
                        results.push(DiscoveredBinary {
                            name: stem,
                            path: full_path,
                            resolved_target: resolved,
                            path_order: order_idx,
                            provenance_hint: provenance,
                            os_package_owner: None,
                        });
                    }
                }
            }
        }

        // On Linux, batch-query `pacman -Qo` for /usr/bin binaries to attribute OS package ownership.
        if self.platform == Platform::Linux {
            let linux_paths: Vec<PathBuf> = results
                .iter()
                .filter(|b| {
                    b.path.starts_with("/usr/bin")
                        || b.path.starts_with("/usr/local/bin")
                        || b.path.starts_with("/bin")
                })
                .map(|b| b.path.clone())
                .collect();

            if !linux_paths.is_empty() {
                let owners = crate::linux::query_pacman_owners(&linux_paths, self.runner.as_ref()).await;
                for bin in &mut results {
                    if let Some(pkg) = owners.get(&bin.path) {
                        bin.os_package_owner = Some(pkg.clone());
                        bin.provenance_hint = PathProvenanceHint::Provider("pacman".to_string());
                    }
                }
            }
        }

        results
    }

    async fn scan_system_apps(&self) -> Vec<SystemApp> {
        match self.platform {
            Platform::Windows => crate::windows::scan_uninstall_registry(),
            Platform::Linux | Platform::MacOs => Vec::new(),
        }
    }

    fn is_elevated(&self) -> bool {
        match self.platform {
            Platform::Windows => crate::windows::is_elevated(),
            Platform::Linux | Platform::MacOs => crate::linux::is_elevated(),
        }
    }

    fn platform(&self) -> Platform {
        self.platform
    }
}

fn candidate_filenames(target: &str, platform: Platform) -> Vec<String> {
    match platform {
        Platform::Windows => {
            let mut v = vec![
                format!("{target}.exe"),
                format!("{target}.cmd"),
                format!("{target}.bat"),
                format!("{target}.ps1"),
                target.to_string(),
            ];
            v.dedup();
            v
        }
        Platform::Linux | Platform::MacOs => vec![target.to_string()],
    }
}

fn executable_stem(path: &Path, platform: Platform) -> Option<String> {
    match platform {
        Platform::Windows => {
            let ext = path.extension()?.to_str()?.to_ascii_lowercase();
            if matches!(ext.as_str(), "exe" | "cmd" | "bat" | "ps1") {
                Some(path.file_stem()?.to_str()?.to_ascii_lowercase())
            } else {
                None
            }
        }
        Platform::Linux | Platform::MacOs => {
            Some(path.file_name()?.to_str()?.to_string())
        }
    }
}

/// Deterministic mock `OsProbe` for unit and integration tests.
#[derive(Debug, Clone)]
pub struct MockOsProbe {
    pub platform: Platform,
    pub elevated: bool,
    pub binaries: Vec<DiscoveredBinary>,
    pub system_apps: Vec<SystemApp>,
    pub extra_owners: BTreeMap<PathBuf, String>,
}

impl MockOsProbe {
    pub fn new(platform: Platform) -> Self {
        Self {
            platform,
            elevated: false,
            binaries: Vec::new(),
            system_apps: Vec::new(),
            extra_owners: BTreeMap::new(),
        }
    }

    pub fn with_binary(mut self, bin: DiscoveredBinary) -> Self {
        self.binaries.push(bin);
        self
    }

    pub fn with_system_app(mut self, app: SystemApp) -> Self {
        self.system_apps.push(app);
        self
    }

    pub fn with_elevated(mut self, elevated: bool) -> Self {
        self.elevated = elevated;
        self
    }
}

#[async_trait]
impl OsProbe for MockOsProbe {
    async fn scan_path_ordered(&self, target_names: &[String]) -> Vec<DiscoveredBinary> {
        if target_names.is_empty() {
            return self.binaries.clone();
        }
        let lower: Vec<String> = target_names.iter().map(|s| s.to_lowercase()).collect();
        self.binaries
            .iter()
            .filter(|b| lower.contains(&b.name.to_lowercase()))
            .cloned()
            .collect()
    }

    async fn scan_system_apps(&self) -> Vec<SystemApp> {
        self.system_apps.clone()
    }

    fn is_elevated(&self) -> bool {
        self.elevated
    }

    fn platform(&self) -> Platform {
        self.platform
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_infer_path_provenance() {
        assert_eq!(
            infer_path_provenance(Path::new(r"C:\Users\dev\scoop\shims\rg.exe")),
            PathProvenanceHint::Provider("scoop".into())
        );
        assert_eq!(
            infer_path_provenance(Path::new("/home/dev/.local/share/mise/shims/node")),
            PathProvenanceHint::Provider("mise".into())
        );
        assert_eq!(
            infer_path_provenance(Path::new(r"C:\ProgramData\chocolatey\bin\rg.exe")),
            PathProvenanceHint::Provider("choco".into())
        );
        assert_eq!(
            infer_path_provenance(Path::new("/home/dev/.bun/bin/bun")),
            PathProvenanceHint::Provider("bun".into())
        );
        assert_eq!(
            infer_path_provenance(Path::new("/usr/bin/rg")),
            PathProvenanceHint::SystemOs
        );
    }
}
