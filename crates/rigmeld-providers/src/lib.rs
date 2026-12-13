pub mod bun;
pub mod choco;
pub mod common;
pub mod mise;
pub mod npm;
pub mod pacman;
pub mod scoop;
pub mod uv;
pub mod winget;

use rigmeld_provider_api::{DynProvider, Platform};
use std::collections::BTreeMap;
use std::sync::Arc;

pub use bun::BunProvider;
pub use choco::ChocoProvider;
pub use mise::MiseProvider;
pub use npm::NpmProvider;
pub use pacman::PacmanProvider;
pub use scoop::ScoopProvider;
pub use uv::UvProvider;
pub use winget::WingetProvider;

/// Build all built-in providers (across all platforms).
pub fn all_providers() -> Vec<DynProvider> {
    vec![
        Arc::new(ScoopProvider),
        Arc::new(WingetProvider),
        Arc::new(ChocoProvider),
        Arc::new(PacmanProvider),
        Arc::new(MiseProvider),
        Arc::new(UvProvider),
        Arc::new(NpmProvider),
        Arc::new(BunProvider),
    ]
}

/// Build providers relevant for a given target platform.
pub fn providers_for_platform(platform: Platform) -> Vec<DynProvider> {
    all_providers()
        .into_iter()
        .filter(|p| p.capabilities().platforms.contains(&platform))
        .collect()
}

/// Index providers by their stable `id()`.
pub fn provider_map(providers: Vec<DynProvider>) -> BTreeMap<String, DynProvider> {
    providers
        .into_iter()
        .map(|p| (p.id().to_string(), p))
        .collect()
}
