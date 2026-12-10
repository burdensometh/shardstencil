//! Explicit group-boundary-list recovery for archives whose main directory
//! cannot be read.
//!
//! The workflow is opt-in:
//!
//! 1. A readable archive can save its group boundaries with
//!    [`BoundaryList::from_archive`] (or the `boundaries` CLI command).
//! 2. A damaged archive is scanned with [`BoundaryScan`] against that list.
//! 3. Each listed group is independently re-verified from its physical bytes;
//!    conflicting or insufficient entries are rejected and only the
//!    independently confirmable groups survive.
//!
//! A list is bound to the exact archive it was saved from by the per-group
//! body CRC-32 and a full-extent FNV-1a digest. Archives with identical layout
//! but different measurements never match those bindings. Reads performed
//! without a list continue to use the ordinary trusted-directory path.

mod hash;
mod list;
mod scan;

pub use hash::Fnv64;
pub use list::{BoundaryEntry, BoundaryList, BoundaryListIssue, BOUNDARY_MAGIC};
pub use scan::{
    list_path, scope_indices, BoundaryConfirmation, BoundaryRejection, BoundaryScan,
    BoundaryScanResult, EntryVerdict, GroupBasis, RejectReason,
};
