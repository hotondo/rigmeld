use rigmeld_core::{
    ConfigResolver, DiscoveryEngine, DriftKind, Executor, LocalLedger, MigrationStrategy, Planner,
    Reconciler, ScopeFilter, StepOutcomeStatus, ToolCatalog,
};
use rigmeld_platform::{DiscoveredBinary, MockOsProbe, PathProvenanceHint, SystemApp};
use rigmeld_provider_api::{CommandOutput, MockCommandRunner, Platform, RuntimeContext};
use rigmeld_providers::{provider_map, providers_for_platform};
use std::path::{Path, PathBuf};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use tempfile::TempDir;

#[tokio::test]
async fn test_e2e_corporate_windows_no_admin_and_selective_apply() {
    let catalog = ToolCatalog::builtin().unwrap();
    let example_profile = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../examples/profiles/work-windows.toml");
    let desired = ConfigResolver::load_file(&example_profile, Platform::Windows, &catalog).unwrap();
    assert_eq!(desired.profile_name, "work-windows");
    assert!(!desired.allow_elevation);

    // Simulate a corporate laptop:
    // - Git and Docker Desktop installed via enterprise MSI (Registry)
    // - ripgrep installed via choco (admin-only)
    // - scoop installed with only `main` bucket and no `fd` yet
    let fd_installed = Arc::new(AtomicBool::new(false));
    let fd_flag_for_mock = Arc::clone(&fd_installed);

    let runner = MockCommandRunner::new();
    runner
        .with_binary("scoop", r"C:\Users\dev\scoop\shims\scoop.cmd")
        .with_binary("choco", r"C:\ProgramData\chocolatey\bin\choco.exe")
        .stub_exact("scoop", vec!["--version"], CommandOutput::success("v0.5.2"))
        .stub_exact("choco", vec!["--version"], CommandOutput::success("2.4.0"))
        .stub_exact(
            "choco",
            vec!["list", "-r"],
            CommandOutput::success("chocolatey|2.4.0\nripgrep|14.1.0\n"),
        )
        .stub_exact(
            "scoop",
            vec!["bucket", "add", "extras"],
            CommandOutput::success("The extras bucket was added successfully."),
        )
        .stub_exact(
            "scoop",
            vec!["install", "uv"],
            CommandOutput::success("Installing 'uv' (0.5.10)"),
        )
        .stub_exact(
            "uv",
            vec!["tool", "install", "ruff"],
            CommandOutput::success("Installed 1 executable: ruff.exe"),
        )
        .stub_exact(
            "uv",
            vec!["tool", "list"],
            CommandOutput::success("ruff v0.8.2\n- ruff\n"),
        )
        .stub_fn(move |req| {
            if req.program == "scoop" && req.args == ["export"] {
                let apps = if fd_flag_for_mock.load(Ordering::SeqCst) {
                    r#"[{"Name":"fd","Version":"10.2.0","Source":"main"}]"#
                } else {
                    "[]"
                };
                return Some(Ok(CommandOutput::success(format!(
                    r#"{{"buckets":[{{"Name":"main"}}],"apps":{apps}}}"#
                ))));
            }
            if req.program == "scoop" && req.args == ["install", "fd"] {
                fd_flag_for_mock.store(true, Ordering::SeqCst);
                return Some(Ok(CommandOutput::success("Installing 'fd' (10.2.0)")));
            }
            None
        });

    let os_probe = Arc::new(
        MockOsProbe::new(Platform::Windows)
            .with_system_app(SystemApp {
                display_name: "Git".into(),
                version: Some("2.47.1".into()),
                publisher: Some("The Git Development Community".into()),
                install_location: Some(PathBuf::from(r"C:\Program Files\Git")),
                product_code: None,
                system_wide: true,
            })
            .with_system_app(SystemApp {
                display_name: "Docker Desktop".into(),
                version: Some("4.36.0".into()),
                publisher: Some("Docker Inc.".into()),
                install_location: None,
                product_code: None,
                system_wide: true,
            }),
    );

    let providers = providers_for_platform(Platform::Windows);
    let prov_map = provider_map(providers.clone());
    let ctx = RuntimeContext::new(runner.clone())
        .with_platform(Platform::Windows)
        .with_elevation(false);

    let discovery = DiscoveryEngine::new(providers, os_probe);
    let snapshot = discovery.discover(&catalog, &ctx, &[]).await;

    // 1. Reconcile full profile
    let drift = Reconciler::reconcile(&desired, &snapshot, &catalog, &ScopeFilter::default());
    let kind_of = |id: &str| {
        drift
            .items
            .iter()
            .find(|i| i.resource_id == id)
            .map(|i| i.kind)
    };
    assert_eq!(kind_of("git"), Some(DriftKind::InSync)); // Adopted
    assert_eq!(kind_of("docker-desktop"), Some(DriftKind::InSync)); // Adopted
    assert_eq!(kind_of("fd"), Some(DriftKind::Missing));
    assert_eq!(kind_of("ripgrep"), Some(DriftKind::WrongManager));

    // 2. Plan scoped to `--group cli`: fd installs via scoop, ripgrep migration is SKIPPED (choco uninstall needs admin)
    let cli_scope = ScopeFilter {
        groups: vec!["cli".into()],
        user_only: true,
        ..Default::default()
    };
    let scoped_drift = Reconciler::reconcile(&desired, &snapshot, &catalog, &cli_scope);
    let plan = Planner::build_plan(
        &desired,
        &snapshot,
        &scoped_drift,
        &catalog,
        &prov_map,
        &cli_scope,
    )
    .unwrap();

    assert!(!plan.requires_elevation);
    assert!(plan.skipped.iter().any(|s| s.resource_id == "ripgrep"));
    assert!(plan.steps.iter().any(|s| s.id == "prereq:scoop"));
    assert!(plan.steps.iter().any(|s| s.id == "install:fd:scoop"));
    assert!(plan.steps.iter().any(|s| s.id == "verify:fd"));

    // 3. Execute plan & record ledger
    let executor = Executor::new(prov_map, catalog);
    let report = executor.execute(&plan, &desired, &ctx, None).await;
    assert!(report.succeeded(), "report results: {:?}", report.results);

    let tmp = TempDir::new().unwrap();
    let ledger = LocalLedger::new(tmp.path().join("ledger.jsonl"));
    ledger.append(&plan, &report).unwrap();
    let entries = ledger.read_all().unwrap();
    assert_eq!(entries.len(), 1);
    assert!(entries[0].succeeded);
}

