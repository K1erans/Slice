//! API Bot core engine: manifest parsing, presets, org inheritance, deterministic OpenAPI/Swagger diffing,
//! RSS/Atom and GitHub Releases parsing, quote verification, deterministic code search, and repository discovery.
//!
//! Pure Rust with no UI or network I/O, so the same engine runs in Slice desktop, `slice-server` on a remote host,
//! and the 24/7 `slice-api` server App.

pub mod change;
pub mod feeds;
pub mod inherit;
pub mod manifest;
pub mod openapi;
pub mod presets;
pub mod search;

pub use change::{
    AlertRecord, ApiChange, ApiLogEntry, CallSite, ChangeKind, Detection, Evidence, ExportView,
    ImpactReport, ImpactVerdict, PendingFeedEntry, ServerWarning, SuspiciousDrop, TriageStatus,
};
pub use inherit::{
    Origin, RegistryFile, ResolveWarning, ResolvedApi, ResolvedRegistry, content_hash, resolve,
};
pub use manifest::{
    APIS_PATH, ApiEntry, ApiRegistry, ApiSource, DEFAULT_POLL_HOURS, GitSpec, MAX_POLL_HOURS,
    MIN_POLL_HOURS, NotifyLevel, VERSION, is_blocked_ip, parse_registry, safe_spec_url, to_yaml,
    valid_auth_env,
};
pub use openapi::{CanonicalSpec, DiffOutcome, diff_openapi, parse_openapi};
pub use presets::{
    PRESETS, Preset, SdkEcosystem, find_preset, presets_for_package, sdk_packages_for_repo,
};
pub use search::{
    DiscoveredApi, SearchMatch, discover_from_tree, installed_sdk_versions,
    installed_sdk_versions_by_ecosystem, parse_go_mod, search_files, search_tree,
    verify_call_sites,
};
