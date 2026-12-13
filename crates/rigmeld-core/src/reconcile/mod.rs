use crate::catalog::ToolCatalog;
use crate::model::{
    DesiredState, DiagnosticNote, DriftItem, DriftKind, DriftReport, MachineSnapshot,
    ManagementOrigin, ManagementPolicy, NoteSeverity, ObservedItem, ResourceSpec, SCHEMA_VERSION,
    ScopeFilter,
};
use chrono::Utc;
use std::collections::HashSet;

/// Diff & Drift Reconciler: compares scoped `DesiredState` against live `MachineSnapshot`
/// using brownfield management policies.
pub struct Reconciler;

impl Reconciler {
    pub fn reconcile(
        desired: &DesiredState,
        snapshot: &MachineSnapshot,
        catalog: &ToolCatalog,
        scope: &ScopeFilter,
    ) -> DriftReport {
        let mut drift_items = Vec::new();
        let mut declared_ids: HashSet<String> = HashSet::new();

        for (id, spec) in &desired.resources {
            declared_ids.insert(id.clone());

            if spec.policy == ManagementPolicy::Ignore {
                continue;
            }

            let resolved_manager = Self::resolve_manager(spec, desired, snapshot, catalog);
            if !scope.matches_resource(spec, resolved_manager.as_deref()) {
                continue;
            }

            let observed: Vec<ObservedItem> = snapshot
                .items
                .iter()
                .filter(|it| it.canonical_id.as_deref() == Some(id.as_str()))
                .cloned()
                .collect();

            let (kind, notes) = Self::classify(
                spec,
                resolved_manager.as_deref(),
                &observed,
                snapshot,
            );

            drift_items.push(DriftItem {
                resource_id: id.clone(),
                kind,
                desired: Some(spec.clone()),
                resolved_manager,
                observed,
                notes,
            });
        }

        // Surface untracked items (managed by a known provider on the machine, not in DesiredState)
        // when no explicit tool/group filter is restricting output.
        if scope.tools.is_empty() && scope.groups.is_empty() {
            let mut seen_untracked: HashSet<(String, String)> = HashSet::new();
            for item in &snapshot.items {
                let Some(prov_id) = item.origin.provider_id() else {
                    continue;
                };
                if !scope.managers.is_empty() && !scope.managers.iter().any(|m| m == prov_id) {
                    continue;
                }
                let res_id = item
                    .canonical_id
                    .clone()
                    .unwrap_or_else(|| item.raw_name.clone());
                if declared_ids.contains(&res_id) {
                    continue;
                }
                if !seen_untracked.insert((res_id.clone(), prov_id.to_string())) {
                    continue;
                }
                drift_items.push(DriftItem {
                    resource_id: res_id,
                    kind: DriftKind::Untracked,
                    desired: None,
                    resolved_manager: Some(prov_id.to_string()),
                    observed: vec![item.clone()],
                    notes: vec![DiagnosticNote {
                        severity: NoteSeverity::Info,
                        message: format!(
                            "managed by `{prov_id}` on this machine, but not declared in profile `{}`",
                            desired.profile_name
                        ),
                    }],
                });
            }
        }

        DriftReport {
            schema_version: SCHEMA_VERSION,
            generated_at: Utc::now(),
            profile_name: desired.profile_name.clone(),
            items: drift_items,
        }
    }

    /// Resolve which provider should manage a resource.
    pub fn resolve_manager(
        spec: &ResourceSpec,
        desired: &DesiredState,
        snapshot: &MachineSnapshot,
        catalog: &ToolCatalog,
    ) -> Option<String> {
        if let Some(ref pref) = spec.preferred_manager {
            return Some(pref.clone());
        }

        let supported = catalog.supported_managers(&spec.id);
        let available_set: HashSet<&str> = snapshot
            .providers
            .iter()
            .filter(|p| p.available)
            .map(|p| p.provider_id.as_str())
            .collect();

        // Prefer a manager in priority order that is both supported in catalog and available.
        for mgr in &desired.manager_priority {
            if supported.contains(mgr) && available_set.contains(mgr.as_str()) {
                return Some(mgr.clone());
            }
        }
        // Next, any manager in priority order that supports this tool in the catalog (can be bootstrapped).
        for mgr in &desired.manager_priority {
            if supported.contains(mgr) {
                return Some(mgr.clone());
            }
        }
        // Fallback: first manager in priority order.
        desired.manager_priority.first().cloned()
    }

