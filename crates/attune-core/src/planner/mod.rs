use crate::catalog::ToolCatalog;
use crate::error::{CoreError, CoreResult};
use crate::model::{
    DependencyEdge, DesiredState, DriftItem, DriftKind, DriftReport, ExecutionPlan,
    MachineSnapshot, ManagementOrigin, MigrationStrategy, PlanStep, PrivilegeLevel, ResourceSpec,
    RiskLevel, RollbackHint, SCHEMA_VERSION, ScopeFilter, SkippedStep, StepAction,
};
use attune_provider_api::{DynProvider, PrivilegeModel};
use chrono::Utc;
use petgraph::algo::toposort;
use petgraph::graph::{DiGraph, NodeIndex};
use std::collections::{BTreeMap, HashMap, HashSet};
use uuid::Uuid;

struct DagBuilder {
    graph: DiGraph<PlanStep, String>,
    node_by_id: HashMap<String, NodeIndex>,
    skipped: Vec<SkippedStep>,
}

impl DagBuilder {
    fn new() -> Self {
        Self {
            graph: DiGraph::new(),
            node_by_id: HashMap::new(),
            skipped: Vec::new(),
        }
    }

    fn add_step(&mut self, step: PlanStep) -> NodeIndex {
        if let Some(&idx) = self.node_by_id.get(&step.id) {
            return idx;
        }
        let id = step.id.clone();
        let idx = self.graph.add_node(step);
        self.node_by_id.insert(id, idx);
        idx
    }

    fn add_edge(&mut self, from: NodeIndex, to: NodeIndex, reason: impl Into<String>) {
        self.graph.add_edge(from, to, reason.into());
    }
}

/// DAG Planner & Migration Sequencer.
///
/// Compiles a `DriftReport` into a topologically-ordered `ExecutionPlan` with:
/// - Manager bootstrap edges (install `uv` before `uv` packages)
/// - Manager prerequisite edges (e.g., `scoop` buckets)
/// - Safe migration sequencing (`InstallFirst` vs `UninstallFirst`)
/// - No-Admin-First privilege filtering (`allow_elevation = false` or `--user-only`)
pub struct Planner;

