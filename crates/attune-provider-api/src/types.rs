use crate::runner::CommandRunner;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;
use thiserror::Error;

pub type ProviderResult<T> = Result<T, ProviderError>;

#[derive(Debug, Error)]
pub enum ProviderError {
    #[error("command not found: {0}")]
    CommandNotFound(String),

    #[error("command `{command}` failed with exit code {exit_code}: {stderr}")]
    CommandFailed {
        command: String,
        exit_code: i32,
        stderr: String,
    },

    #[error("failed to parse output from provider `{provider}`: {message}")]
    ParseError { provider: String, message: String },

    #[error("provider `{provider}` does not support operation `{operation}`")]
    Unsupported { provider: String, operation: String },

    #[error("elevation required for `{operation}` via `{provider}`, but elevation is disabled")]
    ElevationDenied { provider: String, operation: String },

    #[error("I/O error executing `{command}`: {source}")]
    Io {
        command: String,
        #[source]
        source: std::io::Error,
    },

    #[error("{0}")]
    Other(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Platform {
    Windows,
    Linux,
    MacOs,
}

impl Platform {
    pub fn current() -> Self {
        if cfg!(target_os = "windows") {
            Platform::Windows
        } else if cfg!(target_os = "macos") {
            Platform::MacOs
        } else {
            Platform::Linux
        }
    }
}

/// Privilege model declared by a provider.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PrivilegeModel {
    /// Operates strictly in user space without admin/root.
    UserSpace,
    /// May operate in user space or require elevation depending on package/scope.
    Mixed,
    /// Requires administrator (UAC) or root (`sudo`) privileges to mutate.
    AdminRequired,
}

/// Concurrency lock group declared by a provider to prevent OS/manager lock collisions.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LockGroup {
    /// Shares the Windows Installer (MSI) mutex (`winget`, `choco`).
    WindowsInstaller,
    /// Shares Arch Linux `/var/lib/pacman/db.lck`.
    PacmanDb,
    /// Exclusive per-provider lock (e.g., `scoop`, `npm`, `bun`).
    ProviderExclusive,
    /// Safe to execute in parallel across independent tools (e.g., `mise`, `uv`).
    ParallelSafe,
}

/// Static capabilities advertised by a provider adapter.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProviderCapabilities {
    pub platforms: Vec<Platform>,
    pub privilege: PrivilegeModel,
    pub lock_group: LockGroup,
    pub supports_version_pinning: bool,
    pub supports_preflight_check: bool,
    pub supports_upgrade: bool,
    pub supports_uninstall: bool,
    /// Whether this provider can coexist on disk with other managers during Install-First migration.
    pub supports_install_first_migration: bool,
}

/// Health and availability status of a provider on the current machine.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProviderStatus {
    pub provider_id: String,
    pub available: bool,
    pub version: Option<String>,
    pub executable_path: Option<PathBuf>,
    pub notes: Vec<String>,
}

impl ProviderStatus {
    pub fn unavailable(provider_id: impl Into<String>) -> Self {
        Self {
            provider_id: provider_id.into(),
            available: false,
            version: None,
            executable_path: None,
            notes: Vec::new(),
        }
    }

    pub fn available(
        provider_id: impl Into<String>,
        version: Option<String>,
        executable_path: Option<PathBuf>,
    ) -> Self {
        Self {
            provider_id: provider_id.into(),
            available: true,
            version,
            executable_path,
            notes: Vec::new(),
        }
    }
}

/// Raw package record returned directly by a provider's inventory command.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RawInstalledPackage {
    pub provider_id: String,
    pub package_id: String,
    pub display_name: Option<String>,
    pub version: Option<String>,
    /// Optional source/bucket/repo (e.g., scoop bucket "main", winget source "winget").
    pub source: Option<String>,
    /// Optional executable paths known to belong to this package.
    pub binary_paths: Vec<PathBuf>,
    /// Whether this package was installed system-wide or user-scoped.
    pub system_wide: bool,
}

/// Reference to a package in provider-specific coordinates.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PackageRef {
    pub package_id: String,
    pub version: Option<String>,
    pub bucket_or_source: Option<String>,
}

impl PackageRef {
    pub fn new(package_id: impl Into<String>) -> Self {
        Self {
            package_id: package_id.into(),
            version: None,
            bucket_or_source: None,
        }
    }
}

/// Result of a preflight availability check.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Availability {
    pub available: bool,
    pub latest_version: Option<String>,
    pub detail: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InstallRequest {
    pub package: PackageRef,
    pub allow_elevation: bool,
    pub dry_run: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpgradeRequest {
    pub package: PackageRef,
    pub allow_elevation: bool,
    pub dry_run: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UninstallRequest {
    pub package: PackageRef,
    pub allow_elevation: bool,
    pub dry_run: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OperationOutput {
    pub provider_id: String,
    pub command: String,
    pub exit_code: i32,
    pub stdout: String,
    pub stderr: String,
    pub changed: bool,
}

/// Provider-specific configuration passed to `ensure_prerequisites`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ManagerConfig {
    pub buckets: Vec<String>,
    pub extra: BTreeMap<String, serde_json::Value>,
}

/// Runtime context injected into every provider call.
#[derive(Clone)]
pub struct RuntimeContext {
    pub runner: Arc<dyn CommandRunner>,
    pub platform: Platform,
    pub allow_elevation: bool,
    pub dry_run: bool,
}

impl std::fmt::Debug for RuntimeContext {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RuntimeContext")
            .field("platform", &self.platform)
            .field("allow_elevation", &self.allow_elevation)
            .field("dry_run", &self.dry_run)
            .finish()
    }
}

impl RuntimeContext {
    pub fn new(runner: Arc<dyn CommandRunner>) -> Self {
        Self {
            runner,
            platform: Platform::current(),
            allow_elevation: false,
            dry_run: false,
        }
    }

    pub fn with_platform(mut self, platform: Platform) -> Self {
        self.platform = platform;
        self
    }

    pub fn with_elevation(mut self, allow: bool) -> Self {
        self.allow_elevation = allow;
        self
    }

    pub fn with_dry_run(mut self, dry_run: bool) -> Self {
        self.dry_run = dry_run;
        self
    }
}
