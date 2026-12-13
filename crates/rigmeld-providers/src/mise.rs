use crate::common::{detect_cli_provider, run_mutating_command};
use async_trait::async_trait;
use rigmeld_provider_api::{
    Availability, CommandRequest, InstallRequest, LockGroup, OperationOutput, PackageRef, Platform,
    PrivilegeModel, Provider, ProviderCapabilities, ProviderError, ProviderResult, ProviderStatus,
    RawInstalledPackage, RuntimeContext, UninstallRequest, UpgradeRequest,
};
use serde::Deserialize;
use std::collections::BTreeMap;
use std::path::PathBuf;

#[derive(Debug, Default)]
pub struct MiseProvider;

#[derive(Debug, Deserialize)]
struct MiseToolEntry {
    version: String,
    #[serde(default)]
    install_path: Option<String>,
    #[serde(default = "default_true")]
    installed: bool,
}

fn default_true() -> bool {
    true
}

pub fn parse_mise_ls_json(json: &str) -> ProviderResult<Vec<RawInstalledPackage>> {
    let map: BTreeMap<String, Vec<MiseToolEntry>> =
        serde_json::from_str(json).map_err(|e| ProviderError::ParseError {
            provider: "mise".into(),
            message: e.to_string(),
        })?;

    let mut pkgs = Vec::new();
    for (tool_name, entries) in map {
        for entry in entries {
            if !entry.installed {
                continue;
            }
            let binary_paths = entry
                .install_path
                .map(|p| vec![PathBuf::from(p)])
                .unwrap_or_default();
            pkgs.push(RawInstalledPackage {
                provider_id: "mise".into(),
                package_id: tool_name.clone(),
                display_name: Some(tool_name.clone()),
                version: Some(entry.version),
                source: Some("mise".into()),
                binary_paths,
                system_wide: false,
            });
        }
    }
    Ok(pkgs)
}

#[async_trait]
impl Provider for MiseProvider {
    fn id(&self) -> &'static str {
        "mise"
    }

    fn capabilities(&self) -> ProviderCapabilities {
        ProviderCapabilities {
            platforms: vec![Platform::Windows, Platform::Linux, Platform::MacOs],
            privilege: PrivilegeModel::UserSpace,
            lock_group: LockGroup::ParallelSafe,
            supports_version_pinning: true,
            supports_preflight_check: true,
            supports_upgrade: true,
            supports_uninstall: true,
            supports_install_first_migration: true,
        }
    }

    async fn detect(&self, ctx: &RuntimeContext) -> ProviderResult<ProviderStatus> {
        detect_cli_provider("mise", "mise", &["--version"], ctx).await
    }

    async fn list_installed(&self, ctx: &RuntimeContext) -> ProviderResult<Vec<RawInstalledPackage>> {
        let req = CommandRequest::new("mise").args(["ls", "--json"]);
        let out = ctx.runner.run(&req).await?;
        if !out.is_success() {
            return Err(ProviderError::CommandFailed {
                command: req.display_command(),
                exit_code: out.exit_code,
                stderr: out.stderr,
            });
        }
        parse_mise_ls_json(&out.stdout)
    }

    async fn check_available(
        &self,
        pkg: &PackageRef,
        ctx: &RuntimeContext,
    ) -> ProviderResult<Availability> {
        let req = CommandRequest::new("mise").args(["latest", &pkg.package_id]);
        let out = ctx.runner.run(&req).await?;
        let latest = out.stdout.trim().to_string();
        Ok(Availability {
            available: out.is_success() && !latest.is_empty(),
            latest_version: (!latest.is_empty()).then_some(latest),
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
            None => format!("{}@latest", req.package.package_id),
        };
        let cmd = CommandRequest::new("mise").args(["use", "-g", &spec]);
        run_mutating_command("mise", cmd, req.dry_run, ctx).await
    }

    async fn upgrade(
        &self,
        req: &UpgradeRequest,
        ctx: &RuntimeContext,
    ) -> ProviderResult<OperationOutput> {
        let spec = match &req.package.version {
            Some(v) => format!("{}@{v}", req.package.package_id),
            None => req.package.package_id.clone(),
        };
        let cmd = CommandRequest::new("mise").args(["upgrade", &spec]);
        run_mutating_command("mise", cmd, req.dry_run, ctx).await
    }

    async fn uninstall(
        &self,
        req: &UninstallRequest,
        ctx: &RuntimeContext,
    ) -> ProviderResult<OperationOutput> {
        let spec = match &req.package.version {
            Some(v) => format!("{}@{v}", req.package.package_id),
            None => req.package.package_id.clone(),
        };
        let cmd = CommandRequest::new("mise").args(["uninstall", &spec]);
        run_mutating_command("mise", cmd, req.dry_run, ctx).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FIXTURE: &str = include_str!("../../../tests/fixtures/mise_ls.json");

    #[test]
    fn test_parse_mise_ls_json_fixture() {
        let pkgs = parse_mise_ls_json(FIXTURE).unwrap();
        assert_eq!(pkgs.len(), 3);
        let node = pkgs.iter().find(|p| p.package_id == "node").unwrap();
        assert_eq!(node.version.as_deref(), Some("22.11.0"));
        let py = pkgs.iter().find(|p| p.package_id == "python").unwrap();
        assert_eq!(py.version.as_deref(), Some("3.12.7"));
    }
}