#[tokio::test]
async fn test_e2e_manual_to_managed_emits_cleanup_hint_without_deleting() {
    let catalog = ToolCatalog::builtin().unwrap();
    let tmp = TempDir::new().unwrap();
    let manifest_path = tmp.path().join("profile.toml");
    std::fs::write(
        &manifest_path,
        r#"
[profile]
name = "dev-linux"
allow_elevation = false

[managers]
priority = ["mise"]

[tools.ripgrep]
preferred_manager = "mise"
"#,
    )
    .unwrap();

    let desired = ConfigResolver::load_file(&manifest_path, Platform::Linux, &catalog).unwrap();

    let runner = MockCommandRunner::new();
    runner
        .with_binary("mise", "/home/dev/.local/bin/mise")
        .stub_exact("mise", vec!["--version"], CommandOutput::success("2026.1.0"))
        .stub_exact("mise", vec!["ls", "--json"], CommandOutput::success("{}"))
        .stub_exact(
            "mise",
            vec!["use", "-g", "ripgrep@latest"],
            CommandOutput::success("installed ripgrep"),
        );

    let os_probe = Arc::new(MockOsProbe::new(Platform::Linux).with_binary(DiscoveredBinary {
        name: "rg".into(),
        path: PathBuf::from("/home/dev/bin/rg"),
        resolved_target: None,
        path_order: 0,
        provenance_hint: PathProvenanceHint::ManualOrUnknown,
        os_package_owner: None,
    }));

    let providers = providers_for_platform(Platform::Linux);
    let prov_map = provider_map(providers.clone());
    let ctx = RuntimeContext::new(runner.clone()).with_platform(Platform::Linux);

    let discovery = DiscoveryEngine::new(providers, os_probe);
    let snapshot = discovery.discover(&catalog, &ctx, &[]).await;
    let drift = Reconciler::reconcile(&desired, &snapshot, &catalog, &ScopeFilter::default());
    assert_eq!(drift.items[0].kind, DriftKind::Unmanaged);

    let plan = Planner::build_plan(
        &desired,
        &snapshot,
        &drift,
        &catalog,
        &prov_map,
        &ScopeFilter::default(),
    )
    .unwrap();

    let executor = Executor::new(prov_map, catalog);
    let report = executor.execute(&plan, &desired, &ctx, None).await;
    assert!(report.succeeded());
    assert!(report
        .results
        .iter()
        .any(|r| r.status == StepOutcomeStatus::ManualActionRequired
            && r.message.contains("/home/dev/bin/rg")));
}

