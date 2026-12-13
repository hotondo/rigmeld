use crate::OutputFormat;
use rigmeld_core::{
    DriftKind, DriftReport, ExecutionPlan, ExecutionReport, MachineSnapshot, PrivilegeLevel,
    StepAction, StepOutcomeStatus,
};
use comfy_table::{Cell, Color, ContentArrangement, Table, presets::UTF8_FULL_CONDENSED};
use console::style;

pub fn render_snapshot(snapshot: &MachineSnapshot, format: OutputFormat) -> String {
    match format {
        OutputFormat::Json => serde_json::to_string_pretty(snapshot).unwrap_or_default(),
        OutputFormat::Compact => {
            let mut out = String::new();
            let avail: Vec<&str> = snapshot
                .providers
                .iter()
                .filter(|p| p.available)
                .map(|p| p.provider_id.as_str())
                .collect();
            out.push_str(&format!(
                "platform={:?} elevated={} providers=[{}] items={} shadows={}\n",
                snapshot.platform,
                snapshot.is_elevated,
                avail.join(","),
                snapshot.items.len(),
                snapshot.path_shadows.len()
            ));
            for item in &snapshot.items {
                out.push_str(&format!(
                    "{}\t{}\t{}\tactive={}\n",
                    item.canonical_id.as_deref().unwrap_or(&item.raw_name),
                    item.installed_version.as_deref().unwrap_or("-"),
                    item.origin.label(),
                    item.is_active_on_path
                ));
            }
            out
        }
        OutputFormat::Pretty => {
            let mut out = String::new();
            out.push_str(&format!(
                "{} {:?} (elevated: {})\n\n",
                style("Machine Snapshot:").bold().cyan(),
                snapshot.platform,
                snapshot.is_elevated
            ));

            let mut prov_table = Table::new();
            prov_table
                .load_preset(UTF8_FULL_CONDENSED)
                .set_content_arrangement(ContentArrangement::Dynamic)
                .set_header(vec!["Provider", "Status", "Version", "Executable"]);

            for p in &snapshot.providers {
                let status_cell = if p.available {
                    Cell::new("available").fg(Color::Green)
                } else {
                    Cell::new("not found").fg(Color::DarkGrey)
                };
                prov_table.add_row(vec![
                    Cell::new(&p.provider_id),
                    status_cell,
                    Cell::new(p.version.as_deref().unwrap_or("-")),
                    Cell::new(
                        p.executable_path
                            .as_ref()
                            .map(|e| e.display().to_string())
                            .unwrap_or_else(|| "-".into()),
                    ),
                ]);
            }
            out.push_str(&prov_table.to_string());
            out.push_str("\n\n");

            if !snapshot.items.is_empty() {
                let mut item_table = Table::new();
                item_table
                    .load_preset(UTF8_FULL_CONDENSED)
                    .set_content_arrangement(ContentArrangement::Dynamic)
                    .set_header(vec!["Canonical ID", "Raw Name", "Version", "Origin", "On PATH"]);

                for item in &snapshot.items {
                    item_table.add_row(vec![
                        Cell::new(item.canonical_id.as_deref().unwrap_or("-")),
                        Cell::new(&item.raw_name),
                        Cell::new(item.installed_version.as_deref().unwrap_or("-")),
                        Cell::new(item.origin.label()),
                        Cell::new(if item.is_active_on_path { "yes" } else { "no" }),
                    ]);
                }
                out.push_str(&item_table.to_string());
                out.push('\n');
            }

            if !snapshot.path_shadows.is_empty() {
                out.push_str(&format!(
                    "\n{}\n",
                    style("PATH Shadowing Warnings:").bold().yellow()
                ));
                for sh in &snapshot.path_shadows {
                    out.push_str(&format!(
                        "  - {} (`{}`): {} ({}) shadows {} ({})\n",
                        sh.canonical_id,
                        sh.binary_name,
                        sh.winning_path.display(),
                        sh.winning_origin.label(),
                        sh.shadowed_path.display(),
                        sh.shadowed_origin.label()
                    ));
                }
            }

            out
        }
    }
}

