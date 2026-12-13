use crate::common::{detect_cli_provider, run_mutating_command};
use async_trait::async_trait;
use rigmeld_provider_api::{
    Availability, CommandRequest, InstallRequest, LockGroup, OperationOutput, PackageRef, Platform,
    PrivilegeModel, Provider, ProviderCapabilities, ProviderError, ProviderResult, ProviderStatus,
    RawInstalledPackage, RuntimeContext, UninstallRequest, UpgradeRequest,
};

#[derive(Debug, Default)]
pub struct PacmanProvider;

/// Parse `pacman -Q` output (`<name> <version>`).
pub fn parse_pacman_q(output: &str) -> Vec<RawInstalledPackage> {
    output
        .lines()
        .filter_map(|line| {
            let mut parts = line.split_whitespace();
            let name = parts.next()?;
            let version = parts.next().map(|v| {
                // Strip Arch pkgrel suffix (e.g. "14.1.1-1" -> "14.1.1") for cleaner version matching
                v.split('-').next().unwrap_or(v).to_string()
            });
            Some(RawInstalledPackage {
                provider_id: "pacman".into(),
                package_id: name.to_string(),
                display_name: Some(name.to_string()),
                version,
                source: Some("pacman".into()),
                binary_paths: Vec::new(),
                system_wide: true,
            })
        })
        .collect()
}

#[async_trait]
impl Provider for PacmanProvider {
    fn id(&self) -> &'static str {
        "pacman"
    }

    fn capabilities(&self) -> ProviderCapabilities {
        ProviderCapabilities {
            platforms: vec![Platform::Linux],
            privilege: PrivilegeModel::AdminRequired,
            lock_group: LockGroup::PacmanDb,
            supports_version_pinning: false,
            supports_preflight_check: true,
            supports_upgrade: true,
            supports_uninstall: true,
            supports_install_first_migration: false,
        }
    }

    async fn detect(&self, ctx: &RuntimeContext) -> ProviderResult<ProviderStatus> {
        detect_cli_provider("pacman", "pacman", &["--version"], ctx).await
    }

    async fn list_installed(&self, ctx: &RuntimeContext) -> ProviderResult<Vec<RawInstalledPackage>> {
        let req = CommandRequest::new("pacman").arg("-Q");
        let out = ctx.runner.run(&req).await?;
        if !out.is_success() {
            return Err(ProviderError::CommandFailed {
                command: req.display_command(),
                exit_code: out.exit_code,
                stderr: out.stderr,
            });
        }
        Ok(parse_pacman_q(&out.stdout))
    }

    async fn check_available(
        &self,
        pkg: &PackageRef,
        ctx: &RuntimeContext,
    ) -> ProviderResult<Availability> {
        let req = CommandRequest::new("pacman").args(["-Si", &pkg.package_id]);
        let out = ctx.runner.run(&req).await?;
        let latest = out
            .stdout
            .lines()
            .find_map(|l| l.strip_prefix("Version").and_then(|r| r.split_once(':')).map(|(_, v)| v.trim().to_string()));
        Ok(Availability {
            available: out.is_success(),
            latest_version: latest,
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
                provider: "pacman".into(),
                operation: format!("install {}", req.package.package_id),
            });
        }
        let cmd = CommandRequest::new("pacman")
            .args(["-S", "--needed", "--noconfirm", &req.package.package_id])
            .elevate(true);
        run_mutating_command("pacman", cmd, req.dry_run, ctx).await
    }

    async fn upgrade(
        &self,
        req: &UpgradeRequest,
        ctx: &RuntimeContext,
    ) -> ProviderResult<OperationOutput> {
        if !req.allow_elevation && !req.dry_run {
            return Err(ProviderError::ElevationDenied {
                provider: "pacman".into(),
                operation: format!("upgrade {}", req.package.package_id),
            });
        }
        let cmd = CommandRequest::new("pacman")
            .args(["-S", "--noconfirm", &req.package.package_id])
            .elevate(true);
        run_mutating_command("pacman", cmd, req.dry_run, ctx).await
    }

    async fn uninstall(
        &self,
        req: &UninstallRequest,
        ctx: &RuntimeContext,
    ) -> ProviderResult<OperationOutput> {
        if !req.allow_elevation && !req.dry_run {
            return Err(ProviderError::ElevationDenied {
                provider: "pacman".into(),
                operation: format!("uninstall {}", req.package.package_id),
            });
        }
        let cmd = CommandRequest::new("pacman")
            .args(["-Rns", "--noconfirm", &req.package.package_id])
            .elevate(true);
        run_mutating_command("pacman", cmd, req.dry_run, ctx).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FIXTURE: &str = include_str!("../../../tests/fixtures/pacman_q.txt");

    #[test]
    fn test_parse_pacman_q_fixture() {
        let pkgs = parse_pacman_q(FIXTURE);
        assert_eq!(pkgs.len(), 7);
        let rg = pkgs.iter().find(|p| p.package_id == "ripgrep").unwrap();
        assert_eq!(rg.version.as_deref(), Some("14.1.1"));
        let py = pkgs.iter().find(|p| p.package_id == "python").unwrap();
        assert_eq!(py.version.as_deref(), Some("3.12.7"));
    }
}
