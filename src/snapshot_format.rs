//! Persistence compatibility constants, available to the opcode fixture test
//! even without the codec.

/// Snapshot compatibility is exact-match only. Change this only when encoded
/// fields change, keeping opcode fixtures available in non-snapshot builds.
/// An unreleased version may evolve before shipping. Once released, encoding
/// changes require a new version; metadata and compiler output changes alone
/// do not. The release procedure and frozen-format checks are in
/// `docs/save-state.md`.
// Version 13: the global table is saved whole, with its pins, in place of the
// named bindings and the environment delta for `_G`. Version 14: the payload
// carries the State's costing (mode, and a metered model's weights) before
// the meter counters. Version 15: after the bytecode arena, the ascending ids
// of the chunks that had a runtime bundle, so load rebuilds the bundles of
// instantiated nested chunks and keeps their literals' `%p` identities.
// Version 16: environment pin lists can carry retired library keys before
// sealing. Earlier readers reject these records as corrupt.
// Read by the codec and by the opcode fixture test, which runs in every
// feature shape; no other build has a reader.
#[cfg(any(feature = "snapshot", test))]
pub(crate) const FORMAT_VERSION: u16 = 16;
