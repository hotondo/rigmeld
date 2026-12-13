use crate::catalog::ToolCatalog;
use crate::model::{
    MachineSnapshot, ManagementOrigin, ObservedItem, PathShadow, PrivilegeScope, SCHEMA_VERSION,
};
use rigmeld_platform::{DiscoveredBinary, OsProbe, PathProvenanceHint};
use rigmeld_provider_api::{DynProvider, ProviderStatus, RawInstalledPackage, RuntimeContext};
use chrono::Utc;
use std::collections::{BTreeMap, HashSet};
use std::sync::Arc;
use tokio::task::JoinSet;

/// Concurrent, strictly read-only Discovery & Provenance Engine.
pub struct DiscoveryEngine {
    providers: Vec<DynProvider>,
    os_probe: Arc<dyn OsProbe>,
}

impl DiscoveryEngine {
    pub fn new(providers: Vec<DynProvider>, os_probe: Arc<dyn OsProbe>) -> Self {
        Self {
            providers,
            os_probe,
        }
    }

    /// Inspect the live machine concurrently across all providers and OS probes,
    /// returning an immutable, canonicalized `MachineSnapshot`.
    pub async fn discover(
        &self,
        catalog: &ToolCatalog,
        ctx: &RuntimeContext,
        extra_binary_probes: &[String],
    ) -> MachineSnapshot {
        let mut target_binaries = catalog.all_known_binaries();
        for b in extra_binary_probes {
            if !target_binaries.contains(b) {
                target_binaries.push(b.clone());
            }
        }

        // Launch provider detection + inventory queries concurrently with OS probes.
        let mut set = JoinSet::new();
        for provider in &self.providers {
            let p = Arc::clone(provider);
            let c = ctx.clone();
            set.spawn(async move {
                let status = match p.detect(&c).await {
                    Ok(s) => s,
                    Err(e) => {
                        let mut s = ProviderStatus::unavailable(p.id());
                        s.notes.push(format!("detect error: {e}"));
                        s
                    }
                };
                let packages = if status.available {
                    match p.list_installed(&c).await {
                        Ok(pkgs) => pkgs,
                        Err(e) => {
                            tracing::warn!(provider = p.id(), error = %e, "list_installed failed");
                            Vec::new()
                        }
                    }
                } else {
                    Vec::new()
                };
                (status, packages)
            });
        }

        let (path_binaries, system_apps) = tokio::join!(
            self.os_probe.scan_path_ordered(&target_binaries),
            self.os_probe.scan_system_apps()
        );

        let mut provider_statuses = Vec::new();
        let mut raw_packages: Vec<RawInstalledPackage> = Vec::new();
        while let Some(res) = set.join_next().await {
            if let Ok((status, pkgs)) = res {
                provider_statuses.push(status);
                raw_packages.extend(pkgs);
            }
        }
        provider_statuses.sort_by(|a, b| a.provider_id.cmp(&b.provider_id));

        // 1. Canonicalize provider packages into ObservedItems.
        let mut items: Vec<ObservedItem> = raw_packages
            .into_iter()
            .map(|pkg| {
                let canonical_id =
                    catalog.reverse_resolve_package(&pkg.provider_id, &pkg.package_id);
                let install_scope = if pkg.system_wide {
                    PrivilegeScope::System
                } else {
                    PrivilegeScope::User
                };
                ObservedItem {
                    canonical_id,
                    raw_name: pkg.display_name.unwrap_or_else(|| pkg.package_id.clone()),
                    installed_version: pkg.version,
                    origin: ManagementOrigin::Provider {
                        provider_id: pkg.provider_id,
                        package_id: pkg.package_id,
                    },
                    binary_paths: pkg.binary_paths,
                    is_active_on_path: false,
                    install_scope,
                }
            })
            .collect();

        // 2. Correlate PATH binaries with ObservedItems & detect manual/unmanaged binaries.
        // Group by (canonical_id, binary_name) so e.g. `cargo` is only compared against `cargo`, not `rustc`.
        let mut path_shadows = Vec::new();
        let mut bins_by_key: BTreeMap<(String, String), Vec<&DiscoveredBinary>> = BTreeMap::new();

        for bin in &path_binaries {
            if let Some(cid) = catalog.reverse_resolve_binary(&bin.name) {
                bins_by_key
                    .entry((cid, bin.name.to_lowercase()))
                    .or_default()
                    .push(bin);
            }
        }

        for ((cid, _bin_name), mut bins) in bins_by_key {
            bins.sort_by_key(|b| b.path_order);

            // Track which origins appear in PATH order for shadow detection.
            let mut ordered_origins: Vec<(ManagementOrigin, &DiscoveredBinary)> = Vec::new();

            for (idx, bin) in bins.iter().enumerate() {
                let is_winner = idx == 0;
                let matched_origin = match &bin.provenance_hint {
                    PathProvenanceHint::Provider(prov_id) => {
                        // Attach path to the matching ObservedItem if present.
                        if let Some(item) = items.iter_mut().find(|it| {
                            it.canonical_id.as_deref() == Some(cid.as_str())
                                && it.origin.provider_id() == Some(prov_id.as_str())
                        }) {
                            if !item.binary_paths.contains(&bin.path) {
                                item.binary_paths.push(bin.path.clone());
                            }
                            if is_winner {
                                item.is_active_on_path = true;
                            }
                            item.origin.clone()
                        } else {
                            ManagementOrigin::Provider {
                                provider_id: prov_id.clone(),
                                package_id: bin
                                    .os_package_owner
                                    .clone()
                                    .unwrap_or_else(|| cid.clone()),
                            }
                        }
                    }
                    PathProvenanceHint::SystemOs | PathProvenanceHint::ManualOrUnknown => {
                        // Check if an existing provider item (like uv in ~/.local/bin) owns this canonical_id
                        let uv_match = bin
                            .path
                            .to_string_lossy()
                            .replace('\\', "/")
                            .contains("/.local/bin/")
                            && items.iter().any(|it| {
                                it.canonical_id.as_deref() == Some(cid.as_str())
                                    && it.origin.provider_id() == Some("uv")
                            });

                        if uv_match {
                            let item = items
                                .iter_mut()
                                .find(|it| {
                                    it.canonical_id.as_deref() == Some(cid.as_str())
                                        && it.origin.provider_id() == Some("uv")
                                })
                                .unwrap();
                            if !item.binary_paths.contains(&bin.path) {
                                item.binary_paths.push(bin.path.clone());
                            }
                            if is_winner {
                                item.is_active_on_path = true;
                            }
                            item.origin.clone()
                        } else {
                            // Unmanaged / manual binary on PATH
                            let origin = ManagementOrigin::Manual {
                                path: bin.path.clone(),
                            };
                            items.push(ObservedItem {
                                canonical_id: Some(cid.clone()),
                                raw_name: bin.name.clone(),
                                installed_version: None,
                                origin: origin.clone(),
                                binary_paths: vec![bin.path.clone()],
                                is_active_on_path: is_winner,
                                install_scope: if matches!(
                                    bin.provenance_hint,
                                    PathProvenanceHint::SystemOs
                                ) {
                                    PrivilegeScope::System
                                } else {
                                    PrivilegeScope::User
                                },
                            });
                            origin
                        }
                    }
                };

                ordered_origins.push((matched_origin, bin));
            }

            // Detect PATH shadowing: winning origin differs from another discovered origin.
            if let Some((win_origin, win_bin)) = ordered_origins.first() {
                for (other_origin, other_bin) in ordered_origins.iter().skip(1) {
                    if win_origin != other_origin {
                        path_shadows.push(PathShadow {
                            canonical_id: cid.clone(),
                            binary_name: win_bin.name.clone(),
                            winning_path: win_bin.path.clone(),
                            winning_origin: win_origin.clone(),
                            shadowed_path: other_bin.path.clone(),
                            shadowed_origin: other_origin.clone(),
                        });
                    }
                }
            }
        }

        // 3. Correlate Windows Uninstall Registry / SystemApp entries not already owned by a provider.
        let owned_canonicals: HashSet<String> = items
            .iter()
            .filter_map(|i| i.canonical_id.clone())
            .collect();

        for app in &system_apps {
            if let Some(cid) = catalog.reverse_resolve_display_name(&app.display_name)
                && !owned_canonicals.contains(&cid) {
                    items.push(ObservedItem {
                        canonical_id: Some(cid),
                        raw_name: app.display_name.clone(),
                        installed_version: app.version.clone(),
                        origin: ManagementOrigin::SystemEnterprise {
                            display_name: app.display_name.clone(),
                        },
                        binary_paths: app.install_location.iter().cloned().collect(),
                        is_active_on_path: false,
                        install_scope: if app.system_wide {
                            PrivilegeScope::System
                        } else {
                            PrivilegeScope::User
                        },
                    });
                }
        }

        MachineSnapshot {
            schema_version: SCHEMA_VERSION,
            captured_at: Utc::now(),
            platform: self.os_probe.platform(),
            is_elevated: self.os_probe.is_elevated(),
            providers: provider_statuses,
            items,
            path_binaries,
            system_apps,
            path_shadows,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rigmeld_platform::MockOsProbe;
    use rigmeld_provider_api::{
        Availability, CommandOutput, InstallRequest, LockGroup, MockCommandRunner, OperationOutput,
        PackageRef, Platform, PrivilegeModel, Provider, ProviderCapabilities, ProviderResult,
        UninstallRequest, UpgradeRequest,
    };
    use async_trait::async_trait;
    use std::path::PathBuf;

    struct StubProvider {
        id: &'static str,
        pkgs: Vec<RawInstalledPackage>,
    }

    #[async_trait]
    impl Provider for StubProvider {
        fn id(&self) -> &'static str {
            self.id
        }
        fn capabilities(&self) -> ProviderCapabilities {
            ProviderCapabilities {
                platforms: vec![Platform::Windows],
                privilege: PrivilegeModel::UserSpace,
                lock_group: LockGroup::ProviderExclusive,
                supports_version_pinning: false,
                supports_preflight_check: false,
                supports_upgrade: false,
                supports_uninstall: false,
                supports_install_first_migration: true,
            }
        }
        async fn detect(&self, _ctx: &RuntimeContext) -> ProviderResult<ProviderStatus> {
            Ok(ProviderStatus::available(self.id, Some("1.0".into()), None))
        }
        async fn list_installed(&self, _ctx: &RuntimeContext) -> ProviderResult<Vec<RawInstalledPackage>> {
            Ok(self.pkgs.clone())
        }
        async fn check_available(&self, _: &PackageRef, _: &RuntimeContext) -> ProviderResult<Availability> {
            unimplemented!()
        }
        async fn install(&self, _: &InstallRequest, _: &RuntimeContext) -> ProviderResult<OperationOutput> {
            unimplemented!()
        }
        async fn upgrade(&self, _: &UpgradeRequest, _: &RuntimeContext) -> ProviderResult<OperationOutput> {
            unimplemented!()
        }
        async fn uninstall(&self, _: &UninstallRequest, _: &RuntimeContext) -> ProviderResult<OperationOutput> {
            unimplemented!()
        }
    }

    #[tokio::test]
    async fn test_discovery_detects_duplicates_and_path_shadowing() {
        let scoop = Arc::new(StubProvider {
            id: "scoop",
            pkgs: vec![RawInstalledPackage {
                provider_id: "scoop".into(),
                package_id: "ripgrep".into(),
                display_name: Some("ripgrep".into()),
                version: Some("14.1.1".into()),
                source: Some("main".into()),
                binary_paths: vec![],
                system_wide: false,
            }],
        });
        let choco = Arc::new(StubProvider {
            id: "choco",
            pkgs: vec![RawInstalledPackage {
                provider_id: "choco".into(),
                package_id: "ripgrep".into(),
                display_name: Some("ripgrep".into()),
                version: Some("14.1.0".into()),
                source: Some("chocolatey".into()),
                binary_paths: vec![],
                system_wide: true,
            }],
        });

        let os_probe = Arc::new(
            MockOsProbe::new(Platform::Windows)
                .with_binary(DiscoveredBinary {
                    name: "rg".into(),
                    path: PathBuf::from(r"C:\ProgramData\chocolatey\bin\rg.exe"),
                    resolved_target: None,
                    path_order: 0,
                    provenance_hint: PathProvenanceHint::Provider("choco".into()),
                    os_package_owner: None,
                })
                .with_binary(DiscoveredBinary {
                    name: "rg".into(),
                    path: PathBuf::from(r"C:\Users\dev\scoop\shims\rg.exe"),
                    resolved_target: None,
                    path_order: 1,
                    provenance_hint: PathProvenanceHint::Provider("scoop".into()),
                    os_package_owner: None,
                }),
        );

        let runner = MockCommandRunner::new();
        let _ = CommandOutput::success("");
        let ctx = RuntimeContext::new(runner).with_platform(Platform::Windows);
        let catalog = ToolCatalog::builtin().unwrap();

        let engine = DiscoveryEngine::new(vec![scoop, choco], os_probe);
        let snap = engine.discover(&catalog, &ctx, &[]).await;

        assert_eq!(snap.items.len(), 2);
        assert_eq!(snap.path_shadows.len(), 1);
        assert_eq!(snap.path_shadows[0].canonical_id, "ripgrep");
        assert_eq!(snap.path_shadows[0].winning_origin.provider_id(), Some("choco"));
        assert_eq!(snap.path_shadows[0].shadowed_origin.provider_id(), Some("scoop"));
    }
}
