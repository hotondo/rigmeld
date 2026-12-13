use attune_provider_api::{
    CommandRequest, OperationOutput, ProviderError, ProviderResult, ProviderStatus, RuntimeContext,
};

/// Shared helper to detect a provider binary on PATH and query its `--version`.
pub async fn detect_cli_provider(
    provider_id: &str,
    program: &str,
    version_args: &[&str],
    ctx: &RuntimeContext,
) -> ProviderResult<ProviderStatus> {
    let Some(exe) = ctx.runner.which(program).await else {
        return Ok(ProviderStatus::unavailable(provider_id));
    };

    let req = CommandRequest::new(program).args(version_args.iter().copied());
    let version = match ctx.runner.run(&req).await {
        Ok(out) if out.is_success() => {
            let line = out
                .stdout
                .lines()
                .chain(out.stderr.lines())
                .map(str::trim)
                .find(|l| !l.is_empty())
                .map(String::from);
            line
        }
        _ => None,
    };

    Ok(ProviderStatus::available(provider_id, version, Some(exe)))
}

/// Execute a mutating command through `ctx.runner` (or short-circuit on `dry_run`).
pub async fn run_mutating_command(
    provider_id: &str,
    req: CommandRequest,
    dry_run: bool,
    ctx: &RuntimeContext,
) -> ProviderResult<OperationOutput> {
    let display = req.display_command();
    if dry_run || ctx.dry_run {
        return Ok(OperationOutput {
            provider_id: provider_id.to_string(),
            command: display,
            exit_code: 0,
            stdout: format!("[dry-run] would execute: {}", req.display_command()),
            stderr: String::new(),
            changed: false,
        });
    }

    let out = ctx.runner.run(&req).await?;
    if !out.is_success() {
        return Err(ProviderError::CommandFailed {
            command: display,
            exit_code: out.exit_code,
            stderr: if out.stderr.is_empty() {
                out.stdout
            } else {
                out.stderr
            },
        });
    }

    Ok(OperationOutput {
        provider_id: provider_id.to_string(),
        command: display,
        exit_code: out.exit_code,
        stdout: out.stdout,
        stderr: out.stderr,
        changed: true,
    })
}