impl Planner {
    pub fn build_plan(
        desired: &DesiredState,
        snapshot: &MachineSnapshot,
        drift: &DriftReport,
        catalog: &ToolCatalog,
        providers: &BTreeMap<String, DynProvider>,
        scope: &ScopeFilter,
    ) -> CoreResult<ExecutionPlan> {
        let allow_elevation = desired.allow_elevation && !scope.user_only;
        let mut dag = DagBuilder::new();

        let available_providers: HashSet<&str> = snapshot
            .providers
            .iter()
            .filter(|p| p.available)
            .map(|p| p.provider_id.as_str())
            .collect();

        for item in &drift.items {
            match item.kind {
                DriftKind::InSync | DriftKind::Untracked | DriftKind::Shadowed => continue,

                DriftKind::Missing => {
                    let Some(ref spec) = item.desired else { continue };
                    let Some(ref mgr) = item.resolved_manager else {
                        dag.skipped.push(SkippedStep {
                            resource_id: item.resource_id.clone(),
                            provider_id: "none".into(),
                            reason: "no compatible manager resolved".into(),
                        });
                        continue;
                    };

                    let priv_level = Self::provider_privilege(mgr, providers);
                    if priv_level == PrivilegeLevel::Elevated && !allow_elevation {
                        dag.skipped.push(SkippedStep {
                            resource_id: item.resource_id.clone(),
                            provider_id: mgr.clone(),
                            reason: "requires elevation, but elevation is disabled (--user-only / allow_elevation = false)".into(),
                        });
                        continue;
                    }

                    let prereq_node = Self::ensure_provider_ready(
                        mgr,
                        desired,
                        &available_providers,
                        allow_elevation,
                        catalog,
                        providers,
                        &mut dag,
                    );
                    let pkg_id = catalog.resolve_package_id(spec, mgr);
                    let install_idx = dag.add_step(PlanStep {
                        id: format!("install:{}:{}", item.resource_id, mgr),
                        action: StepAction::Install {
                            resource_id: item.resource_id.clone(),
                            package_id: pkg_id,
                            version: spec.version.as_ref().map(|v| v.0.clone()),
                        },
                        provider_id: mgr.clone(),
                        privilege: priv_level,
                        risk: RiskLevel::Safe,
                        rollback: None,
                        migration_strategy: None,
                    });
                    if let Some(p_idx) = prereq_node {
                        dag.add_edge(p_idx, install_idx, "provider prerequisite");
                    }

                    let verify_idx = dag.add_step(PlanStep {
                        id: format!("verify:{}", item.resource_id),
                        action: StepAction::Verify {
                            resource_id: item.resource_id.clone(),
                            expected_manager: mgr.clone(),
                            expected_version: spec.version.as_ref().map(|v| v.0.clone()),
                        },
                        provider_id: mgr.clone(),
                        privilege: PrivilegeLevel::User,
                        risk: RiskLevel::Safe,
                        rollback: None,
                        migration_strategy: None,
                    });
                    dag.add_edge(install_idx, verify_idx, "verify after install");
                }

                DriftKind::VersionMismatch | DriftKind::Outdated => {
                    let Some(ref spec) = item.desired else { continue };
                    let Some(ref mgr) = item.resolved_manager else { continue };
                    let priv_level = Self::provider_privilege(mgr, providers);
                    if priv_level == PrivilegeLevel::Elevated && !allow_elevation {
                        dag.skipped.push(SkippedStep {
                            resource_id: item.resource_id.clone(),
                            provider_id: mgr.clone(),
                            reason: "upgrade requires elevation (disabled)".into(),
                        });
                        continue;
                    }

                    let pkg_id = catalog.resolve_package_id(spec, mgr);
                    let upg_idx = dag.add_step(PlanStep {
                        id: format!("upgrade:{}:{}", item.resource_id, mgr),
                        action: StepAction::Upgrade {
                            resource_id: item.resource_id.clone(),
                            package_id: pkg_id,
                            target_version: spec.version.as_ref().map(|v| v.0.clone()),
                        },
                        provider_id: mgr.clone(),
                        privilege: priv_level,
                        risk: RiskLevel::Moderate,
                        rollback: None,
                        migration_strategy: None,
                    });
                    let verify_idx = dag.add_step(PlanStep {
                        id: format!("verify:{}", item.resource_id),
                        action: StepAction::Verify {
                            resource_id: item.resource_id.clone(),
                            expected_manager: mgr.clone(),
                            expected_version: spec.version.as_ref().map(|v| v.0.clone()),
                        },
                        provider_id: mgr.clone(),
                        privilege: PrivilegeLevel::User,
                        risk: RiskLevel::Safe,
                        rollback: None,
                        migration_strategy: None,
                    });
                    dag.add_edge(upg_idx, verify_idx, "verify after upgrade");
                }

                DriftKind::WrongManager => {
                    let Some(ref spec) = item.desired else { continue };
                    let Some(ref target_mgr) = item.resolved_manager else { continue };

                    Self::plan_migration(
                        item,
                        spec,
                        target_mgr,
                        desired,
                        &available_providers,
                        allow_elevation,
                        catalog,
                        providers,
                        &mut dag,
                    );
                }

                DriftKind::Unmanaged => {
                    let Some(ref spec) = item.desired else { continue };
                    let Some(ref target_mgr) = item.resolved_manager else { continue };

                    let priv_level = Self::provider_privilege(target_mgr, providers);
                    if priv_level == PrivilegeLevel::Elevated && !allow_elevation {
                        dag.skipped.push(SkippedStep {
                            resource_id: item.resource_id.clone(),
                            provider_id: target_mgr.clone(),
                            reason: "migration to target manager requires elevation (disabled)".into(),
                        });
                        continue;
                    }

                    let prereq_node = Self::ensure_provider_ready(
                        target_mgr,
                        desired,
                        &available_providers,
                        allow_elevation,
                        catalog,
                        providers,
                        &mut dag,
                    );

                    // Manual/unmanaged -> managed: install target, verify, emit ManualCleanupHint (never blindly delete).
                    let pkg_id = catalog.resolve_package_id(spec, target_mgr);
                    let install_idx = dag.add_step(PlanStep {
                        id: format!("migrate-install:{}:{}", item.resource_id, target_mgr),
                        action: StepAction::Install {
                            resource_id: item.resource_id.clone(),
                            package_id: pkg_id,
                            version: spec.version.as_ref().map(|v| v.0.clone()),
                        },
                        provider_id: target_mgr.clone(),
                        privilege: priv_level,
                        risk: RiskLevel::Moderate,
                        rollback: None,
                        migration_strategy: Some(MigrationStrategy::InstallFirst),
                    });
                    if let Some(p_idx) = prereq_node {
                        dag.add_edge(p_idx, install_idx, "provider prerequisite");
                    }

                    let legacy_paths: Vec<_> = item
                        .observed
                        .iter()
                        .flat_map(|o| o.binary_paths.iter().cloned())
                        .collect();

                    let hint_idx = dag.add_step(PlanStep {
                        id: format!("cleanup-hint:{}", item.resource_id),
                        action: StepAction::ManualCleanupHint {
                            resource_id: item.resource_id.clone(),
                            legacy_paths,
                            reason: "unmanaged/manual installation detected; remove legacy files manually if PATH shadowing occurs".into(),
                        },
                        provider_id: target_mgr.clone(),
                        privilege: PrivilegeLevel::User,
                        risk: RiskLevel::Safe,
                        rollback: None,
                        migration_strategy: Some(MigrationStrategy::InstallFirst),
                    });
                    dag.add_edge(install_idx, hint_idx, "emit cleanup hint after install");
                }

                DriftKind::Duplicate => {
                    let Some(ref target_mgr) = item.resolved_manager else { continue };
                    for obs in &item.observed {
                        if let ManagementOrigin::Provider {
                            provider_id,
                            package_id,
                        } = &obs.origin
                        {
                            if provider_id == target_mgr {
                                continue;
                            }
                            let priv_level = Self::provider_privilege(provider_id, providers);
                            if priv_level == PrivilegeLevel::Elevated && !allow_elevation {
                                dag.skipped.push(SkippedStep {
                                    resource_id: item.resource_id.clone(),
                                    provider_id: provider_id.clone(),
                                    reason: "removing duplicate requires elevation (disabled)".into(),
                                });
                                continue;
                            }
                            dag.add_step(PlanStep {
                                id: format!("dedup-uninstall:{}:{}", item.resource_id, provider_id),
                                action: StepAction::Uninstall {
                                    resource_id: item.resource_id.clone(),
                                    package_id: package_id.clone(),
                                },
                                provider_id: provider_id.clone(),
                                privilege: priv_level,
                                risk: RiskLevel::Moderate,
                                rollback: None,
                                migration_strategy: None,
                            });
                        }
                    }
                }

                DriftKind::ShouldBeAbsent => {
                    for obs in &item.observed {
                        if let ManagementOrigin::Provider {
                            provider_id,
                            package_id,
                        } = &obs.origin
                        {
                            let priv_level = Self::provider_privilege(provider_id, providers);
                            if priv_level == PrivilegeLevel::Elevated && !allow_elevation {
                                dag.skipped.push(SkippedStep {
                                    resource_id: item.resource_id.clone(),
                                    provider_id: provider_id.clone(),
                                    reason: "uninstall requires elevation (disabled)".into(),
                                });
                                continue;
                            }
                            dag.add_step(PlanStep {
                                id: format!("uninstall:{}:{}", item.resource_id, provider_id),
                                action: StepAction::Uninstall {
                                    resource_id: item.resource_id.clone(),
                                    package_id: package_id.clone(),
                                },
                                provider_id: provider_id.clone(),
                                privilege: priv_level,
                                risk: RiskLevel::Destructive,
                                rollback: None,
                                migration_strategy: None,
                            });
                        }
                    }
                }
            }
        }

        // Topological sort & cycle check via petgraph
        let sorted_indices = toposort(&dag.graph, None).map_err(|cycle| {
            let step_id = dag
                .graph
                .node_weight(cycle.node_id())
                .map(|s| s.id.clone())
                .unwrap_or_else(|| "unknown".into());
            CoreError::PlanCycle(step_id)
        })?;

        let steps: Vec<PlanStep> = sorted_indices
            .iter()
            .map(|&idx| dag.graph[idx].clone())
            .collect();

        let edges: Vec<DependencyEdge> = dag
            .graph
            .edge_indices()
            .filter_map(|e| {
                let (from, to) = dag.graph.edge_endpoints(e)?;
                Some(DependencyEdge {
                    from: dag.graph[from].id.clone(),
                    to: dag.graph[to].id.clone(),
                    reason: dag.graph[e].clone(),
                })
            })
            .collect();

        let requires_elevation = steps
            .iter()
            .any(|s| s.privilege == PrivilegeLevel::Elevated);

        Ok(ExecutionPlan {
            schema_version: SCHEMA_VERSION,
            id: Uuid::new_v4(),
            created_at: Utc::now(),
            profile_name: desired.profile_name.clone(),
            scope: scope.clone(),
            steps,
            edges,
            skipped: dag.skipped,
            requires_elevation,
        })
    }