pub fn render_drift(report: &DriftReport, format: OutputFormat) -> String {
    match format {
        OutputFormat::Json => serde_json::to_string_pretty(report).unwrap_or_default(),
        OutputFormat::Compact => {
            let mut out = String::new();
            for item in &report.items {
                out.push_str(&format!(
                    "{}\t{:?}\ttarget={}\n",
                    item.resource_id,
                    item.kind,
                    item.resolved_manager.as_deref().unwrap_or("-")
                ));
            }
            out
        }
        OutputFormat::Pretty => {
            let mut out = String::new();
            out.push_str(&format!(
                "{} profile `{}`\n\n",
                style("Drift Report:").bold().cyan(),
                report.profile_name
            ));

            let mut table = Table::new();
            table
                .load_preset(UTF8_FULL_CONDENSED)
                .set_content_arrangement(ContentArrangement::Dynamic)
                .set_header(vec!["Resource", "Status", "Target Manager", "Observed", "Notes"]);

            for item in &report.items {
                let kind_cell = match item.kind {
                    DriftKind::InSync => Cell::new("in_sync").fg(Color::Green),
                    DriftKind::Missing => Cell::new("missing").fg(Color::Yellow),
                    DriftKind::WrongManager => Cell::new("wrong_manager").fg(Color::Magenta),
                    DriftKind::Duplicate => Cell::new("duplicate").fg(Color::Red),
                    DriftKind::Shadowed => Cell::new("shadowed").fg(Color::Yellow),
                    DriftKind::VersionMismatch | DriftKind::Outdated => {
                        Cell::new("version_mismatch").fg(Color::Yellow)
                    }
                    DriftKind::Unmanaged => Cell::new("unmanaged").fg(Color::Cyan),
                    DriftKind::Untracked => Cell::new("untracked").fg(Color::DarkGrey),
                    DriftKind::ShouldBeAbsent => Cell::new("should_be_absent").fg(Color::Red),
                };

                let observed_str = if item.observed.is_empty() {
                    "-".to_string()
                } else {
                    item.observed
                        .iter()
                        .map(|o| {
                            format!(
                                "{} ({})",
                                o.origin.label(),
                                o.installed_version.as_deref().unwrap_or("?")
                            )
                        })
                        .collect::<Vec<_>>()
                        .join(", ")
                };

                let notes_str = item
                    .notes
                    .iter()
                    .map(|n| n.message.as_str())
                    .collect::<Vec<_>>()
                    .join("; ");

                table.add_row(vec![
                    Cell::new(&item.resource_id),
                    kind_cell,
                    Cell::new(item.resolved_manager.as_deref().unwrap_or("-")),
                    Cell::new(observed_str),
                    Cell::new(notes_str),
                ]);
            }

            out.push_str(&table.to_string());
            out.push('\n');
            out
        }
    }
}

pub fn render_plan(plan: &ExecutionPlan, format: OutputFormat) -> String {
    match format {
        OutputFormat::Json => serde_json::to_string_pretty(plan).unwrap_or_default(),
        OutputFormat::Compact => {
            let mut out = String::new();
            out.push_str(&format!(
                "plan_id={} steps={} skipped={} elevation={}\n",
                plan.id,
                plan.steps.len(),
                plan.skipped.len(),
                plan.requires_elevation
            ));
            for step in &plan.steps {
                out.push_str(&format!(
                    "{}\t{}\t{:?}\t{}\n",
                    step.id,
                    step.provider_id,
                    step.privilege,
                    describe_action(&step.action)
                ));
            }
            out
        }
        OutputFormat::Pretty => {
            let mut out = String::new();
            out.push_str(&format!(
                "{} profile `{}` (elevation required: {})\n\n",
                style("Execution Plan:").bold().cyan(),
                plan.profile_name,
                plan.requires_elevation
            ));

            if plan.steps.is_empty() {
                out.push_str(&format!("{}\n", style("Everything is in sync. Nothing to do.").green()));
            } else {
                let mut table = Table::new();
                table
                    .load_preset(UTF8_FULL_CONDENSED)
                    .set_content_arrangement(ContentArrangement::Dynamic)
                    .set_header(vec!["#", "Step ID", "Provider", "Action", "Privilege", "Risk"]);

                for (idx, step) in plan.steps.iter().enumerate() {
                    let priv_cell = match step.privilege {
                        PrivilegeLevel::User => Cell::new("user").fg(Color::Green),
                        PrivilegeLevel::Elevated => Cell::new("elevated").fg(Color::Red),
                    };
                    table.add_row(vec![
                        Cell::new(idx + 1),
                        Cell::new(&step.id),
                        Cell::new(&step.provider_id),
                        Cell::new(describe_action(&step.action)),
                        priv_cell,
                        Cell::new(format!("{:?}", step.risk).to_lowercase()),
                    ]);
                }
                out.push_str(&table.to_string());
                out.push('\n');
            }

            if !plan.skipped.is_empty() {
                out.push_str(&format!(
                    "\n{}\n",
                    style("Skipped Steps:").bold().yellow()
                ));
                for sk in &plan.skipped {
                    out.push_str(&format!(
                        "  - {} ({}): {}\n",
                        sk.resource_id, sk.provider_id, sk.reason
                    ));
                }
            }
            out
        }
    }
}

