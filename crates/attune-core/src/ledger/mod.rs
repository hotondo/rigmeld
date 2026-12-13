use crate::error::{CoreError, CoreResult};
use crate::executor::ExecutionReport;
use crate::model::{ExecutionPlan, SCHEMA_VERSION};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::fs::{self, OpenOptions};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};

/// Append-only audit entry persisted after every applied plan.
///
/// INVARIANT: The ledger is strictly for auditability and diagnostics;
/// live machine discovery is always the single source of truth.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LedgerEntry {
    pub schema_version: u32,
    pub recorded_at: DateTime<Utc>,
    pub plan_id: uuid::Uuid,
    pub profile_name: String,
    pub dry_run: bool,
    pub succeeded: bool,
    pub step_count: usize,
    pub report: ExecutionReport,
}

#[derive(Debug, Clone)]
pub struct LocalLedger {
    path: PathBuf,
}

impl LocalLedger {
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self { path: path.into() }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Append an execution report as a single JSONL record.
    pub fn append(&self, plan: &ExecutionPlan, report: &ExecutionReport) -> CoreResult<()> {
        if let Some(parent) = self.path.parent() {
            fs::create_dir_all(parent).map_err(|e| CoreError::LedgerIo {
                path: parent.to_path_buf(),
                source: e,
            })?;
        }

        let entry = LedgerEntry {
            schema_version: SCHEMA_VERSION,
            recorded_at: Utc::now(),
            plan_id: plan.id,
            profile_name: plan.profile_name.clone(),
            dry_run: report.dry_run,
            succeeded: report.succeeded(),
            step_count: report.results.len(),
            report: report.clone(),
        };

        let mut file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.path)
            .map_err(|e| CoreError::LedgerIo {
                path: self.path.clone(),
                source: e,
            })?;

        let line = serde_json::to_string(&entry)
            .map_err(|e| CoreError::Other(format!("ledger serialize error: {e}")))?;

        writeln!(file, "{line}").map_err(|e| CoreError::LedgerIo {
            path: self.path.clone(),
            source: e,
        })?;

        Ok(())
    }

    /// Read all recorded audit entries (returns empty Vec if the ledger does not exist yet).
    pub fn read_all(&self) -> CoreResult<Vec<LedgerEntry>> {
        if !self.path.is_file() {
            return Ok(Vec::new());
        }
        let file = fs::File::open(&self.path).map_err(|e| CoreError::LedgerIo {
            path: self.path.clone(),
            source: e,
        })?;
        let reader = BufReader::new(file);
        let mut entries = Vec::new();
        for line in reader.lines() {
            let line = line.map_err(|e| CoreError::LedgerIo {
                path: self.path.clone(),
                source: e,
            })?;
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            if let Ok(entry) = serde_json::from_str::<LedgerEntry>(trimmed) {
                entries.push(entry);
            }
        }
        Ok(entries)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::ScopeFilter;
    use tempfile::TempDir;
    use uuid::Uuid;

    #[test]
    fn test_ledger_append_and_read() {
        let dir = TempDir::new().unwrap();
        let ledger = LocalLedger::new(dir.path().join("ledger.jsonl"));

        let plan_id = Uuid::new_v4();
        let plan = ExecutionPlan {
            schema_version: SCHEMA_VERSION,
            id: plan_id,
            created_at: Utc::now(),
            profile_name: "test".into(),
            scope: ScopeFilter::default(),
            steps: vec![],
            edges: vec![],
            skipped: vec![],
            requires_elevation: false,
        };
        let report = ExecutionReport {
            plan_id,
            profile_name: "test".into(),
            dry_run: false,
            started_at: Utc::now(),
            finished_at: Utc::now(),
            results: vec![],
        };

        ledger.append(&plan, &report).unwrap();
        let entries = ledger.read_all().unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].plan_id, plan_id);
        assert!(entries[0].succeeded);
    }
}