    fn ensure_provider_ready(
        provider_id: &str,
        desired: &DesiredState,
        available_providers: &HashSet<&str>,
        allow_elevation: bool,
        catalog: &ToolCatalog,
        providers: &BTreeMap<String, DynProvider>,
        dag: &mut DagBuilder,
    ) -> Option<NodeIndex> {
        let mut dep_node: Option<NodeIndex> = None;

        // 1. Bootstrap provider if missing and installable via another available provider.
        if !available_providers.contains(provider_id) {
            let bootstrap_id = format!("bootstrap:{provider_id}");
            if let Some(&existing) = dag.node_by_id.get(&bootstrap_id) {
                dep_node = Some(existing);
            } else if let Some(bootstrap_mgr) =
                Self::find_bootstrap_manager(provider_id, desired, available_providers, catalog)
            {
                let priv_level = Self::provider_privilege(&bootstrap_mgr, providers);
                if priv_level == PrivilegeLevel::Elevated && !allow_elevation {
                    dag.skipped.push(SkippedStep {
                        resource_id: provider_id.to_string(),
                        provider_id: bootstrap_mgr,
                        reason: "bootstrapping provider requires elevation (disabled)".into(),
                    });
                    return None;
                }
                let pkg_id = catalog
                    .get(provider_id)
                    .and_then(|e| e.managers.get(&bootstrap_mgr).cloned())
                    .unwrap_or_else(|| provider_id.to_string());
                let idx = dag.add_step(PlanStep {
                    id: bootstrap_id,
                    action: StepAction::Install {
                        resource_id: provider_id.to_string(),
                        package_id: pkg_id,
                        version: None,
                    },
                    provider_id: bootstrap_mgr,
                    privilege: priv_level,
                    risk: RiskLevel::Safe,
                    rollback: None,
                    migration_strategy: None,
                });
                dep_node = Some(idx);
            }
        }

        // 2. Ensure provider-level prerequisites (e.g. scoop buckets).
        if let Some(cfg) = desired.managers.get(provider_id) {
            if !cfg.buckets.is_empty() || !cfg.extra.is_empty() {
                let prereq_id = format!("prereq:{provider_id}");
                let existed = dag.node_by_id.contains_key(&prereq_id);
                let priv_level = Self::provider_privilege(provider_id, providers);
                let prereq_idx = dag.add_step(PlanStep {
                    id: prereq_id,
                    action: StepAction::EnsureProviderPrerequisites {
                        provider_id: provider_id.to_string(),
                    },
                    provider_id: provider_id.to_string(),
                    privilege: priv_level,
                    risk: RiskLevel::Safe,
                    rollback: None,
                    migration_strategy: None,
                });
                if !existed {
                    if let Some(b_idx) = dep_node {
                        dag.add_edge(b_idx, prereq_idx, "bootstrap before prerequisites");
                    }
                }
                dep_node = Some(prereq_idx);
            }
        }

        dep_node
    }

