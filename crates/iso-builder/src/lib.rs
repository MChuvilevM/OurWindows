//! Planned servicing of official Windows media supplied by the user.
//! No Windows image is downloaded, modified or redistributed by this crate yet.
use ourwindows_core::modules::{ModuleStatus, OurWindowsModule};
pub struct IsoBuilder;
impl OurWindowsModule for IsoBuilder {
    fn id(&self) -> &'static str {
        "iso-builder"
    }
    fn status(&self) -> ModuleStatus {
        ModuleStatus::Planned
    }
}
