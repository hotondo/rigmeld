use crate::catalog::ToolCatalog;
use crate::error::{ConfigParseError, CoreError, CoreResult};
use crate::model::{
    DesiredState, ManagementPolicy, ResourceKind, ResourceSpec, SCHEMA_VERSION, VersionConstraint,
};
use rigmeld_provider_api::{ManagerConfig, Platform};
use miette::{NamedSource, SourceSpan};
use schemars::{JsonSchema, schema_for};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};

/// Raw TOML manifest structure for a single configuration layer.
#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
pub struct ManifestLayer {
    #[serde(default)]
    pub extends: Vec<String>,
    #[serde(default)]
    pub meta: Option<MetaSection>,
    #[serde(default)]
    pub profile: Option<ProfileSection>,
    #[serde(default)]
    pub managers: Option<ManagersSection>,
    #[serde(default)]
    pub tools: BTreeMap<String, ToolLayerSpec>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
pub struct MetaSection {
    #[serde(default = "default_schema_version")]
    pub schema_version: u32,
}

fn default_schema_version() -> u32 {
    SCHEMA_VERSION
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
pub struct ProfileSection {
    pub name: Option<String>,
    pub allow_elevation: Option<bool>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
pub struct ManagersSection {
    #[serde(default)]
    pub priority: Option<Vec<String>>,
    /// Per-manager configuration sections like `[managers.scoop] buckets = ["main", "extras"]`.
    #[serde(flatten)]
    pub per_manager: BTreeMap<String, RawManagerConfig>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
pub struct RawManagerConfig {
    #[serde(default)]
    pub buckets: Vec<String>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, serde_json::Value>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
pub struct ToolLayerSpec {
    #[serde(default)]
    pub kind: Option<ResourceKind>,
    #[serde(default)]
    pub groups: Option<Vec<String>>,
    #[serde(default)]
    pub policy: Option<ManagementPolicy>,
    #[serde(default)]
    pub preferred_manager: Option<String>,
    #[serde(default)]
    pub version: Option<VersionConstraint>,
    #[serde(default)]
    pub enabled: Option<bool>,
    /// Inline manager-specific package ID overrides: `overrides = { scoop = "extras/foo" }`
    #[serde(default)]
    pub overrides: BTreeMap<String, String>,
}

/// Export the JSON Schema for Rigmeld TOML manifests (for IDE autocomplete).
pub fn export_manifest_json_schema() -> String {
    let schema = schema_for!(ManifestLayer);
    serde_json::to_string_pretty(&schema).unwrap_or_else(|_| "{}".to_string())
}

/// Layered Config & Profile Resolver.
///
/// Resolves `extends` chains deterministically (Base -> OS -> Profile -> optional `local.toml`):
/// - Scalars override
/// - Maps merge by key
/// - Tool declarations inherit attributes from lower layers unless explicitly overridden or disabled (`enabled = false`)
pub struct ConfigResolver;

impl ConfigResolver {
    /// Load a manifest file (and its `extends` chain, plus adjacent `local.toml` if present)
    /// into a fully resolved `DesiredState`.
    pub fn load_file(
        entry_path: &Path,
        platform: Platform,
        catalog: &ToolCatalog,
    ) -> CoreResult<DesiredState> {
        let canonical_entry = std::fs::canonicalize(entry_path).map_err(|e| CoreError::ConfigIo {
            path: entry_path.to_path_buf(),
            source: e,
        })?;

        let mut visiting = HashSet::new();
        let mut layers = Vec::new();
        Self::collect_layers(&canonical_entry, &mut visiting, &mut layers)?;

        // Also check for an optional gitignored `local.toml` next to the entry manifest or its parent root.
        if let Some(parent) = canonical_entry.parent() {
            let local_candidate = parent.join("local.toml");
            if local_candidate.is_file() && local_candidate != canonical_entry {
                let local_layer = Self::parse_file(&local_candidate)?;
                layers.push((local_candidate, local_layer));
            }
        }

        Self::merge_layers(&layers, platform, catalog)
    }

    /// Resolve a `DesiredState` directly from in-memory layers (useful for tests).
    pub fn from_layers(
        layers: Vec<ManifestLayer>,
        platform: Platform,
        catalog: &ToolCatalog,
    ) -> CoreResult<DesiredState> {
        let tagged: Vec<(PathBuf, ManifestLayer)> = layers
            .into_iter()
            .enumerate()
            .map(|(i, l)| (PathBuf::from(format!("layer-{i}.toml")), l))
            .collect();
        Self::merge_layers(&tagged, platform, catalog)
    }

    fn collect_layers(
        path: &Path,
        visiting: &mut HashSet<PathBuf>,
        out: &mut Vec<(PathBuf, ManifestLayer)>,
    ) -> CoreResult<()> {
        if !visiting.insert(path.to_path_buf()) {
            return Err(CoreError::ConfigCycle {
                path: path.to_path_buf(),
            });
        }

        let layer = Self::parse_file(path)?;
        let base_dir = path.parent().unwrap_or_else(|| Path::new("."));

        for parent_rel in &layer.extends {
            let parent_path = base_dir.join(parent_rel);
            let canonical_parent =
                std::fs::canonicalize(&parent_path).map_err(|e| CoreError::ConfigIo {
                    path: parent_path.clone(),
                    source: e,
                })?;
            Self::collect_layers(&canonical_parent, visiting, out)?;
        }

        visiting.remove(path);
        out.push((path.to_path_buf(), layer));
        Ok(())
    }

    fn parse_file(path: &Path) -> CoreResult<ManifestLayer> {
        let content = std::fs::read_to_string(path).map_err(|e| CoreError::ConfigIo {
            path: path.to_path_buf(),
            source: e,
        })?;

        toml::from_str::<ManifestLayer>(&content).map_err(|err| {
            let span = err.span().map(|r| SourceSpan::from(r.start..r.end));
            CoreError::ConfigParse(Box::new(ConfigParseError {
                path: path.to_path_buf(),
                message: err.message().to_string(),
                src: NamedSource::new(path.display().to_string(), content),
                span,
            }))
        })
    }

    fn merge_layers(
        layers: &[(PathBuf, ManifestLayer)],
        platform: Platform,
        catalog: &ToolCatalog,
    ) -> CoreResult<DesiredState> {
        let mut schema_version = SCHEMA_VERSION;
        let mut profile_name = "default".to_string();
        let mut allow_elevation = platform != Platform::Windows;
        let mut manager_priority: Vec<String> = default_manager_priority(platform);
        let mut managers: BTreeMap<String, ManagerConfig> = BTreeMap::new();
        let mut merged_tools: BTreeMap<String, ToolLayerSpec> = BTreeMap::new();

        for (_path, layer) in layers {
            if let Some(ref meta) = layer.meta {
                if meta.schema_version != SCHEMA_VERSION {
                    return Err(CoreError::UnsupportedSchemaVersion {
                        found: meta.schema_version,
                        expected: SCHEMA_VERSION,
                    });
                }
                schema_version = meta.schema_version;
            }

            if let Some(ref prof) = layer.profile {
                if let Some(ref name) = prof.name {
                    profile_name = name.clone();
                }
                if let Some(elev) = prof.allow_elevation {
                    allow_elevation = elev;
                }
            }

            if let Some(ref mgrs) = layer.managers {
                if let Some(ref prio) = mgrs.priority {
                    manager_priority = prio.clone();
                }
                for (mgr_id, raw_cfg) in &mgrs.per_manager {
                    let entry = managers.entry(mgr_id.clone()).or_default();
                    for bucket in &raw_cfg.buckets {
                        if !entry.buckets.contains(bucket) {
                            entry.buckets.push(bucket.clone());
                        }
                    }
                    for (k, v) in &raw_cfg.extra {
                        entry.extra.insert(k.clone(), v.clone());
                    }
                }
            }

            for (raw_tool_id, incoming) in &layer.tools {
                let canonical_id = catalog.normalize_id(raw_tool_id);
                let target = merged_tools.entry(canonical_id).or_default();

                if incoming.kind.is_some() {
                    target.kind = incoming.kind;
                }
                if incoming.groups.is_some() {
                    target.groups = incoming.groups.clone();
                }
                if incoming.policy.is_some() {
                    target.policy = incoming.policy;
                }
                if incoming.preferred_manager.is_some() {
                    target.preferred_manager = incoming.preferred_manager.clone();
                }
                if incoming.version.is_some() {
                    target.version = incoming.version.clone();
                }
                if incoming.enabled.is_some() {
                    target.enabled = incoming.enabled;
                }
                for (k, v) in &incoming.overrides {
                    target.overrides.insert(k.clone(), v.clone());
                }
            }
        }

        let mut resources = BTreeMap::new();
        for (id, spec) in merged_tools {
            let enabled = spec.enabled.unwrap_or(true);
            if !enabled {
                continue;
            }
            resources.insert(
                id.clone(),
                ResourceSpec {
                    id,
                    kind: spec.kind.unwrap_or(ResourceKind::Package),
                    groups: spec.groups.unwrap_or_default(),
                    policy: spec.policy.unwrap_or(ManagementPolicy::Managed),
                    preferred_manager: spec.preferred_manager,
                    version: spec.version,
                    manager_overrides: spec.overrides,
                    enabled,
                },
            );
        }

        Ok(DesiredState {
            schema_version,
            profile_name,
            platform,
            allow_elevation,
            manager_priority,
            managers,
            resources,
        })
    }
}

fn default_manager_priority(platform: Platform) -> Vec<String> {
    match platform {
        Platform::Windows => vec![
            "scoop".into(),
            "mise".into(),
            "uv".into(),
            "bun".into(),
            "npm".into(),
            "winget".into(),
            "choco".into(),
        ],
        Platform::Linux => vec![
            "pacman".into(),
            "mise".into(),
            "uv".into(),
            "bun".into(),
            "npm".into(),
        ],
        Platform::MacOs => vec!["mise".into(), "uv".into(), "bun".into(), "npm".into()],
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use tempfile::TempDir;

    #[test]
    fn test_layered_config_extends_and_local_override() {
        let dir = TempDir::new().unwrap();
        let os_dir = dir.path().join("os");
        let prof_dir = dir.path().join("profiles");
        fs::create_dir_all(&os_dir).unwrap();
        fs::create_dir_all(&prof_dir).unwrap();

        fs::write(
            dir.path().join("base.toml"),
            r#"
[meta]
schema_version = 1

[tools.ripgrep]
groups = ["cli", "core"]

[tools.git]
groups = ["core"]
policy = "adopt"

[tools.python]
groups = ["python", "runtimes"]
version = "3.12"
preferred_manager = "mise"
"#,
        )
        .unwrap();

        fs::write(
            os_dir.join("windows.toml"),
            r#"
[managers]
priority = ["scoop", "mise", "uv", "winget"]

[managers.scoop]
buckets = ["main", "extras"]
"#,
        )
        .unwrap();

        let profile_path = prof_dir.join("work-windows.toml");
        fs::write(
            &profile_path,
            r#"
extends = ["../base.toml", "../os/windows.toml"]

[profile]
name = "work-windows"
allow_elevation = false

[tools.ripgrep]
preferred_manager = "scoop"

[tools.python]
enabled = false
"#,
        )
        .unwrap();

        let catalog = ToolCatalog::builtin().unwrap();
        let state = ConfigResolver::load_file(&profile_path, Platform::Windows, &catalog).unwrap();

        assert_eq!(state.profile_name, "work-windows");
        assert!(!state.allow_elevation);
        assert_eq!(state.manager_priority, vec!["scoop", "mise", "uv", "winget"]);
        assert_eq!(
            state.managers.get("scoop").unwrap().buckets,
            vec!["main", "extras"]
        );

        // ripgrep inherited groups from base.toml and got preferred_manager from profile
        let rg = state.resources.get("ripgrep").unwrap();
        assert_eq!(rg.groups, vec!["cli", "core"]);
        assert_eq!(rg.preferred_manager.as_deref(), Some("scoop"));

        // git retained adopt policy
        assert_eq!(
            state.resources.get("git").unwrap().policy,
            ManagementPolicy::Adopt
        );

        // python was disabled in profile
        assert!(!state.resources.contains_key("python"));
    }

    #[test]
    fn test_export_json_schema() {
        let schema = export_manifest_json_schema();
        assert!(schema.contains("ManifestLayer"));
        assert!(schema.contains("ManagementPolicy"));
    }
}