#[tokio::test]
async fn test_e2e_uninstall_first_migration_aborts_cleanly_on_preflight_failure() {
    let catalog = ToolCatalog::builtin().unwrap();
    let tmp = TempDir::new().unwrap();
    let manifest_path = tmp.path().join("profile.toml");
    std::fs::write(
        &manifest_path,
        r#"
[profile]
name = "personal-win"
allow_elevation = true

[managers]
priority = ["winget", "choco"]

[tools.ripgrep]
preferred_manager = "winget"
"#,
    )
    .unwrap();

    let desired = ConfigResolver::load_file(&manifest_path, Platform::Windows, &catalog).unwrap();

    let runner = MockCommandRunner::new();
    runner
        .with_binary("winget", r"C:\Windows\System32\winget.exe")
        .with_binary("choco", r"C:\ProgramData\chocolatey\bin\choco.exe")
        .stub_exact("winget", vec!["--version"], CommandOutput::success("v1.9"))
        .stub_exact("choco", vec!["--version"], CommandOutput::success("2.4.0"))
        .stub_exact(
            "winget",
            vec!["list", "--accept-source-agreements", "--disable-interactivity"],
            CommandOutput::success("Name Id Version Source\n----------------------\n"),
        )
        .stub_exact(
            "choco",
            vec!["list", "-r"],
            CommandOutput::success("ripgrep|14.1.0\n"),
        )
        // Preflight fails (e.g., offline / package unavailable) -> choco uninstall MUST NOT run!
        .stub_exact(
            "winget",
            vec![
                "show",
                "--id",
                "BurntSushi.ripgrep.MSVC",
                "-e",
                "--accept-source-agreements",
            ],
            CommandOutput::failure(1, "No package found matching input criteria."),
        );

    let os_probe = Arc::new(MockOsProbe::new(Platform::Windows).with_elevated(true));
    let providers = providers_for_platform(Platform::Windows);
    let prov_map = provider_map(providers.clone());
    let ctx = RuntimeContext::new(runner.clone())
        .with_platform(Platform::Windows)
        .with_elevation(true);

    let discovery = DiscoveryEngine::new(providers, os_probe);
    let snapshot = discovery.discover(&catalog, &ctx, &[]).await;
    let drift = Reconciler::reconcile(&desired, &snapshot, &catalog, &ScopeFilter::default());
    let plan = Planner::build_plan(
        &desired,
        &snapshot,
        &drift,
        &catalog,
        &prov_map,
        &ScopeFilter::default(),
    )
    .unwrap();

    assert!(plan
        .steps
        .iter()
        .all(|s| s.migration_strategy == Some(MigrationStrategy::UninstallFirst)));

    let executor = Executor::new(prov_map, catalog);
    let report = executor.execute(&plan, &desired, &ctx, None).await;
    assert!(!report.succeeded());

    // Confirm choco uninstall was blocked by preflight failure and NEVER executed
    let uninst_res = report
        .results
        .iter()
        .find(|r| r.step_id == "migrate-uninstall:ripgrep:choco")
        .unwrap();
    assert_eq!(uninst_res.status, StepOutcomeStatus::BlockedByDependency);
    assert!(!runner
        .recorded_commands()
        .iter()
        .any(|c| c.program == "choco" && c.args.first().map(String::as_str) == Some("uninstall")));
}