    #[allow(clippy::too_many_arguments)]
    fn plan_migration(
        item: &DriftItem,
        spec: &ResourceSpec,
        target_mgr: &str,
        desired: &DesiredState,
        available_providers: &HashSet<&str>,
        allow_elevation: bool,
        catalog: &ToolCatalog,
        providers: &BTreeMap<String, DynProvider>,
        dag: &mut DagBuilder,
    ) {
        let target_priv = Self::provider_privilege(target_mgr, providers);
        if target_priv == PrivilegeLevel::Elevated && !allow_elevation {
            dag.skipped.push(SkippedStep {
                resource_id: item.resource_id.clone(),
                provider_id: target_mgr.to_string(),
                reason: "migration target requires elevation (disabled)".into(),
            });
            return;
        }

        let source_entries: Vec<(String, String)> = item
            .observed
            .iter()
            .filter_map(|o| match &o.origin {
                ManagementOrigin::Provider {
                    provider_id,
                    package_id,
                } if provider_id != target_mgr => Some((provider_id.clone(), package_id.clone())),
                _ => None,
            })
            .collect();

        for (src_mgr, _) in &source_entries {
            if Self::provider_privilege(src_mgr, providers) == PrivilegeLevel::Elevated
                && !allow_elevation
            {
                dag.skipped.push(SkippedStep {
                    resource_id: item.resource_id.clone(),
                    provider_id: src_mgr.clone(),
                    reason: format!(
                        "migration source `{src_mgr}` uninstall requires elevation (disabled)"
                    ),
                });
                return;
            }
        }

        let strategy = providers
            .get(target_mgr)
            .map(|p| {
                if p.capabilities().supports_install_first_migration {
                    MigrationStrategy::InstallFirst
                } else {
                    MigrationStrategy::UninstallFirst
                }
            })
            .unwrap_or(MigrationStrategy::InstallFirst);

        let prereq_node = Self::ensure_provider_ready(
            target_mgr,
            desired,
            available_providers,
            allow_elevation,
            catalog,
            providers,
            dag,
        );
        let target_pkg_id = catalog.resolve_package_id(spec, target_mgr);

        let preflight_idx = dag.add_step(PlanStep {
            id: format!("preflight:{}:{}", item.resource_id, target_mgr),
            action: StepAction::PreflightCheck {
                resource_id: item.resource_id.clone(),
                package_id: target_pkg_id.clone(),
            },
            provider_id: target_mgr.to_string(),
            privilege: PrivilegeLevel::User,
            risk: RiskLevel::Safe,
            rollback: None,
            migration_strategy: Some(strategy),
        });
        if let Some(p_idx) = prereq_node {
            dag.add_edge(p_idx, preflight_idx, "provider prerequisite");
        }

        match strategy {
            MigrationStrategy::InstallFirst => {
                let install_idx = dag.add_step(PlanStep {
                    id: format!("migrate-install:{}:{}", item.resource_id, target_mgr),
                    action: StepAction::Install {
                        resource_id: item.resource_id.clone(),
                        package_id: target_pkg_id,
                        version: spec.version.as_ref().map(|v| v.0.clone()),
                    },
                    provider_id: target_mgr.to_string(),
                    privilege: target_priv,
                    risk: RiskLevel::Moderate,
                    rollback: Some(RollbackHint {
                        description: "Source installation remains untouched if target install fails".into(),
                        recovery_command: None,
                    }),
                    migration_strategy: Some(strategy),
                });
                dag.add_edge(preflight_idx, install_idx, "preflight before install");

                let verify_target_idx = dag.add_step(PlanStep {
                    id: format!("migrate-verify-target:{}", item.resource_id),
                    action: StepAction::Verify {
                        resource_id: item.resource_id.clone(),
                        expected_manager: target_mgr.to_string(),
                        expected_version: spec.version.as_ref().map(|v| v.0.clone()),
                    },
                    provider_id: target_mgr.to_string(),
                    privilege: PrivilegeLevel::User,
                    risk: RiskLevel::Safe,
                    rollback: None,
                    migration_strategy: Some(strategy),
                });
                dag.add_edge(install_idx, verify_target_idx, "verify target before removing source");

                let final_verify_idx = dag.add_step(PlanStep {
                    id: format!("migrate-verify-final:{}", item.resource_id),
                    action: StepAction::Verify {
                        resource_id: item.resource_id.clone(),
                        expected_manager: target_mgr.to_string(),
                        expected_version: spec.version.as_ref().map(|v| v.0.clone()),
                    },
                    provider_id: target_mgr.to_string(),
                    privilege: PrivilegeLevel::User,
                    risk: RiskLevel::Safe,
                    rollback: None,
                    migration_strategy: Some(strategy),
                });

                for (src_mgr, src_pkg) in source_entries {
                    let src_priv = Self::provider_privilege(&src_mgr, providers);
                    let uninst_idx = dag.add_step(PlanStep {
                        id: format!("migrate-uninstall:{}:{}", item.resource_id, src_mgr),
                        action: StepAction::Uninstall {
                            resource_id: item.resource_id.clone(),
                            package_id: src_pkg,
                        },
                        provider_id: src_mgr,
                        privilege: src_priv,
                        risk: RiskLevel::Moderate,
                        rollback: None,
                        migration_strategy: Some(strategy),
                    });
                    dag.add_edge(verify_target_idx, uninst_idx, "remove old manager after target verified");
                    dag.add_edge(uninst_idx, final_verify_idx, "verify active PATH after source removal");
                }
            }

            MigrationStrategy::UninstallFirst => {
                let install_idx = dag.add_step(PlanStep {
                    id: format!("migrate-install:{}:{}", item.resource_id, target_mgr),
                    action: StepAction::Install {
                        resource_id: item.resource_id.clone(),
                        package_id: target_pkg_id,
                        version: spec.version.as_ref().map(|v| v.0.clone()),
                    },
                    provider_id: target_mgr.to_string(),
                    privilege: target_priv,
                    risk: RiskLevel::Destructive,
                    rollback: None,
                    migration_strategy: Some(strategy),
                });

                for (src_mgr, src_pkg) in source_entries {
                    let src_priv = Self::provider_privilege(&src_mgr, providers);
                    let recovery = format!("{src_mgr} install {src_pkg}");
                    let uninst_idx = dag.add_step(PlanStep {
                        id: format!("migrate-uninstall:{}:{}", item.resource_id, src_mgr),
                        action: StepAction::Uninstall {
                            resource_id: item.resource_id.clone(),
                            package_id: src_pkg,
                        },
                        provider_id: src_mgr,
                        privilege: src_priv,
                        risk: RiskLevel::Destructive,
                        rollback: Some(RollbackHint {
                            description: "Reinstall previous package if target install fails".into(),
                            recovery_command: Some(recovery),
                        }),
                        migration_strategy: Some(strategy),
                    });
                    dag.add_edge(preflight_idx, uninst_idx, "preflight before uninstall");
                    dag.add_edge(uninst_idx, install_idx, "uninstall conflicting source before install");
                }

                let final_verify_idx = dag.add_step(PlanStep {
                    id: format!("migrate-verify-final:{}", item.resource_id),
                    action: StepAction::Verify {
                        resource_id: item.resource_id.clone(),
                        expected_manager: target_mgr.to_string(),
                        expected_version: spec.version.as_ref().map(|v| v.0.clone()),
                    },
                    provider_id: target_mgr.to_string(),
                    privilege: PrivilegeLevel::User,
                    risk: RiskLevel::Safe,
                    rollback: None,
                    migration_strategy: Some(strategy),
                });
                dag.add_edge(install_idx, final_verify_idx, "verify active binary after install");
            }
        }
    }

