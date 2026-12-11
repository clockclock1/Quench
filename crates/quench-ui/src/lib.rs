//! Quench desktop UI — placeholder crate.
//!
//! Milestone 1 keeps the UI out of scope so `quench-tools` and `quench-core` stay free of
//! GUI dependencies. Milestone 2 will build the desktop shell here with GPUI +
//! `gpui-component`; those crates must only ever be added to this member.

/// Marker showing the UI crate is intentionally empty for Milestone 1.
pub const MILESTONE: &str = "m1";

/// Planned GUI stack for Milestone 2.
pub fn planned_stack() -> &'static str {
    "GPUI + gpui-component"
}
