use crate::types::{ProviderError, ProviderResult};
use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use tokio::process::Command;

/// Parameters for executing an external command through `CommandRunner`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommandRequest {
    pub program: String,
    pub args: Vec<String>,
    pub env: BTreeMap<String, String>,
    pub cwd: Option<PathBuf>,
    pub elevate: bool,
}

impl CommandRequest {
    pub fn new(program: impl Into<String>) -> Self {
        Self {
            program: program.into(),
            args: Vec::new(),
            env: BTreeMap::new(),
            cwd: None,
            elevate: false,
        }
    }

    pub fn arg(mut self, arg: impl Into<String>) -> Self {
        self.args.push(arg.into());
        self
    }

    pub fn args<I, S>(mut self, args: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.args.extend(args.into_iter().map(Into::into));
        self
    }

    pub fn env(mut self, key: impl Into<String>, val: impl Into<String>) -> Self {
        self.env.insert(key.into(), val.into());
        self
    }

    pub fn cwd(mut self, dir: impl Into<PathBuf>) -> Self {
        self.cwd = Some(dir.into());
        self
    }

    pub fn elevate(mut self, elevate: bool) -> Self {
        self.elevate = elevate;
        self
    }

    pub fn display_command(&self) -> String {
        if self.args.is_empty() {
            self.program.clone()
        } else {
            format!("{} {}", self.program, self.args.join(" "))
        }
    }
}

/// Captured output of a subprocess execution.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommandOutput {
    pub exit_code: i32,
    pub stdout: String,
    pub stderr: String,
}

impl CommandOutput {
    pub fn success(stdout: impl Into<String>) -> Self {
        Self {
            exit_code: 0,
            stdout: stdout.into(),
            stderr: String::new(),
        }
    }

    pub fn failure(exit_code: i32, stderr: impl Into<String>) -> Self {
        Self {
            exit_code,
            stdout: String::new(),
            stderr: stderr.into(),
        }
    }

    pub fn is_success(&self) -> bool {
        self.exit_code == 0
    }
}

/// Injectable subprocess runner trait. All providers and OS probes execute
/// external commands exclusively through this trait.
#[async_trait]
pub trait CommandRunner: Send + Sync {
    async fn run(&self, req: &CommandRequest) -> ProviderResult<CommandOutput>;

    /// Check whether a program is resolvable on PATH (overridable for tests).
    async fn which(&self, program: &str) -> Option<PathBuf>;
}

/// Production `CommandRunner` backed by `tokio::process::Command`.
#[derive(Debug, Default)]
pub struct TokioCommandRunner;

#[async_trait]
impl CommandRunner for TokioCommandRunner {
    async fn run(&self, req: &CommandRequest) -> ProviderResult<CommandOutput> {
        let (program, args) = if req.elevate && cfg!(target_os = "linux") {
            let mut sudo_args = Vec::with_capacity(req.args.len() + 1);
            sudo_args.push(req.program.clone());
            sudo_args.extend(req.args.iter().cloned());
            ("sudo".to_string(), sudo_args)
        } else if cfg!(windows) {
            if let Some(resolved) = self.which(&req.program).await {
                let ext = resolved
                    .extension()
                    .and_then(|e| e.to_str())
                    .map(|e| e.to_ascii_lowercase());
                match ext.as_deref() {
                    Some("cmd") | Some("bat") => {
                        let mut cmd_args = Vec::with_capacity(req.args.len() + 2);
                        cmd_args.push("/C".to_string());
                        cmd_args.push(resolved.to_string_lossy().into_owned());
                        cmd_args.extend(req.args.iter().cloned());
                        ("cmd".to_string(), cmd_args)
                    }
                    Some("ps1") => {
                        let mut ps_args = Vec::with_capacity(req.args.len() + 3);
                        ps_args.push("-NoProfile".to_string());
                        ps_args.push("-File".to_string());
                        ps_args.push(resolved.to_string_lossy().into_owned());
                        ps_args.extend(req.args.iter().cloned());
                        ("pwsh".to_string(), ps_args)
                    }
                    _ => (resolved.to_string_lossy().into_owned(), req.args.clone()),
                }
            } else {
                (req.program.clone(), req.args.clone())
            }
        } else {
            (req.program.clone(), req.args.clone())
        };

        tracing::debug!(
            program = %program,
            args = ?args,
            elevate = req.elevate,
            "executing subprocess"
        );

        let mut cmd = Command::new(&program);
        cmd.args(&args);
        for (k, v) in &req.env {
            cmd.env(k, v);
        }
        if let Some(ref cwd) = req.cwd {
            cmd.current_dir(cwd);
        }

        let output = cmd.output().await.map_err(|err| {
            if err.kind() == std::io::ErrorKind::NotFound {
                ProviderError::CommandNotFound(program.clone())
            } else {
                ProviderError::Io {
                    command: req.display_command(),
                    source: err,
                }
            }
        })?;

        Ok(CommandOutput {
            exit_code: output.status.code().unwrap_or(-1),
            stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
            stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
        })
    }

