use crate::common::{detect_cli_provider, run_mutating_command};
use async_trait::async_trait;
use rigmeld_provider_api::{
    Availability, CommandRequest, InstallRequest, LockGroup, OperationOutput, PackageRef, Platform,
    PrivilegeModel, Provider, ProviderCapabilities, ProviderError, ProviderResult, ProviderStatus,
    RawInstalledPackage, RuntimeContext, UninstallRequest, UpgradeRequest,
};

#[derive(Debug, Default)]
pub struct BunProvider;

/// Parse `bun pm ls -g` tree output (`├── pkg@1.2.3` / `└── @scope/pkg@1.2.3`).
pub fn parse_bun_pm_ls(output: &str) -> Vec<RawInstalledPackage> {
    let mut pkgs = Vec::new();
    for line in output.lines() {
        let cleaned = line
            .trim()
            .trim_start_matches(['├', '└', '─', '│', ' '])
            .trim();
        if cleaned.is_empty() || cleaned.contains("node_modules") {
            continue;
        }
        // Split on the LAST '@' to support scoped packages like `@biomejs/biome@1.9.4`.
        if let Some((name, ver)) = cleaned.rsplit_once('@')
            && !name.is_empty()
            && !ver.is_empty()
        {
            pkgs.push(RawInstalledPackage {
                provider_id: "bun".into(),
                package_id: name.to_string(),
                display_name: Some(name.to_string()),
                version: Some(ver.to_string()),
                source: Some("bun".into()),
                binary_paths: Vec::new(),
                system_wide: false,
            });
        }
    }
    pkgs
}

#[async_trait]
impl Provider for BunProvider {
    fn id(&self) -> &'static str {
        "bun"
    }

    fn capabilities(&self) -> ProviderCapabilities {
        ProviderCapabilities {
            platforms: vec![Platform::Windows, Platform::Linux, Platform::MacOs],
            privilege: PrivilegeModel::UserSpace,
            lock_group: LockGroup::ProviderExclusive,
            supports_version_pinning: true,
            supports_preflight_check: false,
            supports_upgrade: true,
            supports_uninstall: true,
            supports_install_first_migration: true,
        }
    }

    async fn detect(&self, ctx: &RuntimeContext) -> ProviderResult<ProviderStatus> {
        detect_cli_provider("bun", "bun", &["--version"], ctx).await
    }

    async fn list_installed(&self, ctx: &RuntimeContext) -> ProviderResult<Vec<RawInstalledPackage>> {
        let req = CommandRequest::new("bun").args(["pm", "ls", "-g"]);
        let out = ctx.runner.run(&req).await?;
        if !out.is_success() {
            if out.stderr.contains("No package.json was found") {
                return Ok(Vec::new());
            }
            return Err(ProviderError::CommandFailed {
                command: req.display_command(),
                exit_code: out.exit_code,
                stderr: out.stderr,
            });
        }
        Ok(parse_bun_pm_ls(&out.stdout))
    }

    async fn check_available(
        &self,
        _pkg: &PackageRef,
        _ctx: &RuntimeContext,
    ) -> ProviderResult<Availability> {
        Ok(Availability {
            available: true,
            latest_version: None,
            detail: None,
        })
    }

    async fn install(
        &self,
        req: &InstallRequest,
        ctx: &RuntimeContext,
    ) -> ProviderResult<OperationOutput> {
        let spec = match &req.package.version {
            Some(v) => format!("{}@{v}", req.package.package_id),
            None => req.package.package_id.clone(),
        };
        let cmd = CommandRequest::new("bun").args(["add", "-g", &spec]);
        run_mutating_command("bun", cmd, req.dry_run, ctx).await
    }

    async fn upgrade(
        &self,
        req: &UpgradeRequest,
        ctx: &RuntimeContext,
    ) -> ProviderResult<OperationOutput> {
        let cmd = CommandRequest::new("bun").args(["update", "-g", &req.package.package_id]);
        run_mutating_command("bun", cmd, req.dry_run, ctx).await
    }

    async fn uninstall(
        &self,
        req: &UninstallRequest,
        ctx: &RuntimeContext,
    ) -> ProviderResult<OperationOutput> {
        let cmd = CommandRequest::new("bun").args(["remove", "-g", &req.package.package_id]);
        run_mutating_command("bun", cmd, req.dry_run, ctx).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FIXTURE: &str = include_str!("../../../tests/fixtures/bun_pm_ls_g.txt");

    #[test]
    fn test_parse_bun_pm_ls_fixture() {
        let pkgs = parse_bun_pm_ls(FIXTURE);
        assert_eq!(pkgs.len(), 2);
        assert_eq!(pkgs[0].package_id, "typescript");
        assert_eq!(pkgs[0].version.as_deref(), Some("5.7.2"));
        assert_eq!(pkgs[1].package_id, "biome");
        assert_eq!(pkgs[1].version.as_deref(), Some("1.9.4"));
    }
}
