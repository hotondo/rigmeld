use crate::common::{detect_cli_provider, run_mutating_command};
use async_trait::async_trait;
use rigmeld_provider_api::{
    Availability, CommandRequest, InstallRequest, LockGroup, OperationOutput, PackageRef, Platform,
    PrivilegeModel, Provider, ProviderCapabilities, ProviderError, ProviderResult, ProviderStatus,
    RawInstalledPackage, RuntimeContext, UninstallRequest, UpgradeRequest,
};
use serde::Deserialize;
use std::collections::BTreeMap;

#[derive(Debug, Default)]
pub struct NpmProvider;

#[derive(Debug, Deserialize)]
struct NpmLsOutput {
    #[serde(default)]
    dependencies: BTreeMap<String, NpmDep>,
}

#[derive(Debug, Deserialize)]
struct NpmDep {
    version: Option<String>,
}

pub fn parse_npm_ls_json(json: &str) -> ProviderResult<Vec<RawInstalledPackage>> {
    let parsed: NpmLsOutput =
        serde_json::from_str(json).map_err(|e| ProviderError::ParseError {
            provider: "npm".into(),
            message: e.to_string(),
        })?;

    Ok(parsed
        .dependencies
        .into_iter()
        .map(|(name, dep)| RawInstalledPackage {
            provider_id: "npm".into(),
            package_id: name.clone(),
            display_name: Some(name),
            version: dep.version,
            source: Some("npm".into()),
            binary_paths: Vec::new(),
            system_wide: false,
        })
        .collect())
}

#[async_trait]
impl Provider for NpmProvider {
    fn id(&self) -> &'static str {
        "npm"
    }

    fn capabilities(&self) -> ProviderCapabilities {
        ProviderCapabilities {
            platforms: vec![Platform::Windows, Platform::Linux, Platform::MacOs],
            privilege: PrivilegeModel::UserSpace,
            lock_group: LockGroup::ProviderExclusive,
            supports_version_pinning: true,
            supports_preflight_check: true,
            supports_upgrade: true,
            supports_uninstall: true,
            supports_install_first_migration: true,
        }
    }

    async fn detect(&self, ctx: &RuntimeContext) -> ProviderResult<ProviderStatus> {
        detect_cli_provider("npm", "npm", &["--version"], ctx).await
    }

    async fn list_installed(&self, ctx: &RuntimeContext) -> ProviderResult<Vec<RawInstalledPackage>> {
        let req = CommandRequest::new("npm").args(["ls", "-g", "--json", "--depth=0"]);
        let out = ctx.runner.run(&req).await?;
        // npm ls may return exit code 1 for peer dep warnings even with valid JSON stdout
        if out.stdout.trim().is_empty() && !out.is_success() {
            return Err(ProviderError::CommandFailed {
                command: req.display_command(),
                exit_code: out.exit_code,
                stderr: out.stderr,
            });
        }
        parse_npm_ls_json(&out.stdout)
    }

    async fn check_available(
        &self,
        pkg: &PackageRef,
        ctx: &RuntimeContext,
    ) -> ProviderResult<Availability> {
        let req = CommandRequest::new("npm").args(["view", &pkg.package_id, "version"]);
        let out = ctx.runner.run(&req).await?;
        let ver = out.stdout.trim().to_string();
        Ok(Availability {
            available: out.is_success() && !ver.is_empty(),
            latest_version: (!ver.is_empty()).then_some(ver),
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
        let cmd = CommandRequest::new("npm").args(["install", "-g", &spec]);
        run_mutating_command("npm", cmd, req.dry_run, ctx).await
    }

    async fn upgrade(
        &self,
        req: &UpgradeRequest,
        ctx: &RuntimeContext,
    ) -> ProviderResult<OperationOutput> {
        let cmd = CommandRequest::new("npm").args(["update", "-g", &req.package.package_id]);
        run_mutating_command("npm", cmd, req.dry_run, ctx).await
    }

    async fn uninstall(
        &self,
        req: &UninstallRequest,
        ctx: &RuntimeContext,
    ) -> ProviderResult<OperationOutput> {
        let cmd = CommandRequest::new("npm").args(["uninstall", "-g", &req.package.package_id]);
        run_mutating_command("npm", cmd, req.dry_run, ctx).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FIXTURE: &str = include_str!("../../../tests/fixtures/npm_ls_g.json");

    #[test]
    fn test_parse_npm_ls_json_fixture() {
        let pkgs = parse_npm_ls_json(FIXTURE).unwrap();
        assert_eq!(pkgs.len(), 2);
        let ts = pkgs.iter().find(|p| p.package_id == "typescript").unwrap();
        assert_eq!(ts.version.as_deref(), Some("5.7.2"));
    }
}
