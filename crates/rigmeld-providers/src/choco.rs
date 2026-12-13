use crate::common::{detect_cli_provider, run_mutating_command};
use async_trait::async_trait;
use rigmeld_provider_api::{
    Availability, CommandRequest, InstallRequest, LockGroup, OperationOutput, PackageRef, Platform,
    PrivilegeModel, Provider, ProviderCapabilities, ProviderError, ProviderResult, ProviderStatus,
    RawInstalledPackage, RuntimeContext, UninstallRequest, UpgradeRequest,
};

#[derive(Debug, Default)]
pub struct ChocoProvider;

/// Parse `choco list -r` pipe-delimited output (`name|version`).
pub fn parse_choco_list(output: &str) -> Vec<RawInstalledPackage> {
    output
        .lines()
        .filter_map(|line| {
            let trimmed = line.trim();
            let (name, version) = trimmed.split_once('|')?;
            let name = name.trim();
            if name.is_empty() || name.eq_ignore_ascii_case("chocolatey") {
                return None;
            }
            Some(RawInstalledPackage {
                provider_id: "choco".into(),
                package_id: name.to_string(),
                display_name: Some(name.to_string()),
                version: Some(version.trim().to_string()),
                source: Some("chocolatey".into()),
                binary_paths: Vec::new(),
                system_wide: true,
            })
        })
        .collect()
}

#[async_trait]
impl Provider for ChocoProvider {
    fn id(&self) -> &'static str {
        "choco"
    }

    fn capabilities(&self) -> ProviderCapabilities {
        ProviderCapabilities {
            platforms: vec![Platform::Windows],
            privilege: PrivilegeModel::AdminRequired,
            lock_group: LockGroup::WindowsInstaller,
            supports_version_pinning: true,
            supports_preflight_check: true,
            supports_upgrade: true,
            supports_uninstall: true,
            supports_install_first_migration: false,
        }
    }

    async fn detect(&self, ctx: &RuntimeContext) -> ProviderResult<ProviderStatus> {
        detect_cli_provider("choco", "choco", &["--version"], ctx).await
    }

    async fn list_installed(&self, ctx: &RuntimeContext) -> ProviderResult<Vec<RawInstalledPackage>> {
        let req = CommandRequest::new("choco").args(["list", "-r"]);
        let out = ctx.runner.run(&req).await?;
        if !out.is_success() {
            return Err(ProviderError::CommandFailed {
                command: req.display_command(),
                exit_code: out.exit_code,
                stderr: out.stderr,
            });
        }
        Ok(parse_choco_list(&out.stdout))
    }

    async fn check_available(
        &self,
        pkg: &PackageRef,
        ctx: &RuntimeContext,
    ) -> ProviderResult<Availability> {
        let req = CommandRequest::new("choco").args(["info", &pkg.package_id, "-r"]);
        let out = ctx.runner.run(&req).await?;
        Ok(Availability {
            available: out.is_success() && !out.stdout.trim().is_empty(),
            latest_version: None,
            detail: None,
        })
    }

    async fn install(
        &self,
        req: &InstallRequest,
        ctx: &RuntimeContext,
    ) -> ProviderResult<OperationOutput> {
        if !req.allow_elevation && !req.dry_run {
            return Err(ProviderError::ElevationDenied {
                provider: "choco".into(),
                operation: format!("install {}", req.package.package_id),
            });
        }
        let mut cmd = CommandRequest::new("choco")
            .args(["install", &req.package.package_id, "-y"])
            .elevate(true);
        if let Some(ref v) = req.package.version {
            cmd = cmd.args(["--version", v]);
        }
        run_mutating_command("choco", cmd, req.dry_run, ctx).await
    }

    async fn upgrade(
        &self,
        req: &UpgradeRequest,
        ctx: &RuntimeContext,
    ) -> ProviderResult<OperationOutput> {
        if !req.allow_elevation && !req.dry_run {
            return Err(ProviderError::ElevationDenied {
                provider: "choco".into(),
                operation: format!("upgrade {}", req.package.package_id),
            });
        }
        let mut cmd = CommandRequest::new("choco")
            .args(["upgrade", &req.package.package_id, "-y"])
            .elevate(true);
        if let Some(ref v) = req.package.version {
            cmd = cmd.args(["--version", v]);
        }
        run_mutating_command("choco", cmd, req.dry_run, ctx).await
    }

    async fn uninstall(
        &self,
        req: &UninstallRequest,
        ctx: &RuntimeContext,
    ) -> ProviderResult<OperationOutput> {
        if !req.allow_elevation && !req.dry_run {
            return Err(ProviderError::ElevationDenied {
                provider: "choco".into(),
                operation: format!("uninstall {}", req.package.package_id),
            });
        }
        let cmd = CommandRequest::new("choco")
            .args(["uninstall", &req.package.package_id, "-y"])
            .elevate(true);
        run_mutating_command("choco", cmd, req.dry_run, ctx).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FIXTURE: &str = include_str!("../../../tests/fixtures/choco_list.txt");

    #[test]
    fn test_parse_choco_list_fixture() {
        let pkgs = parse_choco_list(FIXTURE);
        assert_eq!(pkgs.len(), 3);
        assert_eq!(pkgs[0].package_id, "ripgrep");
        assert_eq!(pkgs[0].version.as_deref(), Some("14.1.0"));
        assert_eq!(pkgs[2].package_id, "git");
    }
}
