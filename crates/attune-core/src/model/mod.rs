use attune_platform::{DiscoveredBinary, SystemApp};
use attune_provider_api::{ManagerConfig, Platform, ProviderStatus};
use chrono::{DateTime, Utc};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::PathBuf;
use uuid::Uuid;

pub const SCHEMA_VERSION: u32 = 1;

pub type ResourceId = String;
pub type CanonicalId = String;
pub type PlanId = Uuid;
pub type StepId = String;

/// Resource kinds modeled by the core engine.
/// `Package` is the first-class v0.1 resource; future kinds (ConfigFile, EnvVar, ShellInit)
/// plug into the same pipeline without breaking the model.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ResourceKind {
    #[default]
    Package,
}

/// Brownfield management policy declared on each resource.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ManagementPolicy {
    /// Must be installed and managed by the resolved target manager.
    #[default]
    Managed,
    /// Accept if present via any manager or preinstalled; install via fallback only if absent.
    Adopt,
    /// Lock current version/manager and suppress upgrade actions.
    Pin,
    /// Explicitly acknowledge and exclude from drift/unmanaged reports.
    Ignore,
    /// Ensure the tool is NOT installed.
    Absent,
}

/// Desired version constraint (exact, major/minor prefix, or semver range).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(transparent)]
pub struct VersionConstraint(pub String);

impl VersionConstraint {
    pub fn new(v: impl Into<String>) -> Self {
        Self(v.into())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Check whether an installed version string satisfies this constraint.
    /// Supports exact match, major/minor prefix (e.g. "3.12" matches "3.12.7", "22" matches "22.11.0"),
    /// and semver ranges (e.g. ">=14.0.0", "^1.2").
    pub fn matches(&self, installed: &str) -> bool {
        let want = self.0.trim().trim_start_matches('v');
        let got = installed.trim().trim_start_matches('v');

        if want.is_empty() || want == "*" || want == "latest" {
            return true;
        }
        if got == want {
            return true;
        }
        // Prefix match for major or major.minor (e.g. "3.12" -> "3.12.4", "22" -> "22.1.0")
        if got.starts_with(want) {
            if let Some(next_ch) = got[want.len()..].chars().next() {
                if next_ch == '.' || next_ch == '-' || next_ch == '+' {
                    return true;
                }
            }
        }
        // Only treat as a semver range when explicit range operators are present
        let has_range_op = want.contains(['^', '~', '>', '<', '=', ',', '*']);
        if has_range_op {
            if let (Ok(req), Ok(ver)) = (semver::VersionReq::parse(want), parse_loose_semver(got)) {
                return req.matches(&ver);
            }
        }
        false
    }
}

fn parse_loose_semver(s: &str) -> Result<semver::Version, semver::Error> {
    if let Ok(v) = semver::Version::parse(s) {
        return Ok(v);
    }
    let core = s.split(['-', '+']).next().unwrap_or(s);
    let parts: Vec<&str> = core.split('.').collect();
    let normalized = match parts.len() {
        1 => format!("{}.0.0", parts[0]),
        2 => format!("{}.{}.0", parts[0], parts[1]),
        _ => parts[..3].join("."),
    };
    semver::Version::parse(&normalized)
}

/// Declarative specification of a desired resource after layered config resolution.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResourceSpec {
    pub id: ResourceId,
    pub kind: ResourceKind,
    pub groups: Vec<String>,
    pub policy: ManagementPolicy,
    pub preferred_manager: Option<String>,
    pub version: Option<VersionConstraint>,
    pub manager_overrides: BTreeMap<String, String>,
    pub enabled: bool,
}

/// Fully resolved desired state produced by the Config & Profile Resolver.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DesiredState {
    pub schema_version: u32,
    pub profile_name: String,
    pub platform: Platform,
    pub allow_elevation: bool,
    pub manager_priority: Vec<String>,
    pub managers: BTreeMap<String, ManagerConfig>,
    pub resources: BTreeMap<ResourceId, ResourceSpec>,
}

/// Origin / provenance of an observed item on the machine.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ManagementOrigin {
    Provider { provider_id: String, package_id: String },
    SystemEnterprise { display_name: String },
    Manual { path: PathBuf },
    Unknown,
}

impl ManagementOrigin {
    pub fn provider_id(&self) -> Option<&str> {
        match self {
            ManagementOrigin::Provider { provider_id, .. } => Some(provider_id.as_str()),
            _ => None,
        }
    }

