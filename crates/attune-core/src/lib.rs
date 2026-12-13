pub mod catalog;
pub mod config;
pub mod discovery;
pub mod error;
pub mod executor;
pub mod ledger;
pub mod model;
pub mod planner;
pub mod reconcile;

pub use catalog::{CatalogEntry, ToolCatalog};
pub use config::{ConfigResolver, ManifestLayer, export_manifest_json_schema};
pub use discovery::DiscoveryEngine;
pub use error::{CoreError, CoreResult};
pub use executor::{ExecutionEvent, ExecutionReport, Executor, StepOutcomeStatus, StepResult};
pub use ledger::{LedgerEntry, LocalLedger};
pub use model::{
    CanonicalId, DependencyEdge, DesiredState, DiagnosticNote, DriftItem, DriftKind, DriftReport,
    ExecutionPlan, MachineSnapshot, ManagementOrigin, ManagementPolicy, MigrationStrategy,
    NoteSeverity, ObservedItem, PathShadow, PlanId, PlanStep, PrivilegeLevel, PrivilegeScope,
    ResourceId, ResourceKind, ResourceSpec, RiskLevel, RollbackHint, SCHEMA_VERSION, ScopeFilter,
    SkippedStep, StepAction, StepId, VersionConstraint,
};
pub use planner::Planner;
pub use reconcile::Reconciler;
