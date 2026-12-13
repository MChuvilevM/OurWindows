//! Контракты для независимо разрабатываемых подсистем.
use crate::{OurWindowsError, Result};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ModuleStatus {
    Planned,
    InDevelopment,
    Available,
}

pub trait OurWindowsModule {
    fn id(&self) -> &'static str;
    fn status(&self) -> ModuleStatus;

    fn initialise(&self) -> Result<()> {
        Err(OurWindowsError::NotImplemented(self.id()))
    }
}

#[cfg(test)]
mod tests {
    use super::{ModuleStatus, OurWindowsModule};
    use crate::OurWindowsError;

    struct PlannedModule;

    impl OurWindowsModule for PlannedModule {
        fn id(&self) -> &'static str {
            "planned-module"
        }

        fn status(&self) -> ModuleStatus {
            ModuleStatus::Planned
        }
    }

    #[test]
    fn planned_module_does_not_claim_to_initialise() {
        let module = PlannedModule;
        assert_eq!(module.status(), ModuleStatus::Planned);
        assert!(matches!(
            module.initialise(),
            Err(OurWindowsError::NotImplemented("planned-module"))
        ));
    }
}
