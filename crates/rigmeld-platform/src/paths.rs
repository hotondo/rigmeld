use directories::ProjectDirs;
use std::path::PathBuf;

/// Standard XDG / AppData directories for Rigmeld configuration, data, and ledger.
#[derive(Debug, Clone)]
pub struct RigmeldPaths {
    pub config_dir: PathBuf,
    pub data_dir: PathBuf,
    pub cache_dir: PathBuf,
}

impl RigmeldPaths {
    pub fn resolve() -> Self {
        if let Some(proj) = ProjectDirs::from("dev", "codeforge", "rigmeld") {
            Self {
                config_dir: proj.config_dir().to_path_buf(),
                data_dir: proj.data_local_dir().to_path_buf(),
                cache_dir: proj.cache_dir().to_path_buf(),
            }
        } else {
            let fallback = std::env::temp_dir().join("rigmeld");
            Self {
                config_dir: fallback.join("config"),
                data_dir: fallback.join("data"),
                cache_dir: fallback.join("cache"),
            }
        }
    }

    pub fn ledger_path(&self) -> PathBuf {
        self.data_dir.join("ledger.jsonl")
    }

    pub fn user_catalog_dir(&self) -> PathBuf {
        self.config_dir.join("catalog")
    }
}