    fn classify(
        spec: &ResourceSpec,
        target_mgr: Option<&str>,
        observed: &[ObservedItem],
        snapshot: &MachineSnapshot,
    ) -> (DriftKind, Vec<DiagnosticNote>) {
        let mut notes = Vec::new();

        match spec.policy {
            ManagementPolicy::Ignore => (DriftKind::InSync, notes),

            ManagementPolicy::Absent => {
                if observed.is_empty() {
                    (DriftKind::InSync, notes)
                } else {
                    notes.push(DiagnosticNote {
                        severity: NoteSeverity::Warning,
                        message: format!(
                            "policy is `absent`, but found {} installation(s)",
                            observed.len()
                        ),
                    });
                    (DriftKind::ShouldBeAbsent, notes)
                }
            }

            ManagementPolicy::Adopt => {
                if observed.is_empty() {
                    notes.push(DiagnosticNote {
                        severity: NoteSeverity::Info,
                        message: "not found on machine; will install via fallback manager".into(),
                    });
                    (DriftKind::Missing, notes)
                } else {
                    let origins: Vec<String> =
                        observed.iter().map(|o| o.origin.label()).collect();
                    notes.push(DiagnosticNote {
                        severity: NoteSeverity::Info,
                        message: format!("adopted existing installation ({})", origins.join(", ")),
                    });
                    (DriftKind::InSync, notes)
                }
            }

            ManagementPolicy::Pin => {
                if observed.is_empty() {
                    (DriftKind::Missing, notes)
                } else {
                    notes.push(DiagnosticNote {
                        severity: NoteSeverity::Info,
                        message: "pinned: suppressing version/manager drift".into(),
                    });
                    (DriftKind::InSync, notes)
                }
            }

            ManagementPolicy::Managed => {
                if observed.is_empty() {
                    return (DriftKind::Missing, notes);
                }

                let target_items: Vec<&ObservedItem> = observed
                    .iter()
                    .filter(|o| o.origin.provider_id() == target_mgr && target_mgr.is_some())
                    .collect();

                let other_items: Vec<&ObservedItem> = observed
                    .iter()
                    .filter(|o| o.origin.provider_id() != target_mgr)
                    .collect();

                // Present under target manager AND also under another manager -> Duplicate
                if !target_items.is_empty() && !other_items.is_empty() {
                    let others: Vec<String> =
                        other_items.iter().map(|o| o.origin.label()).collect();
                    notes.push(DiagnosticNote {
                        severity: NoteSeverity::Warning,
                        message: format!(
                            "installed by target `{}` AND also found via: {}",
                            target_mgr.unwrap_or("?"),
                            others.join(", ")
                        ),
                    });
                    return (DriftKind::Duplicate, notes);
                }

                // Not present under target manager at all
                if target_items.is_empty() {
                    let has_provider_origin = other_items
                        .iter()
                        .any(|o| matches!(o.origin, ManagementOrigin::Provider { .. }));

                    if has_provider_origin {
                        let current: Vec<String> =
                            other_items.iter().map(|o| o.origin.label()).collect();
                        notes.push(DiagnosticNote {
                            severity: NoteSeverity::Warning,
                            message: format!(
                                "managed by {}, but profile desires `{}` (migration candidate)",
                                current.join(", "),
                                target_mgr.unwrap_or("?")
                            ),
                        });
                        return (DriftKind::WrongManager, notes);
                    } else {
                        let current: Vec<String> =
                            other_items.iter().map(|o| o.origin.label()).collect();
                        notes.push(DiagnosticNote {
                            severity: NoteSeverity::Warning,
                            message: format!(
                                "present as unmanaged ({}) while profile desires `{}`",
                                current.join(", "),
                                target_mgr.unwrap_or("?")
                            ),
                        });
                        return (DriftKind::Unmanaged, notes);
                    }
                }

                // Check PATH shadowing for this canonical ID
                if let Some(shadow) = snapshot
                    .path_shadows
                    .iter()
                    .find(|s| s.canonical_id == spec.id && s.shadowed_origin.provider_id() == target_mgr)
                {
                    notes.push(DiagnosticNote {
                        severity: NoteSeverity::Warning,
                        message: format!(
                            "`{}` from `{}` is shadowed on PATH by `{}` ({})",
                            shadow.binary_name,
                            target_mgr.unwrap_or("?"),
                            shadow.winning_path.display(),
                            shadow.winning_origin.label()
                        ),
                    });
                    return (DriftKind::Shadowed, notes);
                }

                // Check version constraint
                if let Some(ref constraint) = spec.version {
                    let any_match = target_items.iter().any(|o| {
                        o.installed_version
                            .as_deref()
                            .is_some_and(|v| constraint.matches(v))
                    });
                    if !any_match {
                        let found_ver = target_items
                            .first()
                            .and_then(|o| o.installed_version.as_deref())
                            .unwrap_or("unknown");
                        notes.push(DiagnosticNote {
                            severity: NoteSeverity::Warning,
                            message: format!(
                                "installed version `{found_ver}` does not satisfy desired `{}`",
                                constraint.as_str()
                            ),
                        });
                        return (DriftKind::VersionMismatch, notes);
                    }
                }

                (DriftKind::InSync, notes)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{PrivilegeScope, ResourceKind, VersionConstraint};
    use rigmeld_provider_api::{Platform, ProviderStatus};
    use std::collections::BTreeMap;

    fn make_desired() -> DesiredState {
        let mut resources = BTreeMap::new();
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
        resources.insert(
            "git".into(),
            ResourceSpec {
                id: "git".into(),
                kind: ResourceKind::Package,
                groups: vec!["core".into()],
                policy: ManagementPolicy::Adopt,
                preferred_manager: Some("scoop".into()),
                version: None,
                manager_overrides: BTreeMap::new(),
                enabled: true,
            },
        );
        resources.insert(
            "python".into(),
            ResourceSpec {
                id: "python".into(),
                kind: ResourceKind::Package,
                groups: vec!["runtimes".into()],
                policy: ManagementPolicy::Managed,
                preferred_manager: Some("mise".into()),
                version: Some(VersionConstraint::new("3.12")),
                manager_overrides: BTreeMap::new(),
                enabled: true,
            },
        );
        DesiredState {
            schema_version: SCHEMA_VERSION,
            profile_name: "work-windows".into(),
            platform: Platform::Windows,
            allow_elevation: false,
            manager_priority: vec!["scoop".into(), "mise".into()],
            managers: BTreeMap::new(),
            resources,
        }
    }

    #[test]
    fn test_reconciler_policies_and_drift_kinds() {
        let desired = make_desired();
        let catalog = ToolCatalog::builtin().unwrap();
        let snapshot = MachineSnapshot {
            schema_version: SCHEMA_VERSION,
            captured_at: Utc::now(),
            platform: Platform::Windows,
            is_elevated: false,
            providers: vec![
                ProviderStatus::available("scoop", Some("0.5".into()), None),
                ProviderStatus::available("choco", Some("2.4".into()), None),
                ProviderStatus::available("mise", Some("2025.1".into()), None),
            ],
            items: vec![
                // ripgrep installed via choco instead of scoop -> WrongManager
                ObservedItem {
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
                },
                // git installed by corporate enterprise -> Adopted (InSync)
                ObservedItem {
                    canonical_id: Some("git".into()),
                    raw_name: "Git".into(),
                    installed_version: Some("2.47.1".into()),
                    origin: ManagementOrigin::SystemEnterprise {
                        display_name: "Git".into(),
                    },
                    binary_paths: vec![],
                    is_active_on_path: true,
                    install_scope: PrivilegeScope::System,
                },
                // python installed via mise at 3.11.8 -> VersionMismatch
                ObservedItem {
                    canonical_id: Some("python".into()),
                    raw_name: "python".into(),
                    installed_version: Some("3.11.8".into()),
                    origin: ManagementOrigin::Provider {
                        provider_id: "mise".into(),
                        package_id: "python".into(),
                    },
                    binary_paths: vec![],
                    is_active_on_path: true,
                    install_scope: PrivilegeScope::User,
                },
            ],
            path_binaries: vec![],
            system_apps: vec![],
            path_shadows: vec![],
        };

        let report = Reconciler::reconcile(&desired, &snapshot, &catalog, &ScopeFilter::default());

        let by_id: BTreeMap<_, _> = report
            .items
            .iter()
            .map(|i| (i.resource_id.as_str(), i.kind))
            .collect();

        assert_eq!(by_id.get("ripgrep"), Some(&DriftKind::WrongManager));
        assert_eq!(by_id.get("git"), Some(&DriftKind::InSync));
        assert_eq!(by_id.get("python"), Some(&DriftKind::VersionMismatch));
    }
}
