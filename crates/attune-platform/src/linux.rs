use attune_provider_api::{CommandRequest, CommandRunner};
use std::collections::BTreeMap;
use std::path::PathBuf;

/// Batch-query `pacman -Qo <paths...>` to determine which Arch package owns each binary.
pub async fn query_pacman_owners(
    paths: &[PathBuf],
    runner: &dyn CommandRunner,
) -> BTreeMap<PathBuf, String> {
    let mut owners = BTreeMap::new();
    if paths.is_empty() {
        return owners;
    }

    let mut req = CommandRequest::new("pacman").arg("-Qo");
    for p in paths {
        req = req.arg(p.to_string_lossy().to_string());
    }

    let Ok(output) = runner.run(&req).await else {
        return owners;
    };

    for line in output.stdout.lines() {
        // Format: "/usr/bin/rg is owned by ripgrep 14.1.0-1"
        if let Some((path_part, rest)) = line.split_once(" is owned by ") {
            if let Some(pkg_name) = rest.split_whitespace().next() {
                owners.insert(PathBuf::from(path_part.trim()), pkg_name.to_string());
            }
        }
    }

    owners
}

pub fn is_elevated() -> bool {
    #[cfg(unix)]
    {
        // Check effective UID via /proc/self/status or USER env fallback without unsafe libc.
        if let Ok(status) = std::fs::read_to_string("/proc/self/status") {
            for line in status.lines() {
                if let Some(rest) = line.strip_prefix("Uid:") {
                    // Format: Uid:\treal\teffective\tsaved\tfs
                    if let Some(euid) = rest.split_whitespace().nth(1) {
                        return euid == "0";
                    }
                }
            }
        }
        std::env::var("EUID").map(|v| v == "0").unwrap_or(false)
    }
    #[cfg(not(unix))]
    {
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use attune_provider_api::{CommandOutput, MockCommandRunner};

    #[tokio::test]
    async fn test_query_pacman_owners_parses_batch_output() {
        let runner = MockCommandRunner::new();
        runner.stub_exact(
            "pacman",
            vec!["-Qo", "/usr/bin/rg", "/usr/bin/fd"],
            CommandOutput::success(
                "/usr/bin/rg is owned by ripgrep 14.1.1-1\n/usr/bin/fd is owned by fd 10.2.0-1\n",
            ),
        );

        let owners = query_pacman_owners(
            &[PathBuf::from("/usr/bin/rg"), PathBuf::from("/usr/bin/fd")],
            runner.as_ref(),
        )
        .await;

        assert_eq!(owners.get(&PathBuf::from("/usr/bin/rg")), Some(&"ripgrep".to_string()));
        assert_eq!(owners.get(&PathBuf::from("/usr/bin/fd")), Some(&"fd".to_string()));
    }
}
