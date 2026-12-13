use crate::common::{detect_cli_provider, run_mutating_command};
use async_trait::async_trait;
use rigmeld_provider_api::{
    Availability, CommandRequest, InstallRequest, LockGroup, OperationOutput, PackageRef, Platform,
    PrivilegeModel, Provider, ProviderCapabilities, ProviderError, ProviderResult, ProviderStatus,
    RawInstalledPackage, RuntimeContext, UninstallRequest, UpgradeRequest,
};

#[derive(Debug, Default)]
pub struct WingetProvider;

/// Parse `winget list` tabular output by locating the `----` separator line and column header offsets.
pub fn parse_winget_list(output: &str) -> Vec<RawInstalledPackage> {
    let lines: Vec<&str> = output.lines().collect();
    let Some(sep_idx) = lines
        .iter()
        .position(|l| l.trim().len() >= 10 && l.trim().chars().all(|c| c == '-'))
    else {
        return Vec::new();
    };
    if sep_idx == 0 {
        return Vec::new();
    }

    let header = lines[sep_idx - 1];
    let id_col = header.find("Id").unwrap_or(34);
    let ver_col = header.find("Version").unwrap_or(60);
    let avail_col = header.find("Available");
    let src_col = header.find("Source");

    let mut pkgs = Vec::new();
    for line in &lines[sep_idx + 1..] {
        if line.trim().is_empty() || line.len() <= id_col {
            continue;
        }
        let slice = |start: usize, end: Option<usize>| -> String {
            if start >= line.len() {
                return String::new();
            }
            let e = end.unwrap_or(line.len()).min(line.len());
            if e <= start {
                return String::new();
            }
            line[start..e].trim().to_string()
        };

        let display_name = slice(0, Some(id_col));
        let package_id = slice(id_col, Some(ver_col));
        let ver_end = avail_col.or(src_col);
        let version = slice(ver_col, ver_end);
        let source = src_col.map(|sc| slice(sc, None)).filter(|s| !s.is_empty());

        if package_id.is_empty() {
            continue;
        }

        pkgs.push(RawInstalledPackage {
            provider_id: "winget".into(),
            package_id,
            display_name: (!display_name.is_empty()).then_some(display_name),
            version: (!version.is_empty()).then_some(version),
            source,
            binary_paths: Vec::new(),
            system_wide: true,
        });
    }

    pkgs
}

#[async_trait]
impl Provider for WingetProvider {
    fn id(&self) -> &'static str {
        "winget"
    }

    fn capabilities(&self) -> ProviderCapabilities {
        ProviderCapabilities {
            platforms: vec![Platform::Windows],
            privilege: PrivilegeModel::Mixed,
            lock_group: LockGroup::WindowsInstaller,
            supports_version_pinning: true,
            supports_preflight_check: true,
            supports_upgrade: true,
            supports_uninstall: true,
            supports_install_first_migration: false,
        }
    }

    async fn detect(&self, ctx: &RuntimeContext) -> ProviderResult<ProviderStatus> {
        detect_cli_provider("winget", "winget", &["--version"], ctx).await
    }

    async fn list_installed(&self, ctx: &RuntimeContext) -> ProviderResult<Vec<RawInstalledPackage>> {
        let req = CommandRequest::new("winget").args([
            "list",
            "--accept-source-agreements",
            "--disable-interactivity",
        ]);
        let out = ctx.runner.run(&req).await?;
        if !out.is_success() {
            return Err(ProviderError::CommandFailed {
                command: req.display_command(),
                exit_code: out.exit_code,
                stderr: out.stderr,
            });
        }
        Ok(parse_winget_list(&out.stdout))
    }

    async fn check_available(
        &self,
        pkg: &PackageRef,
        ctx: &RuntimeContext,
    ) -> ProviderResult<Availability> {
        let req = CommandRequest::new("winget").args([
            "show",
            "--id",
            &pkg.package_id,
            "-e",
            "--accept-source-agreements",
        ]);
        let out = ctx.runner.run(&req).await?;
        Ok(Availability {
            available: out.is_success(),
            latest_version: out
                .stdout
                .lines()
                .find_map(|l| l.trim().strip_prefix("Version:").map(|v| v.trim().to_string())),
            detail: None,
        })
    }

    async fn install(
        &self,
        req: &InstallRequest,
        ctx: &RuntimeContext,
    ) -> ProviderResult<OperationOutput> {
        let mut cmd = CommandRequest::new("winget").args([
            "install",
            "--id",
            &req.package.package_id,
            "-e",
            "--accept-package-agreements",
            "--accept-source-agreements",
            "--disable-interactivity",
        ]);
        if !req.allow_elevation {
            cmd = cmd.args(["--scope", "user"]);
        }
        if let Some(ref v) = req.package.version {
            cmd = cmd.args(["--version", v]);
        }
        run_mutating_command("winget", cmd, req.dry_run, ctx).await
    }

    async fn upgrade(
        &self,
        req: &UpgradeRequest,
        ctx: &RuntimeContext,
    ) -> ProviderResult<OperationOutput> {
        let mut cmd = CommandRequest::new("winget").args([
            "upgrade",
            "--id",
            &req.package.package_id,
            "-e",
            "--accept-package-agreements",
            "--accept-source-agreements",
            "--disable-interactivity",
        ]);
        if let Some(ref v) = req.package.version {
            cmd = cmd.args(["--version", v]);
        }
        run_mutating_command("winget", cmd, req.dry_run, ctx).await
    }

    async fn uninstall(
        &self,
        req: &UninstallRequest,
        ctx: &RuntimeContext,
    ) -> ProviderResult<OperationOutput> {
        let cmd = CommandRequest::new("winget").args([
            "uninstall",
            "--id",
            &req.package.package_id,
            "-e",
            "--disable-interactivity",
        ]);
        run_mutating_command("winget", cmd, req.dry_run, ctx).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FIXTURE: &str = include_str!("../../../tests/fixtures/winget_list.txt");

    #[test]
    fn test_parse_winget_list_fixture() {
        let pkgs = parse_winget_list(FIXTURE);
        assert_eq!(pkgs.len(), 4);
        assert_eq!(pkgs[0].package_id, "Git.Git");
        assert_eq!(pkgs[0].version.as_deref(), Some("2.47.1"));
        assert_eq!(pkgs[1].package_id, "BurntSushi.ripgrep.MSVC");
        assert_eq!(pkgs[1].version.as_deref(), Some("14.1.1"));
        assert_eq!(pkgs[3].package_id, "Docker.DockerDesktop");
    }
}
