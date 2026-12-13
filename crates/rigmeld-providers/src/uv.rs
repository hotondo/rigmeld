use crate::common::{detect_cli_provider, run_mutating_command};
use async_trait::async_trait;
use rigmeld_provider_api::{
    Availability, CommandRequest, InstallRequest, LockGroup, OperationOutput, PackageRef, Platform,
    PrivilegeModel, Provider, ProviderCapabilities, ProviderError, ProviderResult, ProviderStatus,
    RawInstalledPackage, RuntimeContext, UninstallRequest, UpgradeRequest,
};

#[derive(Debug, Default)]
pub struct UvProvider;

/// Parse `uv tool list` output:
/// ```text
/// ruff v0.8.2
/// - ruff
/// httpie v3.2.4
/// - http
/// - https
/// ```
pub fn parse_uv_tool_list(output: &str) -> Vec<RawInstalledPackage> {
    let mut pkgs = Vec::new();
    for line in output.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty()
            || trimmed.starts_with('-')
            || trimmed.starts_with("No tools installed")
        {
            continue;
        }
        let mut parts = trimmed.split_whitespace();
        let Some(name) = parts.next() else { continue };
        let version = parts
            .next()
            .map(|v| v.trim_start_matches('v').to_string());
        pkgs.push(RawInstalledPackage {
            provider_id: "uv".into(),
            package_id: name.to_string(),
            display_name: Some(name.to_string()),
            version,
            source: Some("uv".into()),
            binary_paths: Vec::new(),
            system_wide: false,
        });
    }
    pkgs
}

#[async_trait]
impl Provider for UvProvider {
    fn id(&self) -> &'static str {
        "uv"
    }

    fn capabilities(&self) -> ProviderCapabilities {
        ProviderCapabilities {
            platforms: vec![Platform::Windows, Platform::Linux, Platform::MacOs],
            privilege: PrivilegeModel::UserSpace,
            lock_group: LockGroup::ParallelSafe,
            supports_version_pinning: true,
            supports_preflight_check: false,
            supports_upgrade: true,
            supports_uninstall: true,
            supports_install_first_migration: true,
        }
    }

    async fn detect(&self, ctx: &RuntimeContext) -> ProviderResult<ProviderStatus> {
        detect_cli_provider("uv", "uv", &["--version"], ctx).await
    }

    async fn list_installed(&self, ctx: &RuntimeContext) -> ProviderResult<Vec<RawInstalledPackage>> {
        let req = CommandRequest::new("uv").args(["tool", "list"]);
        let out = ctx.runner.run(&req).await?;
        if !out.is_success() {
            return Err(ProviderError::CommandFailed {
                command: req.display_command(),
                exit_code: out.exit_code,
                stderr: out.stderr,
            });
        }
        Ok(parse_uv_tool_list(&out.stdout))
    }

    async fn check_available(
        &self,
        _pkg: &PackageRef,
        _ctx: &RuntimeContext,
    ) -> ProviderResult<Availability> {
        Ok(Availability {
            available: true,
            latest_version: None,
            detail: Some("uv resolves PyPI packages at install time".into()),
        })
    }

    async fn install(
        &self,
        req: &InstallRequest,
        ctx: &RuntimeContext,
    ) -> ProviderResult<OperationOutput> {
        let spec = match &req.package.version {
            Some(v) => format!("{}=={v}", req.package.package_id),
            None => req.package.package_id.clone(),
        };
        let cmd = CommandRequest::new("uv").args(["tool", "install", &spec]);
        run_mutating_command("uv", cmd, req.dry_run, ctx).await
    }

    async fn upgrade(
        &self,
        req: &UpgradeRequest,
        ctx: &RuntimeContext,
    ) -> ProviderResult<OperationOutput> {
        let cmd = CommandRequest::new("uv").args(["tool", "upgrade", &req.package.package_id]);
        run_mutating_command("uv", cmd, req.dry_run, ctx).await
    }

    async fn uninstall(
        &self,
        req: &UninstallRequest,
        ctx: &RuntimeContext,
    ) -> ProviderResult<OperationOutput> {
        let cmd = CommandRequest::new("uv").args(["tool", "uninstall", &req.package.package_id]);
        run_mutating_command("uv", cmd, req.dry_run, ctx).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FIXTURE: &str = include_str!("../../../tests/fixtures/uv_tool_list.txt");

    #[test]
    fn test_parse_uv_tool_list_fixture() {
        let pkgs = parse_uv_tool_list(FIXTURE);
        assert_eq!(pkgs.len(), 2);
        assert_eq!(pkgs[0].package_id, "ruff");
        assert_eq!(pkgs[0].version.as_deref(), Some("0.8.2"));
        assert_eq!(pkgs[1].package_id, "httpie");
        assert_eq!(pkgs[1].version.as_deref(), Some("3.2.4"));
    }
}
