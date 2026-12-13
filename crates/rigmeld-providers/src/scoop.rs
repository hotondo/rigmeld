use crate::common::{detect_cli_provider, run_mutating_command};
use async_trait::async_trait;
use rigmeld_provider_api::{
    Availability, CommandRequest, InstallRequest, LockGroup, ManagerConfig, OperationOutput,
    PackageRef, Platform, PrivilegeModel, Provider, ProviderCapabilities, ProviderError,
    ProviderResult, ProviderStatus, RawInstalledPackage, RuntimeContext, UninstallRequest,
    UpgradeRequest,
};
use serde::Deserialize;

#[derive(Debug, Default)]
pub struct ScoopProvider;

#[derive(Debug, Deserialize)]
struct ScoopExport {
    #[serde(default)]
    apps: Vec<ScoopApp>,
    #[serde(default)]
    buckets: Vec<ScoopBucket>,
}

#[derive(Debug, Deserialize)]
struct ScoopApp {
    #[serde(rename = "Name")]
    name: String,
    #[serde(rename = "Version")]
    version: Option<String>,
    #[serde(rename = "Source")]
    source: Option<String>,
}

#[derive(Debug, Deserialize)]
struct ScoopBucket {
    #[serde(rename = "Name")]
    name: String,
}

pub fn parse_scoop_export(json: &str) -> ProviderResult<Vec<RawInstalledPackage>> {
    let parsed: ScoopExport =
        serde_json::from_str(json).map_err(|e| ProviderError::ParseError {
            provider: "scoop".into(),
            message: e.to_string(),
        })?;

    Ok(parsed
        .apps
        .into_iter()
        .map(|app| RawInstalledPackage {
            provider_id: "scoop".into(),
            package_id: app.name.clone(),
            display_name: Some(app.name),
            version: app.version,
            source: app.source,
            binary_paths: Vec::new(),
            system_wide: false,
        })
        .collect())
}

#[async_trait]
impl Provider for ScoopProvider {
    fn id(&self) -> &'static str {
        "scoop"
    }

    fn capabilities(&self) -> ProviderCapabilities {
        ProviderCapabilities {
            platforms: vec![Platform::Windows],
            privilege: PrivilegeModel::UserSpace,
            lock_group: LockGroup::ProviderExclusive,
            supports_version_pinning: false,
            supports_preflight_check: true,
            supports_upgrade: true,
            supports_uninstall: true,
            supports_install_first_migration: true,
        }
    }

    async fn detect(&self, ctx: &RuntimeContext) -> ProviderResult<ProviderStatus> {
        detect_cli_provider("scoop", "scoop", &["--version"], ctx).await
    }

    async fn list_installed(&self, ctx: &RuntimeContext) -> ProviderResult<Vec<RawInstalledPackage>> {
        let req = CommandRequest::new("scoop").arg("export");
        let out = ctx.runner.run(&req).await?;
        if !out.is_success() {
            return Err(ProviderError::CommandFailed {
                command: req.display_command(),
                exit_code: out.exit_code,
                stderr: out.stderr,
            });
        }
        parse_scoop_export(&out.stdout)
    }

    async fn check_available(
        &self,
        pkg: &PackageRef,
        ctx: &RuntimeContext,
    ) -> ProviderResult<Availability> {
        let req = CommandRequest::new("scoop").args(["info", &pkg.package_id]);
        let out = ctx.runner.run(&req).await?;
        let available = out.is_success() && !out.stdout.to_lowercase().contains("could not find");
        Ok(Availability {
            available,
            latest_version: None,
            detail: Some(out.stdout.lines().take(3).collect::<Vec<_>>().join(" | ")),
        })
    }

    async fn install(
        &self,
        req: &InstallRequest,
        ctx: &RuntimeContext,
    ) -> ProviderResult<OperationOutput> {
        let target = match &req.package.bucket_or_source {
            Some(bucket) => format!("{bucket}/{}", req.package.package_id),
            None => req.package.package_id.clone(),
        };
        let cmd = CommandRequest::new("scoop").args(["install", &target]);
        run_mutating_command("scoop", cmd, req.dry_run, ctx).await
    }

    async fn upgrade(
        &self,
        req: &UpgradeRequest,
        ctx: &RuntimeContext,
    ) -> ProviderResult<OperationOutput> {
        let cmd = CommandRequest::new("scoop").args(["update", &req.package.package_id]);
        run_mutating_command("scoop", cmd, req.dry_run, ctx).await
    }

    async fn uninstall(
        &self,
        req: &UninstallRequest,
        ctx: &RuntimeContext,
    ) -> ProviderResult<OperationOutput> {
        let cmd = CommandRequest::new("scoop").args(["uninstall", &req.package.package_id]);
        run_mutating_command("scoop", cmd, req.dry_run, ctx).await
    }

    async fn ensure_prerequisites(
        &self,
        cfg: &ManagerConfig,
        ctx: &RuntimeContext,
    ) -> ProviderResult<()> {
        if cfg.buckets.is_empty() {
            return Ok(());
        }
        let export_out = ctx
            .runner
            .run(&CommandRequest::new("scoop").arg("export"))
            .await?;
        let existing: Vec<String> = serde_json::from_str::<ScoopExport>(&export_out.stdout)
            .map(|e| e.buckets.into_iter().map(|b| b.name.to_lowercase()).collect())
            .unwrap_or_default();

        for bucket in &cfg.buckets {
            if !existing.contains(&bucket.to_lowercase()) {
                let cmd = CommandRequest::new("scoop").args(["bucket", "add", bucket]);
                run_mutating_command("scoop", cmd, ctx.dry_run, ctx).await?;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rigmeld_provider_api::{CommandOutput, MockCommandRunner};

    const FIXTURE: &str = include_str!("../../../tests/fixtures/scoop_export.json");

    #[test]
    fn test_parse_scoop_export_fixture() {
        let pkgs = parse_scoop_export(FIXTURE).unwrap();
        assert_eq!(pkgs.len(), 3);
        assert_eq!(pkgs[0].package_id, "ripgrep");
        assert_eq!(pkgs[0].version.as_deref(), Some("14.1.1"));
        assert_eq!(pkgs[0].source.as_deref(), Some("main"));
    }

    #[tokio::test]
    async fn test_scoop_list_and_install() {
        let runner = MockCommandRunner::new();
        runner
            .with_binary("scoop", r"C:\Users\dev\scoop\shims\scoop.cmd")
            .stub_exact("scoop", vec!["export"], CommandOutput::success(FIXTURE))
            .stub_exact(
                "scoop",
                vec!["install", "ripgrep"],
                CommandOutput::success("Installing 'ripgrep' (14.1.1)"),
            );

        let ctx = RuntimeContext::new(runner.clone()).with_platform(Platform::Windows);
        let provider = ScoopProvider;

        let installed = provider.list_installed(&ctx).await.unwrap();
        assert_eq!(installed.len(), 3);

        let out = provider
            .install(
                &InstallRequest {
                    package: PackageRef::new("ripgrep"),
                    allow_elevation: false,
                    dry_run: false,
                },
                &ctx,
            )
            .await
            .unwrap();
        assert!(out.changed);
    }
}
