pub mod runner;
pub mod types;

use async_trait::async_trait;
use std::sync::Arc;

pub use runner::{
    CommandOutput, CommandRequest, CommandRunner, MockCommandRunner, TokioCommandRunner,
};
pub use types::{
    Availability, InstallRequest, LockGroup, ManagerConfig, OperationOutput, PackageRef,
    Platform, PrivilegeModel, ProviderCapabilities, ProviderError, ProviderResult, ProviderStatus,
    RawInstalledPackage, RuntimeContext, UninstallRequest, UpgradeRequest,
};

/// Unified contract implemented by every package or runtime manager adapter.
///
/// Providers MUST never spawn subprocesses directly; all external commands
/// go through `ctx.runner`.
#[async_trait]
pub trait Provider: Send + Sync {
    /// Stable lowercase identifier (e.g., "scoop", "winget", "pacman", "mise").
    fn id(&self) -> &'static str;

    /// Declare static capabilities, supported platforms, privilege model, and lock group.
    fn capabilities(&self) -> ProviderCapabilities;

    /// Check if the manager itself is installed and healthy on this machine.
    async fn detect(&self, ctx: &RuntimeContext) -> ProviderResult<ProviderStatus>;

    /// Return all packages/tools currently managed by this provider.
    async fn list_installed(&self, ctx: &RuntimeContext) -> ProviderResult<Vec<RawInstalledPackage>>;

    /// Optional preflight check before destructive migrations.
    async fn check_available(
        &self,
        pkg: &PackageRef,
        ctx: &RuntimeContext,
    ) -> ProviderResult<Availability>;

    /// Install a package via this provider.
    async fn install(
        &self,
        req: &InstallRequest,
        ctx: &RuntimeContext,
    ) -> ProviderResult<OperationOutput>;

    /// Upgrade an existing package via this provider.
    async fn upgrade(
        &self,
        req: &UpgradeRequest,
        ctx: &RuntimeContext,
    ) -> ProviderResult<OperationOutput>;

    /// Uninstall a package via this provider.
    async fn uninstall(
        &self,
        req: &UninstallRequest,
        ctx: &RuntimeContext,
    ) -> ProviderResult<OperationOutput>;

    /// Optional manager-level setup (e.g., adding a scoop bucket or mise plugin).
    async fn ensure_prerequisites(
        &self,
        _cfg: &ManagerConfig,
        _ctx: &RuntimeContext,
    ) -> ProviderResult<()> {
        Ok(())
    }
}

pub type DynProvider = Arc<dyn Provider>;
