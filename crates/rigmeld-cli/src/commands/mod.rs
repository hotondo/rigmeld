use crate::render::{
    render_drift, render_execution_report, render_plan, render_snapshot,
};
use crate::{Cli, Commands, OutputFormat, ScopeArgs};
use rigmeld_core::{
    ConfigResolver, DesiredState, DiscoveryEngine, ExecutionEvent, Executor, LocalLedger,
    ManagementPolicy, Planner, Reconciler, ResourceKind, ResourceSpec, SCHEMA_VERSION, ScopeFilter,
    ToolCatalog, export_manifest_json_schema,
};
use rigmeld_platform::{RigmeldPaths, NativeOsProbe};
use rigmeld_provider_api::{Platform, RuntimeContext, TokioCommandRunner};
use rigmeld_providers::{provider_map, providers_for_platform};
use console::style;
use indicatif::{ProgressBar, ProgressStyle};
use miette::{IntoDiagnostic, Result, miette};
use std::collections::BTreeMap;
use std::io::{self, Write};
use std::path::PathBuf;
use std::sync::Arc;
use tokio::sync::mpsc;

pub async fn dispatch(cli: Cli) -> Result<()> {
    let paths = RigmeldPaths::resolve();
    let mut catalog = ToolCatalog::builtin()?;
    let _ = catalog.load_overlay_dir(&paths.user_catalog_dir());

    let platform = Platform::current();
    let runner = Arc::new(TokioCommandRunner);
    let os_probe = Arc::new(NativeOsProbe::new(runner.clone()));
    let providers = providers_for_platform(platform);
    let prov_map = provider_map(providers.clone());
    let discovery = DiscoveryEngine::new(providers, os_probe);

    match cli.command {
        Commands::Schema => {
            println!("{}", export_manifest_json_schema());
            Ok(())
        }

        Commands::Inspect { snapshot_out } => {
            let ctx = RuntimeContext::new(runner).with_platform(platform);
            let snapshot = discovery.discover(&catalog, &ctx, &[]).await;
            if let Some(out_path) = snapshot_out {
                let json = serde_json::to_string_pretty(&snapshot).into_diagnostic()?;
                std::fs::write(&out_path, json).into_diagnostic()?;
                eprintln!("Wrote snapshot to {}", out_path.display());
            }
            print!("{}", render_snapshot(&snapshot, cli.output));
            Ok(())
        }

        Commands::Status { scope } => {
            let desired = ConfigResolver::load_file(&scope.config, platform, &catalog)?;
            let ctx = RuntimeContext::new(runner)
                .with_platform(platform)
                .with_elevation(desired.allow_elevation && !scope.user_only);
            let snapshot = discovery.discover(&catalog, &ctx, &[]).await;
            let filter = to_scope_filter(&scope);
            let drift = Reconciler::reconcile(&desired, &snapshot, &catalog, &filter);
            print!("{}", render_drift(&drift, cli.output));
            Ok(())
        }

        Commands::Plan { scope } => {
            let desired = ConfigResolver::load_file(&scope.config, platform, &catalog)?;
            let ctx = RuntimeContext::new(runner)
                .with_platform(platform)
                .with_elevation(desired.allow_elevation && !scope.user_only);
            let snapshot = discovery.discover(&catalog, &ctx, &[]).await;
            let filter = to_scope_filter(&scope);
            let drift = Reconciler::reconcile(&desired, &snapshot, &catalog, &filter);
            let plan =
                Planner::build_plan(&desired, &snapshot, &drift, &catalog, &prov_map, &filter)?;
            print!("{}", render_plan(&plan, cli.output));
            Ok(())
        }

        Commands::Apply {
            scope,
            dry_run,
            yes,
        } => {
            let desired = ConfigResolver::load_file(&scope.config, platform, &catalog)?;
            let allow_elev = desired.allow_elevation && !scope.user_only;
            let ctx = RuntimeContext::new(runner)
                .with_platform(platform)
                .with_elevation(allow_elev)
                .with_dry_run(dry_run);

            let snapshot = discovery.discover(&catalog, &ctx, &[]).await;
            let filter = to_scope_filter(&scope);
            let drift = Reconciler::reconcile(&desired, &snapshot, &catalog, &filter);
            let plan =
                Planner::build_plan(&desired, &snapshot, &drift, &catalog, &prov_map, &filter)?;

            if !matches!(cli.output, OutputFormat::Json) {
                print!("{}", render_plan(&plan, cli.output));
            }

            if plan.is_empty() {
                if matches!(cli.output, OutputFormat::Json) {
                    print!("{}", render_plan(&plan, cli.output));
                }
                return Ok(());
            }

            if !dry_run && !yes && !confirm("Proceed with execution plan?")? {
                eprintln!("Aborted without changes.");
                return Ok(());
            }

            let executor = Executor::new(prov_map, catalog);
            let (tx, mut rx) = mpsc::unbounded_channel::<ExecutionEvent>();
            let print_events = !matches!(cli.output, OutputFormat::Json);
            let pb = if print_events {
                let bar = ProgressBar::new(plan.steps.len() as u64);
                bar.set_style(
                    ProgressStyle::with_template("{spinner:.cyan} [{pos}/{len}] {msg}")
                        .unwrap_or_else(|_| ProgressStyle::default_bar()),
                );
                Some(bar)
            } else {
                None
            };
            let printer = tokio::spawn(async move {
                while let Some(ev) = rx.recv().await {
                    if !print_events {
                        continue;
                    }
                    match ev {
                        ExecutionEvent::StepStarted {
                            step_id,
                            provider_id,
                        } => {
                            if let Some(ref bar) = pb {
                                bar.set_message(format!("{step_id} ({provider_id})"));
                            }
                        }
                        ExecutionEvent::StepFinished(res) => {
                            if let Some(ref bar) = pb {
                                bar.inc(1);
                                bar.println(format!(
                                    "{} {} -> {:?}: {}",
                                    style("✓").green(),
                                    res.step_id,
                                    res.status,
                                    res.message
                                ));
                            }
                        }
                    }
                }
                if let Some(ref bar) = pb {
                    bar.finish_and_clear();
                }
            });

            let report = executor.execute(&plan, &desired, &ctx, Some(tx)).await;
            let _ = printer.await;

            if !dry_run {
                let ledger = LocalLedger::new(paths.ledger_path());
                ledger.append(&plan, &report)?;
            }

            print!("{}", render_execution_report(&report, cli.output));
            if !report.succeeded() {
                return Err(miette!("one or more execution steps failed"));
            }
            Ok(())
        }

        Commands::Migrate {
            tool,
            to_manager,
            config,
            allow_elevation,
            dry_run,
            yes,
        } => {
            let canonical_tool = catalog.normalize_id(&tool);
            let mut desired = if let Some(cfg_path) = config {
                ConfigResolver::load_file(&cfg_path, platform, &catalog)?
            } else {
                DesiredState {
                    schema_version: SCHEMA_VERSION,
                    profile_name: "adhoc-migration".into(),
                    platform,
                    allow_elevation,
                    manager_priority: vec![to_manager.clone()],
                    managers: BTreeMap::new(),
                    resources: BTreeMap::new(),
                }
            };

            desired.allow_elevation = desired.allow_elevation || allow_elevation;
            desired
                .resources
                .entry(canonical_tool.clone())
                .and_modify(|r| {
                    r.preferred_manager = Some(to_manager.clone());
                    r.policy = ManagementPolicy::Managed;
                })
                .or_insert(ResourceSpec {
                    id: canonical_tool.clone(),
                    kind: ResourceKind::Package,
                    groups: vec![],
                    policy: ManagementPolicy::Managed,
                    preferred_manager: Some(to_manager.clone()),
                    version: None,
                    manager_overrides: BTreeMap::new(),
                    enabled: true,
                });

            let filter = ScopeFilter {
                tools: vec![canonical_tool],
                ..Default::default()
            };

            let ctx = RuntimeContext::new(runner)
                .with_platform(platform)
                .with_elevation(desired.allow_elevation)
                .with_dry_run(dry_run);

            let snapshot = discovery.discover(&catalog, &ctx, &[]).await;
            let drift = Reconciler::reconcile(&desired, &snapshot, &catalog, &filter);
            let plan =
                Planner::build_plan(&desired, &snapshot, &drift, &catalog, &prov_map, &filter)?;

            if !matches!(cli.output, OutputFormat::Json) {
                print!("{}", render_plan(&plan, cli.output));
            }
            if plan.is_empty() {
                return Ok(());
            }
            if !dry_run && !yes && !confirm("Execute migration plan?")? {
                eprintln!("Migration aborted.");
                return Ok(());
            }

            let executor = Executor::new(prov_map, catalog);
            let report = executor.execute(&plan, &desired, &ctx, None).await;
            if !dry_run {
                let ledger = LocalLedger::new(paths.ledger_path());
                ledger.append(&plan, &report)?;
            }
            print!("{}", render_execution_report(&report, cli.output));
            Ok(())
        }

        Commands::Adopt {
            tool,
            policy,
            write,
        } => {
            let canonical = catalog.normalize_id(&tool);
            let valid_policy = match policy.as_str() {
                "adopt" | "pin" | "ignore" => policy.as_str(),
                other => {
                    return Err(miette!(
                        "invalid policy `{other}` (expected: adopt, pin, or ignore)"
                    ));
                }
            };

            let snippet = format!(
                "\n[tools.{canonical}]\npolicy = \"{valid_policy}\"\n"
            );

            if let Some(target_file) = write {
                let mut file = std::fs::OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open(&target_file)
                    .into_diagnostic()?;
                file.write_all(snippet.as_bytes()).into_diagnostic()?;
                println!("Appended policy `{valid_policy}` for `{canonical}` to {}", target_file.display());
            } else {
                print!("{snippet}");
            }
            Ok(())
        }

        Commands::Doctor => {
            let ctx = RuntimeContext::new(runner).with_platform(platform);
            let snapshot = discovery.discover(&catalog, &ctx, &[]).await;

            // Count duplicates by canonical_id
            let mut by_canonical: BTreeMap<&str, Vec<String>> = BTreeMap::new();
            for item in &snapshot.items {
                if let Some(ref cid) = item.canonical_id {
                    by_canonical
                        .entry(cid.as_str())
                        .or_default()
                        .push(item.origin.label());
                }
            }
            let duplicates: Vec<(&str, Vec<String>)> = by_canonical
                .into_iter()
                .filter(|(_, origins)| origins.len() > 1)
                .collect();

            if matches!(cli.output, OutputFormat::Json) {
                let diag = serde_json::json!({
                    "platform": snapshot.platform,
                    "is_elevated": snapshot.is_elevated,
                    "providers": snapshot.providers,
                    "path_shadows": snapshot.path_shadows,
                    "duplicates": duplicates,
                    "ledger_path": paths.ledger_path(),
                });
                println!("{}", serde_json::to_string_pretty(&diag).unwrap_or_default());
                return Ok(());
            }

            println!("{}", style("Rigmeld Doctor Diagnostics").bold().cyan());
            println!("  Platform:   {:?}", snapshot.platform);
            println!("  Elevated:   {}", snapshot.is_elevated);
            println!("  Ledger:     {}", paths.ledger_path().display());
            println!(
                "  Providers:  {} available / {} checked",
                snapshot.providers.iter().filter(|p| p.available).count(),
                snapshot.providers.len()
            );
            println!("  Duplicates: {}", duplicates.len());
            for (cid, origins) in &duplicates {
                println!("    - {}: {}", cid, origins.join(", "));
            }
            println!("  Shadows:    {}", snapshot.path_shadows.len());
            for sh in &snapshot.path_shadows {
                println!(
                    "    - {} (`{}`): {} shadows {}",
                    sh.canonical_id,
                    sh.binary_name,
                    sh.winning_path.display(),
                    sh.shadowed_path.display()
                );
            }
            Ok(())
        }
    }
}

fn to_scope_filter(scope: &ScopeArgs) -> ScopeFilter {
    ScopeFilter {
        tools: scope.tools.clone(),
        groups: scope.groups.clone(),
        managers: scope.managers.clone(),
        user_only: scope.user_only,
    }
}

fn confirm(prompt: &str) -> Result<bool> {
    print!("{prompt} [y/N] ");
    io::stdout().flush().into_diagnostic()?;
    let mut input = String::new();
    io::stdin().read_line(&mut input).into_diagnostic()?;
    let ans = input.trim().to_ascii_lowercase();
    Ok(ans == "y" || ans == "yes")
}

#[allow(dead_code)]
fn _unused(_: PathBuf) {}
