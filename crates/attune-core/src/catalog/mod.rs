use crate::error::{CoreError, CoreResult};
use crate::model::{CanonicalId, ResourceSpec};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::Path;

const BUILTIN_CORE_TOML: &str = include_str!("../../../../catalog/core.toml");
const BUILTIN_RUNTIMES_TOML: &str = include_str!("../../../../catalog/runtimes.toml");
const BUILTIN_CLI_TOML: &str = include_str!("../../../../catalog/cli.toml");

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CatalogEntry {
    #[serde(default)]
    pub display_name: Option<String>,
    #[serde(default)]
    pub aliases: Vec<String>,
    #[serde(default)]
    pub binaries: Vec<String>,
    #[serde(default)]
    pub version_args: Vec<String>,
    /// Mapping from provider_id (e.g. "winget", "scoop") -> provider-specific package ID.
    #[serde(default)]
    pub managers: BTreeMap<String, String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
struct CatalogFile {
    #[serde(default)]
    tools: BTreeMap<String, CatalogEntry>,
}

/// Three-tier Canonical Tool Catalog ("Rosetta Stone"):
/// 1. Built-in embedded TOML mappings
/// 2. User / Team overlay TOML files
/// 3. Inline manifest overrides on `ResourceSpec`
#[derive(Debug, Clone, Default)]
pub struct ToolCatalog {
    entries: BTreeMap<CanonicalId, CatalogEntry>,
    /// Reverse index: (provider_id, lowercase package_id) -> canonical_id
    reverse_pkg: BTreeMap<(String, String), CanonicalId>,
    /// Reverse index: lowercase binary name -> canonical_id
    reverse_bin: BTreeMap<String, CanonicalId>,
    /// Reverse index: lowercase alias -> canonical_id
    reverse_alias: BTreeMap<String, CanonicalId>,
}

impl ToolCatalog {
    /// Load the built-in embedded catalog.
    pub fn builtin() -> CoreResult<Self> {
        let mut catalog = Self::default();
        for (name, content) in [
            ("core.toml", BUILTIN_CORE_TOML),
            ("runtimes.toml", BUILTIN_RUNTIMES_TOML),
            ("cli.toml", BUILTIN_CLI_TOML),
        ] {
            catalog.merge_toml_str(content).map_err(|e| {
                CoreError::CatalogInvalid(format!("built-in catalog `{name}`: {e}"))
            })?;
        }
        Ok(catalog)
    }

    /// Merge a TOML catalog overlay string (Tier 2).
    pub fn merge_toml_str(&mut self, toml_str: &str) -> CoreResult<()> {
        let parsed: CatalogFile = toml::from_str(toml_str)
            .map_err(|e| CoreError::CatalogInvalid(e.to_string()))?;

        for (id, incoming) in parsed.tools {
            let entry = self.entries.entry(id).or_default();
            if incoming.display_name.is_some() {
                entry.display_name = incoming.display_name;
            }
            if !incoming.aliases.is_empty() {
                for a in incoming.aliases {
                    if !entry.aliases.contains(&a) {
                        entry.aliases.push(a);
                    }
                }
            }
            if !incoming.binaries.is_empty() {
                for b in incoming.binaries {
                    if !entry.binaries.contains(&b) {
                        entry.binaries.push(b);
                    }
                }
            }
            if !incoming.version_args.is_empty() {
                entry.version_args = incoming.version_args;
            }
            for (mgr, pkg_id) in incoming.managers {
                entry.managers.insert(mgr, pkg_id);
            }
        }
        self.rebuild_indices();
        Ok(())
    }

    /// Load all `*.toml` overlay files from a user/team catalog directory (if it exists).
    pub fn load_overlay_dir(&mut self, dir: &Path) -> CoreResult<()> {
        if !dir.is_dir() {
            return Ok(());
        }
        let mut files: Vec<_> = std::fs::read_dir(dir)
            .map_err(|e| CoreError::CatalogInvalid(format!("reading `{}`: {e}", dir.display())))?
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.extension().and_then(|s| s.to_str()) == Some("toml"))
            .collect();
        files.sort();
        for path in files {
            let content = std::fs::read_to_string(&path).map_err(|e| {
                CoreError::CatalogInvalid(format!("reading `{}`: {e}", path.display()))
            })?;
            self.merge_toml_str(&content)?;
        }
        Ok(())
    }

    fn rebuild_indices(&mut self) {
        self.reverse_pkg.clear();
        self.reverse_bin.clear();
        self.reverse_alias.clear();

        for (canonical_id, entry) in &self.entries {
            self.reverse_alias
                .insert(canonical_id.to_lowercase(), canonical_id.clone());
            for alias in &entry.aliases {
                self.reverse_alias
                    .insert(alias.to_lowercase(), canonical_id.clone());
            }
            if let Some(ref dn) = entry.display_name {
                self.reverse_alias
                    .insert(dn.to_lowercase(), canonical_id.clone());
            }
            for bin in &entry.binaries {
                self.reverse_bin
                    .insert(bin.to_lowercase(), canonical_id.clone());
            }
            for (mgr, pkg_id) in &entry.managers {
                self.reverse_pkg.insert(
                    (mgr.to_lowercase(), pkg_id.to_lowercase()),
                    canonical_id.clone(),
                );
            }
        }
    }

    /// Normalize a user-supplied tool name or alias to its canonical ID.
    pub fn normalize_id(&self, name: &str) -> CanonicalId {
        self.reverse_alias
            .get(&name.to_lowercase())
            .cloned()
            .unwrap_or_else(|| name.to_string())
    }

    pub fn get(&self, canonical_id: &str) -> Option<&CatalogEntry> {
        let norm = self.normalize_id(canonical_id);
        self.entries.get(&norm)
    }

    /// Resolve the provider-specific package ID for a resource, honoring Tier 3 inline overrides first.
    pub fn resolve_package_id(
        &self,
        spec: &ResourceSpec,
        provider_id: &str,
    ) -> String {
        if let Some(inline) = spec.manager_overrides.get(provider_id) {
            return inline.clone();
        }
        if let Some(entry) = self.get(&spec.id) {
            if let Some(mapped) = entry.managers.get(provider_id) {
                return mapped.clone();
            }
        }
        // Fallback: use the canonical ID itself as the package ID.
        spec.id.clone()
    }

    /// Reverse-resolve a provider's raw package ID to a canonical ID.
    pub fn reverse_resolve_package(
        &self,
        provider_id: &str,
        raw_package_id: &str,
    ) -> Option<CanonicalId> {
        let key = (provider_id.to_lowercase(), raw_package_id.to_lowercase());
        if let Some(cid) = self.reverse_pkg.get(&key) {
            return Some(cid.clone());
        }
        // Fallback: check if raw_package_id matches a known canonical ID or alias directly.
        self.reverse_alias.get(&raw_package_id.to_lowercase()).cloned()
    }

    /// Reverse-resolve an executable binary name (e.g. `rg`, `nvim`) to a canonical ID.
    pub fn reverse_resolve_binary(&self, binary_name: &str) -> Option<CanonicalId> {
        self.reverse_bin.get(&binary_name.to_lowercase()).cloned()
    }

    /// Reverse-resolve a system app display name (e.g. "Docker Desktop", "Git").
    pub fn reverse_resolve_display_name(&self, display_name: &str) -> Option<CanonicalId> {
        let lower = display_name.to_lowercase();
        if let Some(cid) = self.reverse_alias.get(&lower) {
            return Some(cid.clone());
        }
        // Prefix match for versioned display names like "Git version 2.45.2" or "Python 3.12.4 (64-bit)"
        for (alias, cid) in &self.reverse_alias {
            if alias.len() >= 3 && lower.starts_with(alias) {
                let rest = &lower[alias.len()..];
                if rest.is_empty() || rest.starts_with(' ') || rest.starts_with('-') {
                    return Some(cid.clone());
                }
            }
        }
        None
    }

    /// Return all known binary probe names across the catalog.
    pub fn all_known_binaries(&self) -> Vec<String> {
        let mut bins: Vec<String> = self.reverse_bin.keys().cloned().collect();
        bins.sort();
        bins.dedup();
        bins
    }

    /// Return binary names associated with a specific canonical ID.
    pub fn binaries_for(&self, canonical_id: &str) -> Vec<String> {
        self.get(canonical_id)
            .map(|e| e.binaries.clone())
            .filter(|b| !b.is_empty())
            .unwrap_or_else(|| vec![canonical_id.to_string()])
    }

    /// Return all providers that have a known mapping for this canonical tool.
    pub fn supported_managers(&self, canonical_id: &str) -> Vec<String> {
        self.get(canonical_id)
            .map(|e| e.managers.keys().cloned().collect())
            .unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{ManagementPolicy, ResourceKind};

    #[test]
    fn test_builtin_catalog_forward_and_reverse() {
        let cat = ToolCatalog::builtin().expect("builtin catalog loads");

        // Forward lookup
        let spec = ResourceSpec {
            id: "ripgrep".into(),
            kind: ResourceKind::Package,
            groups: vec!["cli".into()],
            policy: ManagementPolicy::Managed,
            preferred_manager: None,
            version: None,
            manager_overrides: BTreeMap::new(),
            enabled: true,
        };
        assert_eq!(
            cat.resolve_package_id(&spec, "winget"),
            "BurntSushi.ripgrep.MSVC"
        );
        assert_eq!(cat.resolve_package_id(&spec, "scoop"), "ripgrep");

        // Reverse lookup
        assert_eq!(
            cat.reverse_resolve_package("winget", "BurntSushi.ripgrep.MSVC"),
            Some("ripgrep".into())
        );
        assert_eq!(cat.reverse_resolve_binary("rg"), Some("ripgrep".into()));
        assert_eq!(cat.reverse_resolve_binary("fdfind"), Some("fd".into()));
        assert_eq!(cat.normalize_id("nodejs"), "node");
    }

    #[test]
    fn test_tier3_inline_override_wins() {
        let cat = ToolCatalog::builtin().expect("builtin catalog loads");
        let mut overrides = BTreeMap::new();
        overrides.insert("scoop".into(), "extras/custom-rg".into());

        let spec = ResourceSpec {
            id: "ripgrep".into(),
            kind: ResourceKind::Package,
            groups: vec![],
            policy: ManagementPolicy::Managed,
            preferred_manager: Some("scoop".into()),
            version: None,
            manager_overrides: overrides,
            enabled: true,
        };
        assert_eq!(cat.resolve_package_id(&spec, "scoop"), "extras/custom-rg");
    }
}
