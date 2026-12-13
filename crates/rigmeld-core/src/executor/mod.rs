use crate::catalog::ToolCatalog;
use crate::model::{
    DesiredState, ExecutionPlan, PlanStep, StepAction, StepId, VersionConstraint,
};
use rigmeld_provider_api::{
    DynProvider, InstallRequest, LockGroup, ManagerConfig, PackageRef, RuntimeContext,
    UninstallRequest, UpgradeRequest,
};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;
use tokio::sync::{Mutex, mpsc};
use tokio::task::JoinSet;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StepOutcomeStatus {
    Succeeded,
    Failed,
    Skipped,
    BlockedByDependency,
    ManualActionRequired,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StepResult {
    pub step_id: StepId,
    pub provider_id: String,
    pub status: StepOutcomeStatus,
    pub command: Option<String>,
    pub exit_code: Option<i32>,
    pub message: String,
    pub started_at: DateTime<Utc>,
    pub finished_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExecutionReport {
    pub plan_id: uuid::Uuid,
    pub profile_name: String,
    pub dry_run: bool,
    pub started_at: DateTime<Utc>,
    pub finished_at: DateTime<Utc>,
    pub results: Vec<StepResult>,
}

impl ExecutionReport {
    pub fn succeeded(&self) -> bool {
        self.results.iter().all(|r| {
            matches!(
                r.status,
                StepOutcomeStatus::Succeeded
                    | StepOutcomeStatus::Skipped
                    | StepOutcomeStatus::ManualActionRequired
            )
        })
    }
}

/// Live progress events streamed by the Executor (decoupled from CLI rendering).
#[derive(Debug, Clone)]
pub enum ExecutionEvent {
    StepStarted { step_id: StepId, provider_id: String },
    StepFinished(StepResult),
}

/// Lock pool enforcing `LockGroup` mutual exclusion across concurrent DAG tasks.
struct LockPool {
    windows_installer: Arc<Mutex<()>>,
    pacman_db: Arc<Mutex<()>>,
    provider_locks: Mutex<HashMap<String, Arc<Mutex<()>>>>,
}

impl LockPool {
    fn new() -> Self {
        Self {
            windows_installer: Arc::new(Mutex::new(())),
            pacman_db: Arc::new(Mutex::new(())),
            provider_locks: Mutex::new(HashMap::new()),
        }
    }

    async fn lock_for(&self, provider_id: &str, group: LockGroup) -> Option<Arc<Mutex<()>>> {
        match group {
            LockGroup::WindowsInstaller => Some(Arc::clone(&self.windows_installer)),
            LockGroup::PacmanDb => Some(Arc::clone(&self.pacman_db)),
            LockGroup::ProviderExclusive => {
                let mut map = self.provider_locks.lock().await;
                let lock = map
                    .entry(provider_id.to_string())
                    .or_insert_with(|| Arc::new(Mutex::new(())));
                Some(Arc::clone(lock))
            }
            LockGroup::ParallelSafe => None,
        }
    }
}

/// Lock-aware Concurrent DAG Executor & Post-Apply Verifier.
pub struct Executor {
    providers: BTreeMap<String, DynProvider>,
    catalog: ToolCatalog,
}

impl Executor {
    pub fn new(providers: BTreeMap<String, DynProvider>, catalog: ToolCatalog) -> Self {
        Self { providers, catalog }
    }

    pub async fn execute(
        &self,
        plan: &ExecutionPlan,
        desired: &DesiredState,
        ctx: &RuntimeContext,
        events: Option<mpsc::UnboundedSender<ExecutionEvent>>,
    ) -> ExecutionReport {
        let started_at = Utc::now();
        let lock_pool = Arc::new(LockPool::new());

        let step_map: HashMap<StepId, PlanStep> = plan
            .steps
            .iter()
            .map(|s| (s.id.clone(), s.clone()))
            .collect();

        // Build adjacency & dependency maps
        let mut prereqs: HashMap<StepId, HashSet<StepId>> = HashMap::new();
        for s in &plan.steps {
            prereqs.entry(s.id.clone()).or_default();
        }
        for edge in &plan.edges {
            prereqs
                .entry(edge.to.clone())
                .or_default()
                .insert(edge.from.clone());
        }

        let mut remaining: HashSet<StepId> = plan.steps.iter().map(|s| s.id.clone()).collect();
        let mut completed: HashMap<StepId, StepOutcomeStatus> = HashMap::new();
        let mut results: Vec<StepResult> = Vec::new();
        let mut in_flight: JoinSet<StepResult> = JoinSet::new();
        let mut spawned: HashSet<StepId> = HashSet::new();

        loop {
            // Propagate BlockedByDependency transitively until fixed point before spawning ready steps
            loop {
                let mut newly_blocked = Vec::new();
                for step_id in &remaining {
                    if spawned.contains(step_id) {
                        continue;
                    }
                    if let Some(deps) = prereqs.get(step_id) {
                        let has_failed_dep = deps.iter().any(|d| {
                            matches!(
                                completed.get(d),
                                Some(
                                    StepOutcomeStatus::Failed
                                        | StepOutcomeStatus::BlockedByDependency
                                )
                            )
                        });
                        if has_failed_dep {
                            newly_blocked.push(step_id.clone());
                        }
                    }
                }

                if newly_blocked.is_empty() {
                    break;
                }

                for step_id in newly_blocked {
                    remaining.remove(&step_id);
                    let provider_id = step_map
                        .get(&step_id)
                        .map(|s| s.provider_id.clone())
                        .unwrap_or_default();
                    let now = Utc::now();
                    let res = StepResult {
                        step_id: step_id.clone(),
                        provider_id,
                        status: StepOutcomeStatus::BlockedByDependency,
                        command: None,
                        exit_code: None,
                        message: "skipped because an upstream dependency failed".into(),
                        started_at: now,
                        finished_at: now,
                    };
                    if let Some(ref tx) = events {
                        let _ = tx.send(ExecutionEvent::StepFinished(res.clone()));
                    }
                    completed.insert(step_id, StepOutcomeStatus::BlockedByDependency);
                    results.push(res);
                }
            }

            // Spawn all ready steps whose prerequisites are all satisfied
            let ready: Vec<PlanStep> = remaining
                .iter()
                .filter(|id| !spawned.contains(*id))
                .filter(|id| {
                    prereqs
                        .get(*id)
                        .map(|deps| deps.iter().all(|d| completed.contains_key(d)))
                        .unwrap_or(true)
                })
                .filter_map(|id| step_map.get(id).cloned())
                .collect();

            for step in ready {
                spawned.insert(step.id.clone());
                let provider = self.providers.get(&step.provider_id).cloned();
                let mgr_cfg = desired
                    .managers
                    .get(&step.provider_id)
                    .cloned()
                    .unwrap_or_default();
                let ctx_clone = ctx.clone();
                let lock_pool_clone = Arc::clone(&lock_pool);
                let catalog_clone = self.catalog.clone();
                let events_clone = events.clone();

                in_flight.spawn(async move {
                    if let Some(ref tx) = events_clone {
                        let _ = tx.send(ExecutionEvent::StepStarted {
                            step_id: step.id.clone(),
                            provider_id: step.provider_id.clone(),
                        });
                    }
                    let res = execute_single_step(
                        step,
                        provider,
                        mgr_cfg,
                        ctx_clone,
                        lock_pool_clone,
                        catalog_clone,
                    )
                    .await;
                    if let Some(ref tx) = events_clone {
                        let _ = tx.send(ExecutionEvent::StepFinished(res.clone()));
                    }
                    res
                });
            }

            if in_flight.is_empty() {
                break;
            }

            if let Some(joined) = in_flight.join_next().await
                && let Ok(res) = joined {
                    remaining.remove(&res.step_id);
                    completed.insert(res.step_id.clone(), res.status.clone());
                    results.push(res);
                }
        }

        ExecutionReport {
            plan_id: plan.id,
            profile_name: plan.profile_name.clone(),
            dry_run: ctx.dry_run,
            started_at,
            finished_at: Utc::now(),
            results,
        }
    }
}

async fn execute_single_step(
    step: PlanStep,
    provider: Option<DynProvider>,
    mgr_cfg: ManagerConfig,
    ctx: RuntimeContext,
    lock_pool: Arc<LockPool>,
    catalog: ToolCatalog,
) -> StepResult {
    let started_at = Utc::now();

    if let StepAction::ManualCleanupHint {
        legacy_paths,
        reason,
        ..
    } = &step.action
    {
        let paths_str = if legacy_paths.is_empty() {
            "none detected".to_string()
        } else {
            legacy_paths
                .iter()
                .map(|p| p.display().to_string())
                .collect::<Vec<_>>()
                .join(", ")
        };
        return StepResult {
            step_id: step.id,
            provider_id: step.provider_id,
            status: StepOutcomeStatus::ManualActionRequired,
            command: None,
            exit_code: None,
            message: format!("{reason} (paths: {paths_str})"),
            started_at,
            finished_at: Utc::now(),
        };
    }

    let Some(prov) = provider else {
        return StepResult {
            step_id: step.id,
            provider_id: step.provider_id.clone(),
            status: StepOutcomeStatus::Failed,
            command: None,
            exit_code: None,
            message: format!("provider `{}` not registered", step.provider_id),
            started_at,
            finished_at: Utc::now(),
        };
    };

    // Acquire lock group mutex for mutating steps
    let needs_lock = matches!(
        step.action,
        StepAction::Install { .. }
            | StepAction::Upgrade { .. }
            | StepAction::Uninstall { .. }
            | StepAction::EnsureProviderPrerequisites { .. }
    );
    let lock_arc = if needs_lock {
        lock_pool
            .lock_for(prov.id(), prov.capabilities().lock_group)
            .await
    } else {
        None
    };
    let _guard = match lock_arc {
        Some(ref m) => Some(m.lock().await),
        None => None,
    };

    match step.action {
        StepAction::EnsureProviderPrerequisites { .. } => {
            match prov.ensure_prerequisites(&mgr_cfg, &ctx).await {
                Ok(()) => StepResult {
                    step_id: step.id,
                    provider_id: step.provider_id,
                    status: StepOutcomeStatus::Succeeded,
                    command: None,
                    exit_code: Some(0),
                    message: "provider prerequisites ensured".into(),
                    started_at,
                    finished_at: Utc::now(),
                },
                Err(e) => StepResult {
                    step_id: step.id,
                    provider_id: step.provider_id,
                    status: StepOutcomeStatus::Failed,
                    command: None,
                    exit_code: None,
                    message: e.to_string(),
                    started_at,
                    finished_at: Utc::now(),
                },
            }
        }

        StepAction::PreflightCheck { package_id, .. } => {
            if ctx.dry_run {
                return StepResult {
                    step_id: step.id,
                    provider_id: step.provider_id,
                    status: StepOutcomeStatus::Succeeded,
                    command: None,
                    exit_code: Some(0),
                    message: format!("[dry-run] preflight check for `{package_id}`"),
                    started_at,
                    finished_at: Utc::now(),
                };
            }
            match prov
                .check_available(&PackageRef::new(&package_id), &ctx)
                .await
            {
                Ok(avail) if avail.available => StepResult {
                    step_id: step.id,
                    provider_id: step.provider_id,
                    status: StepOutcomeStatus::Succeeded,
                    command: None,
                    exit_code: Some(0),
                    message: format!(
                        "preflight ok: `{package_id}` available{}",
                        avail
                            .latest_version
                            .map(|v| format!(" (latest: {v})"))
                            .unwrap_or_default()
                    ),
                    started_at,
                    finished_at: Utc::now(),
                },
                Ok(avail) => StepResult {
                    step_id: step.id,
                    provider_id: step.provider_id,
                    status: StepOutcomeStatus::Failed,
                    command: None,
                    exit_code: None,
                    message: format!(
                        "preflight failed: `{package_id}` unavailable ({})",
                        avail.detail.unwrap_or_default()
                    ),
                    started_at,
                    finished_at: Utc::now(),
                },
                Err(e) => StepResult {
                    step_id: step.id,
                    provider_id: step.provider_id,
                    status: StepOutcomeStatus::Failed,
                    command: None,
                    exit_code: None,
                    message: format!("preflight error: {e}"),
                    started_at,
                    finished_at: Utc::now(),
                },
            }
        }

        StepAction::Install {
            package_id,
            version,
            ..
        } => {
            let req = InstallRequest {
                package: PackageRef {
                    package_id,
                    version,
                    bucket_or_source: None,
                },
                allow_elevation: ctx.allow_elevation,
                dry_run: ctx.dry_run,
            };
            match prov.install(&req, &ctx).await {
                Ok(out) => StepResult {
                    step_id: step.id,
                    provider_id: step.provider_id,
                    status: StepOutcomeStatus::Succeeded,
                    command: Some(out.command),
                    exit_code: Some(out.exit_code),
                    message: if out.changed {
                        "installed successfully".into()
                    } else {
                        out.stdout
                    },
                    started_at,
                    finished_at: Utc::now(),
                },
                Err(e) => StepResult {
                    step_id: step.id,
                    provider_id: step.provider_id,
                    status: StepOutcomeStatus::Failed,
                    command: None,
                    exit_code: None,
                    message: e.to_string(),
                    started_at,
                    finished_at: Utc::now(),
                },
            }
        }

        StepAction::Upgrade {
            package_id,
            target_version,
            ..
        } => {
            let req = UpgradeRequest {
                package: PackageRef {
                    package_id,
                    version: target_version,
                    bucket_or_source: None,
                },
                allow_elevation: ctx.allow_elevation,
                dry_run: ctx.dry_run,
            };
            match prov.upgrade(&req, &ctx).await {
                Ok(out) => StepResult {
                    step_id: step.id,
                    provider_id: step.provider_id,
                    status: StepOutcomeStatus::Succeeded,
                    command: Some(out.command),
                    exit_code: Some(out.exit_code),
                    message: if out.changed {
                        "upgraded successfully".into()
                    } else {
                        out.stdout
                    },
                    started_at,
                    finished_at: Utc::now(),
                },
                Err(e) => StepResult {
                    step_id: step.id,
                    provider_id: step.provider_id,
                    status: StepOutcomeStatus::Failed,
                    command: None,
                    exit_code: None,
                    message: e.to_string(),
                    started_at,
                    finished_at: Utc::now(),
                },
            }
        }

        StepAction::Uninstall { package_id, .. } => {
            let req = UninstallRequest {
                package: PackageRef::new(package_id),
                allow_elevation: ctx.allow_elevation,
                dry_run: ctx.dry_run,
            };
            match prov.uninstall(&req, &ctx).await {
                Ok(out) => StepResult {
                    step_id: step.id,
                    provider_id: step.provider_id,
                    status: StepOutcomeStatus::Succeeded,
                    command: Some(out.command),
                    exit_code: Some(out.exit_code),
                    message: if out.changed {
                        "uninstalled successfully".into()
                    } else {
                        out.stdout
                    },
                    started_at,
                    finished_at: Utc::now(),
                },
                Err(e) => StepResult {
                    step_id: step.id,
                    provider_id: step.provider_id,
                    status: StepOutcomeStatus::Failed,
                    command: None,
                    exit_code: None,
                    message: e.to_string(),
                    started_at,
                    finished_at: Utc::now(),
                },
            }
        }

        StepAction::Verify {
            resource_id,
            expected_manager,
            expected_version,
        } => {
            if ctx.dry_run {
                return StepResult {
                    step_id: step.id,
                    provider_id: step.provider_id,
                    status: StepOutcomeStatus::Succeeded,
                    command: None,
                    exit_code: Some(0),
                    message: format!("[dry-run] would verify `{resource_id}` via `{expected_manager}`"),
                    started_at,
                    finished_at: Utc::now(),
                };
            }
            match prov.list_installed(&ctx).await {
                Ok(pkgs) => {
                    let matched = pkgs.iter().find(|p| {
                        catalog
                            .reverse_resolve_package(prov.id(), &p.package_id)
                            .as_deref()
                            == Some(resource_id.as_str())
                            || p.package_id.eq_ignore_ascii_case(&resource_id)
                    });
                    match matched {
                        Some(pkg) => {
                            if let Some(ref want) = expected_version {
                                let constraint = VersionConstraint::new(want);
                                if let Some(ref got) = pkg.version
                                    && !constraint.matches(got) {
                                        return StepResult {
                                            step_id: step.id,
                                            provider_id: step.provider_id,
                                            status: StepOutcomeStatus::Failed,
                                            command: None,
                                            exit_code: None,
                                            message: format!(
                                                "verification failed: `{resource_id}` has version `{got}`, expected `{want}`"
                                            ),
                                            started_at,
                                            finished_at: Utc::now(),
                                        };
                                    }
                            }
                            StepResult {
                                step_id: step.id,
                                provider_id: step.provider_id,
                                status: StepOutcomeStatus::Succeeded,
                                command: None,
                                exit_code: Some(0),
                                message: format!(
                                    "verified `{resource_id}` via `{expected_manager}` (version: {})",
                                    pkg.version.as_deref().unwrap_or("unknown")
                                ),
                                started_at,
                                finished_at: Utc::now(),
                            }
                        }
                        None => StepResult {
                            step_id: step.id,
                            provider_id: step.provider_id,
                            status: StepOutcomeStatus::Failed,
                            command: None,
                            exit_code: None,
                            message: format!(
                                "verification failed: `{resource_id}` not found in `{expected_manager}` inventory"
                            ),
                            started_at,
                            finished_at: Utc::now(),
                        },
                    }
                }
                Err(e) => StepResult {
                    step_id: step.id,
                    provider_id: step.provider_id,
                    status: StepOutcomeStatus::Failed,
                    command: None,
                    exit_code: None,
                    message: format!("verification probe error: {e}"),
                    started_at,
                    finished_at: Utc::now(),
                },
            }
        }

        StepAction::ManualCleanupHint { .. } => unreachable!(),
    }
}