    pub fn label(&self) -> String {
        match self {
            ManagementOrigin::Provider { provider_id, .. } => provider_id.clone(),
            ManagementOrigin::SystemEnterprise { .. } => "unmanaged (system/enterprise)".into(),
            ManagementOrigin::Manual { .. } => "manual".into(),
            ManagementOrigin::Unknown => "unknown".into(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PrivilegeScope {
    User,
    System,
    Unknown,
}

/// A single observed tool/package instance on the live machine.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ObservedItem {
    pub canonical_id: Option<CanonicalId>,
    pub raw_name: String,
    pub installed_version: Option<String>,
    pub origin: ManagementOrigin,
    pub binary_paths: Vec<PathBuf>,
    pub is_active_on_path: bool,
    pub install_scope: PrivilegeScope,
}

/// Path shadowing record when a non-preferred binary precedes the managed binary on PATH.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PathShadow {
    pub canonical_id: CanonicalId,
    pub binary_name: String,
    pub winning_path: PathBuf,
    pub winning_origin: ManagementOrigin,
    pub shadowed_path: PathBuf,
    pub shadowed_origin: ManagementOrigin,
}

/// Immutable, versioned, JSON-serializable snapshot of live machine state.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MachineSnapshot {
    pub schema_version: u32,
    pub captured_at: DateTime<Utc>,
    pub platform: Platform,
    pub is_elevated: bool,
    pub providers: Vec<ProviderStatus>,
    pub items: Vec<ObservedItem>,
    pub path_binaries: Vec<DiscoveredBinary>,
    pub system_apps: Vec<SystemApp>,
    pub path_shadows: Vec<PathShadow>,
}

/// Classification of drift between DesiredState and MachineSnapshot.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DriftKind {
    InSync,
    Missing,
    Outdated,
    VersionMismatch,
    WrongManager,
    Duplicate,
    Shadowed,
    Unmanaged,
    Untracked,
    ShouldBeAbsent,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiagnosticNote {
    pub severity: NoteSeverity,
    pub message: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NoteSeverity {
    Info,
    Warning,
    Error,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DriftItem {
    pub resource_id: ResourceId,
    pub kind: DriftKind,
    pub desired: Option<ResourceSpec>,
    pub resolved_manager: Option<String>,
    pub observed: Vec<ObservedItem>,
    pub notes: Vec<DiagnosticNote>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DriftReport {
    pub schema_version: u32,
    pub generated_at: DateTime<Utc>,
    pub profile_name: String,
    pub items: Vec<DriftItem>,
}

impl DriftReport {
    pub fn has_drift(&self) -> bool {
        self.items.iter().any(|i| i.kind != DriftKind::InSync)
    }
}

/// Scope filter for selective commands (`--group`, `--manager`, `--tool`, `--user-only`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScopeFilter {
    pub tools: Vec<String>,
    pub groups: Vec<String>,
    pub managers: Vec<String>,
    pub user_only: bool,
}

impl ScopeFilter {
    pub fn is_empty(&self) -> bool {
        self.tools.is_empty()
            && self.groups.is_empty()
            && self.managers.is_empty()
            && !self.user_only
    }

    pub fn matches_resource(&self, spec: &ResourceSpec, resolved_manager: Option<&str>) -> bool {
        if !self.tools.is_empty() && !self.tools.iter().any(|t| t == &spec.id) {
            return false;
        }
        if !self.groups.is_empty()
            && !self.groups.iter().any(|g| spec.groups.iter().any(|sg| sg == g))
        {
            return false;
        }
        if !self.managers.is_empty() {
            let mgr = resolved_manager.or(spec.preferred_manager.as_deref());
            if !mgr.is_some_and(|m| self.managers.iter().any(|fm| fm == m)) {
                return false;
            }
        }
        true
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PrivilegeLevel {
    User,
    Elevated,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RiskLevel {
    Safe,
    Moderate,
    Destructive,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MigrationStrategy {
    InstallFirst,
    UninstallFirst,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum StepAction {
    EnsureProviderPrerequisites {
        provider_id: String,
    },
    PreflightCheck {
        resource_id: ResourceId,
        package_id: String,
    },
    Install {
        resource_id: ResourceId,
        package_id: String,
        version: Option<String>,
    },
    Upgrade {
        resource_id: ResourceId,
        package_id: String,
        target_version: Option<String>,
    },
    Uninstall {
        resource_id: ResourceId,
        package_id: String,
    },
    Verify {
        resource_id: ResourceId,
        expected_manager: String,
        expected_version: Option<String>,
    },
    ManualCleanupHint {
        resource_id: ResourceId,
        legacy_paths: Vec<PathBuf>,
        reason: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RollbackHint {
    pub description: String,
    pub recovery_command: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlanStep {
    pub id: StepId,
    pub action: StepAction,
    pub provider_id: String,
    pub privilege: PrivilegeLevel,
    pub risk: RiskLevel,
    pub rollback: Option<RollbackHint>,
    pub migration_strategy: Option<MigrationStrategy>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DependencyEdge {
    pub from: StepId,
    pub to: StepId,
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkippedStep {
    pub resource_id: ResourceId,
    pub provider_id: String,
    pub reason: String,
}

/// Versioned, serializable Execution DAG produced by the Planner.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExecutionPlan {
    pub schema_version: u32,
    pub id: PlanId,
    pub created_at: DateTime<Utc>,
    pub profile_name: String,
    pub scope: ScopeFilter,
    pub steps: Vec<PlanStep>,
    pub edges: Vec<DependencyEdge>,
    pub skipped: Vec<SkippedStep>,
    pub requires_elevation: bool,
}

impl ExecutionPlan {
    pub fn is_empty(&self) -> bool {
        self.steps.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_version_constraint_matching() {
        assert!(VersionConstraint::new("3.12").matches("3.12.7"));
        assert!(VersionConstraint::new("3.12").matches("3.12"));
        assert!(!VersionConstraint::new("3.12").matches("3.11.9"));
        assert!(!VersionConstraint::new("3.12").matches("3.120.0"));
        assert!(VersionConstraint::new("22").matches("v22.14.0"));
        assert!(VersionConstraint::new(">=14.0.0").matches("14.1.1"));
        assert!(!VersionConstraint::new(">=15.0.0").matches("14.1.1"));
    }
}
