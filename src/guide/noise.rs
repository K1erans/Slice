//! Files left out of what a guide job sends: lock files, bundles, source maps and generated files. The name rule lives
//! in `slice_core::rules::noise`; files marked `@generated` are found on the repository's machine, by
//! `slice_core::context`.

pub use slice_core::rules::noise::noise;