pub fn render_execution_report(report: &ExecutionReport, format: OutputFormat) -> String {
    match format {
        OutputFormat::Json => serde_json::to_string_pretty(report).unwrap_or_default(),
        OutputFormat::Compact => {
            let mut out = String::new();
            for r in &report.results {
                out.push_str(&format!(
                    "{}\t{:?}\t{}\n",
                    r.step_id, r.status, r.message
                ));
            }
            out
        }
        OutputFormat::Pretty => {
            let mut out = String::new();
            out.push_str(&format!(
                "\n{} (dry_run: {}, succeeded: {})\n",
                style("Execution Summary:").bold().cyan(),
                report.dry_run,
                report.succeeded()
            ));

            let mut table = Table::new();
            table
                .load_preset(UTF8_FULL_CONDENSED)
                .set_content_arrangement(ContentArrangement::Dynamic)
                .set_header(vec!["Step ID", "Provider", "Status", "Detail"]);

            for r in &report.results {
                let status_cell = match r.status {
                    StepOutcomeStatus::Succeeded => Cell::new("ok").fg(Color::Green),
                    StepOutcomeStatus::Failed => Cell::new("failed").fg(Color::Red),
                    StepOutcomeStatus::Skipped => Cell::new("skipped").fg(Color::DarkGrey),
                    StepOutcomeStatus::BlockedByDependency => Cell::new("blocked").fg(Color::Yellow),
                    StepOutcomeStatus::ManualActionRequired => {
                        Cell::new("manual_action").fg(Color::Cyan)
                    }
                };
                table.add_row(vec![
                    Cell::new(&r.step_id),
                    Cell::new(&r.provider_id),
                    status_cell,
                    Cell::new(&r.message),
                ]);
            }
            out.push_str(&table.to_string());
            out.push('\n');
            out
        }
    }
}

fn describe_action(action: &StepAction) -> String {
    match action {
        StepAction::EnsureProviderPrerequisites { provider_id } => {
            format!("ensure prerequisites for `{provider_id}`")
        }
        StepAction::PreflightCheck { package_id, .. } => format!("preflight check `{package_id}`"),
        StepAction::Install {
            package_id,
            version,
            ..
        } => match version {
            Some(v) => format!("install `{package_id}` ({v})"),
            None => format!("install `{package_id}`"),
        },
        StepAction::Upgrade {
            package_id,
            target_version,
            ..
        } => match target_version {
            Some(v) => format!("upgrade `{package_id}` -> {v}"),
            None => format!("upgrade `{package_id}`"),
        },
        StepAction::Uninstall { package_id, .. } => format!("uninstall `{package_id}`"),
        StepAction::Verify {
            resource_id,
            expected_manager,
            ..
        } => format!("verify `{resource_id}` via `{expected_manager}`"),
        StepAction::ManualCleanupHint { resource_id, .. } => {
            format!("manual cleanup hint for `{resource_id}`")
        }
    }
}