    async fn which(&self, program: &str) -> Option<PathBuf> {
        // Resolve via PATH environment variable without spawning a subprocess.
        let path_var = std::env::var_os("PATH")?;
        for dir in std::env::split_paths(&path_var) {
            #[cfg(windows)]
            {
                // On Windows, prefer executable extensions over extensionless Unix shell shims
                // (e.g. `scoop.cmd`/`npm.cmd` over extensionless bash shims `scoop`/`npm`).
                for ext in ["exe", "cmd", "bat", "ps1"] {
                    let with_ext = dir.join(format!("{program}.{ext}"));
                    if with_ext.is_file() {
                        return Some(with_ext);
                    }
                }
                let candidate = dir.join(program);
                if candidate.extension().is_some() && candidate.is_file() {
                    return Some(candidate);
                }
            }
            #[cfg(not(windows))]
            {
                let candidate = dir.join(program);
                if candidate.is_file() {
                    return Some(candidate);
                }
            }
        }
        None
    }
}

type MockHandler = Box<dyn Fn(&CommandRequest) -> Option<ProviderResult<CommandOutput>> + Send + Sync>;
type StubbedResponse = (String, Vec<String>, ProviderResult<CommandOutput>);

/// Deterministic mock `CommandRunner` for unit, golden-parser, and integration tests.
#[derive(Default)]
pub struct MockCommandRunner {
    binaries: Mutex<BTreeMap<String, PathBuf>>,
    responses: Mutex<Vec<StubbedResponse>>,
    handlers: Mutex<Vec<MockHandler>>,
    recorded: Mutex<Vec<CommandRequest>>,
}

impl std::fmt::Debug for MockCommandRunner {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MockCommandRunner")
            .field("recorded_count", &self.recorded.lock().map(|r| r.len()).unwrap_or(0))
            .finish()
    }
}

impl MockCommandRunner {
    pub fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    pub fn with_binary(self: &Arc<Self>, name: impl Into<String>, path: impl Into<PathBuf>) -> &Arc<Self> {
        self.binaries.lock().unwrap().insert(name.into(), path.into());
        self
    }

    /// Stub an exact (program, args) invocation.
    pub fn stub_exact(
        self: &Arc<Self>,
        program: impl Into<String>,
        args: Vec<&str>,
        output: CommandOutput,
    ) -> &Arc<Self> {
        self.responses.lock().unwrap().push((
            program.into(),
            args.into_iter().map(String::from).collect(),
            Ok(output),
        ));
        self
    }

    /// Register a custom matcher callback for dynamic test scenarios.
    pub fn stub_fn<F>(self: &Arc<Self>, f: F) -> &Arc<Self>
    where
        F: Fn(&CommandRequest) -> Option<ProviderResult<CommandOutput>> + Send + Sync + 'static,
    {
        self.handlers.lock().unwrap().push(Box::new(f));
        self
    }

    pub fn recorded_commands(&self) -> Vec<CommandRequest> {
        self.recorded.lock().unwrap().clone()
    }
}

#[async_trait]
impl CommandRunner for MockCommandRunner {
    async fn run(&self, req: &CommandRequest) -> ProviderResult<CommandOutput> {
        self.recorded.lock().unwrap().push(req.clone());

        {
            let handlers = self.handlers.lock().unwrap();
            for handler in handlers.iter().rev() {
                if let Some(res) = handler(req) {
                    return res;
                }
            }
        }

        {
            let responses = self.responses.lock().unwrap();
            for (prog, args, res) in responses.iter().rev() {
                if prog == &req.program && args == &req.args {
                    return match res {
                        Ok(out) => Ok(out.clone()),
                        Err(e) => Err(ProviderError::Other(e.to_string())),
                    };
                }
            }
        }

        Err(ProviderError::CommandFailed {
            command: req.display_command(),
            exit_code: 127,
            stderr: format!("unmocked command: {}", req.display_command()),
        })
    }

    async fn which(&self, program: &str) -> Option<PathBuf> {
        self.binaries.lock().unwrap().get(program).cloned()
    }
}