    fn find_bootstrap_manager(
        provider_id: &str,
        desired: &DesiredState,
        available: &HashSet<&str>,
        catalog: &ToolCatalog,
    ) -> Option<String> {
        let supported = catalog.supported_managers(provider_id);
        for mgr in &desired.manager_priority {
            if mgr != provider_id && available.contains(mgr.as_str()) && supported.contains(mgr) {
                return Some(mgr.clone());
            }
        }
        None
    }

    fn provider_privilege(
        provider_id: &str,
        providers: &BTreeMap<String, DynProvider>,
    ) -> PrivilegeLevel {
        match providers.get(provider_id).map(|p| p.capabilities().privilege) {
            Some(PrivilegeModel::AdminRequired) => PrivilegeLevel::Elevated,
            _ => PrivilegeLevel::User,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{ManagementPolicy, ObservedItem, PrivilegeScope, ResourceKind};
    use attune_provider_api::{
        Availability, InstallRequest, LockGroup, OperationOutput, PackageRef, Platform, Provider,
        ProviderCapabilities, ProviderResult, ProviderStatus, RawInstalledPackage, RuntimeContext,
        UninstallRequest, UpgradeRequest,
    };
    use async_trait::async_trait;
    use std::sync::Arc;

    struct DummyProvider {
        id: &'static str,
        priv_model: PrivilegeModel,
        install_first: bool,
    }

    #[async_trait]
    impl Provider for DummyProvider {
        fn id(&self) -> &'static str { self.id }
        fn capabilities(&self) -> ProviderCapabilities {
            ProviderCapabilities {
                platforms: vec![Platform::Windows],
                privilege: self.priv_model,
                lock_group: LockGroup::ProviderExclusive,
                supports_version_pinning: false,
                supports_preflight_check: true,
                supports_upgrade: true,
                supports_uninstall: true,
                supports_install_first_migration: self.install_first,
            }
        }
        async fn detect(&self, _: &RuntimeContext) -> ProviderResult<ProviderStatus> { unimplemented!() }
        async fn list_installed(&self, _: &RuntimeContext) -> ProviderResult<Vec<RawInstalledPackage>> { unimplemented!() }
        async fn check_available(&self, _: &PackageRef, _: &RuntimeContext) -> ProviderResult<Availability> { unimplemented!() }
        async fn install(&self, _: &InstallRequest, _: &RuntimeContext) -> ProviderResult<OperationOutput> { unimplemented!() }
        async fn upgrade(&self, _: &UpgradeRequest, _: &RuntimeContext) -> ProviderResult<OperationOutput> { unimplemented!() }
        async fn uninstall(&self, _: &UninstallRequest, _: &RuntimeContext) -> ProviderResult<OperationOutput> { unimplemented!() }
    }

    #[test]
    fn test_planner_bootstrap_edge_and_install_first_migration() {
        let catalog = ToolCatalog::builtin().unwrap();
        let mut providers: BTreeMap<String, DynProvider> = BTreeMap::new();
        providers.insert(
            "scoop".into(),
            Arc::new(DummyProvider {
                id: "scoop",
                priv_model: PrivilegeModel::UserSpace,
                install_first: true,
            }),
        );
        providers.insert(
            "uv".into(),
            Arc::new(DummyProvider {
                id: "uv",
                priv_model: PrivilegeModel::UserSpace,
                install_first: true,
            }),
        );
        providers.insert(
            "choco".into(),
            Arc::new(DummyProvider {
                id: "choco",
                priv_model: PrivilegeModel::AdminRequired,
                install_first: false,
            }),
        );

        let mut resources = BTreeMap::new();
        resources.insert(
            "ruff".into(),
            ResourceSpec {
                id: "ruff".into(),
                kind: ResourceKind::Package,
                groups: vec!["python".into()],
                policy: ManagementPolicy::Managed,
                preferred_manager: Some("uv".into()),
                version: None,
                manager_overrides: BTreeMap::new(),
                enabled: true,
            },
        );
        resources.insert(
            "ripgrep".into(),
            ResourceSpec {
                id: "ripgrep".into(),
                kind: ResourceKind::Package,
                groups: vec!["cli".into()],
                policy: ManagementPolicy::Managed,
                preferred_manager: Some("scoop".into()),
                version: None,
                manager_overrides: BTreeMap::new(),
                enabled: true,
            },
        );

        let desired = DesiredState {
            schema_version: SCHEMA_VERSION,
            profile_name: "personal-win".into(),
            platform: Platform::Windows,
            allow_elevation: true,
            manager_priority: vec!["scoop".into(), "uv".into()],
            managers: BTreeMap::new(),
            resources: resources.clone(),
        };

        let snapshot = MachineSnapshot {
            schema_version: SCHEMA_VERSION,
            captured_at: Utc::now(),
            platform: Platform::Windows,
            is_elevated: true,
            providers: vec![
                ProviderStatus::available("scoop", Some("0.5".into()), None),
                ProviderStatus::available("choco", Some("2.4".into()), None),
                ProviderStatus::unavailable("uv"),
            ],
            items: vec![],
            path_binaries: vec![],
            system_apps: vec![],
            path_shadows: vec![],
        };

        let drift = DriftReport {
            schema_version: SCHEMA_VERSION,
            generated_at: Utc::now(),
            profile_name: "personal-win".into(),
            items: vec![
                DriftItem {
                    resource_id: "ruff".into(),
                    kind: DriftKind::Missing,
                    desired: resources.get("ruff").cloned(),
                    resolved_manager: Some("uv".into()),
                    observed: vec![],
                    notes: vec![],
                },
                DriftItem {
                    resource_id: "ripgrep".into(),
                    kind: DriftKind::WrongManager,
                    desired: resources.get("ripgrep").cloned(),
                    resolved_manager: Some("scoop".into()),
                    observed: vec![ObservedItem {
                        canonical_id: Some("ripgrep".into()),
                        raw_name: "ripgrep".into(),
                        installed_version: Some("14.1.0".into()),
                        origin: ManagementOrigin::Provider {
                            provider_id: "choco".into(),
                            package_id: "ripgrep".into(),
                        },
                        binary_paths: vec![],
                        is_active_on_path: true,
                        install_scope: PrivilegeScope::System,
                    }],
                    notes: vec![],
                },
            ],
        };

        let plan = Planner::build_plan(
            &desired,
            &snapshot,
            &drift,
            &catalog,
            &providers,
            &ScopeFilter::default(),
        )
        .unwrap();

        let ids: Vec<&str> = plan.steps.iter().map(|s| s.id.as_str()).collect();
        let pos_boot = ids.iter().position(|&id| id == "bootstrap:uv").unwrap();
        let pos_ruff = ids.iter().position(|&id| id == "install:ruff:uv").unwrap();
        assert!(pos_boot < pos_ruff);

        let pos_pre = ids.iter().position(|&id| id == "preflight:ripgrep:scoop").unwrap();
        let pos_inst = ids.iter().position(|&id| id == "migrate-install:ripgrep:scoop").unwrap();
        let pos_v1 = ids.iter().position(|&id| id == "migrate-verify-target:ripgrep").unwrap();
        let pos_un = ids.iter().position(|&id| id == "migrate-uninstall:ripgrep:choco").unwrap();
        let pos_v2 = ids.iter().position(|&id| id == "migrate-verify-final:ripgrep").unwrap();
        assert!(pos_pre < pos_inst && pos_inst < pos_v1 && pos_v1 < pos_un && pos_un < pos_v2);
    }
}
