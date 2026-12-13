//! Управление встроенными схемами электропитания Windows с проверяемым откатом.
//!
//! Модуль не создаёт собственные схемы и не меняет параметры внутри них.
//! Он переключает только уже существующую схему после явного действия пользователя.

use serde::{Deserialize, Serialize};
use std::path::Path;
use thiserror::Error;

use ourwindows_core::modules::{ModuleStatus, OurWindowsModule};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PowerScheme {
    pub id: String,
    pub name: String,
    pub is_active: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct PowerPlanChange {
    pub previous_scheme: String,
    pub applied_scheme: String,
}

#[derive(Debug, Error)]
pub enum PerformanceError {
    #[error("управление схемами электропитания поддерживается только в Windows")]
    UnsupportedPlatform,
    #[error("Windows API {operation} завершился с кодом {code}")]
    WindowsApi { operation: &'static str, code: u32 },
    #[error("схема электропитания {0} не найдена среди установленных")]
    UnknownPowerScheme(String),
    #[error("выбранная схема уже активна")]
    PowerSchemeAlreadyActive,
    #[error("Windows не сообщила активную схему электропитания")]
    NoActivePowerScheme,
    #[error("сначала верните предыдущую схему электропитания")]
    RollbackPending,
    #[error(
        "активная схема изменилась вне OurWindows: ожидалась {expected}, сейчас {actual}; откат не выполнен"
    )]
    RollbackConflict { expected: String, actual: String },
    #[error("после переключения Windows вернула другую активную схему: {0}")]
    VerificationFailed(String),
    #[error("операция с журналом отката не удалась: {0}")]
    JournalIo(#[from] std::io::Error),
    #[error("не удалось разобрать журнал отката: {0}")]
    JournalParse(#[from] toml::de::Error),
    #[error("не удалось записать журнал отката: {0}")]
    JournalSerialize(#[from] toml::ser::Error),
}

pub fn list_power_schemes() -> Result<Vec<PowerScheme>, PerformanceError> {
    platform::list_power_schemes()
}

/// Переключает только существующую схему и сохраняет предыдущую до изменения.
pub fn apply_power_scheme(
    scheme_id: &str,
    journal_path: &Path,
) -> Result<PowerPlanChange, PerformanceError> {
    if journal_path.exists() {
        return Err(PerformanceError::RollbackPending);
    }

    let schemes = list_power_schemes()?;
    let target = schemes
        .iter()
        .find(|scheme| scheme.id.eq_ignore_ascii_case(scheme_id))
        .ok_or_else(|| PerformanceError::UnknownPowerScheme(scheme_id.to_owned()))?;

    let previous = schemes
        .iter()
        .find(|scheme| scheme.is_active)
        .ok_or(PerformanceError::NoActivePowerScheme)?;

    if previous.id.eq_ignore_ascii_case(&target.id) {
        return Err(PerformanceError::PowerSchemeAlreadyActive);
    }

    let change = PowerPlanChange {
        previous_scheme: previous.id.clone(),
        applied_scheme: target.id.clone(),
    };

    write_journal(journal_path, &change)?;

    if let Err(error) = platform::set_active_power_scheme(&target.id) {
        let _ = std::fs::remove_file(journal_path);
        return Err(error);
    }

    let active = platform::active_power_scheme_id()?;
    if !active.eq_ignore_ascii_case(&target.id) {
        return Err(PerformanceError::VerificationFailed(active));
    }

    Ok(change)
}

/// Возвращает исходную схему только если активной остаётся схема,
/// установленная последней операцией OurWindows.
pub fn rollback_power_scheme(journal_path: &Path) -> Result<(), PerformanceError> {
    let change = read_journal(journal_path)?;
    let active = platform::active_power_scheme_id()?;

    if active.eq_ignore_ascii_case(&change.previous_scheme) {
        std::fs::remove_file(journal_path)?;
        return Ok(());
    }

    if !active.eq_ignore_ascii_case(&change.applied_scheme) {
        return Err(PerformanceError::RollbackConflict {
            expected: change.applied_scheme,
            actual: active,
        });
    }

    platform::set_active_power_scheme(&change.previous_scheme)?;
    let restored = platform::active_power_scheme_id()?;
    if !restored.eq_ignore_ascii_case(&change.previous_scheme) {
        return Err(PerformanceError::VerificationFailed(restored));
    }

    std::fs::remove_file(journal_path)?;
    Ok(())
}

/// Удаляет только запись отката. Активная схема Windows не меняется.
pub fn discard_power_plan_change(journal_path: &Path) -> Result<(), PerformanceError> {
    if journal_path.exists() {
        std::fs::remove_file(journal_path)?;
    }
    Ok(())
}

pub fn pending_power_plan_change(
    journal_path: &Path,
) -> Result<Option<PowerPlanChange>, PerformanceError> {
    if !journal_path.exists() {
        return Ok(None);
    }
    Ok(Some(read_journal(journal_path)?))
}

fn read_journal(path: &Path) -> Result<PowerPlanChange, PerformanceError> {
    let contents = std::fs::read_to_string(path)?;
    Ok(toml::from_str(&contents)?)
}

fn write_journal(path: &Path, change: &PowerPlanChange) -> Result<(), PerformanceError> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent)?;
    }

    let contents = toml::to_string_pretty(change)?;
    let temporary_path = path.with_extension("toml.tmp");
    std::fs::write(&temporary_path, contents)?;
    std::fs::rename(temporary_path, path)?;
    Ok(())
}

pub struct PerformanceEngine;

impl OurWindowsModule for PerformanceEngine {
    fn id(&self) -> &'static str {
        "performance-engine"
    }

    fn status(&self) -> ModuleStatus {
        ModuleStatus::InDevelopment
    }
}

#[cfg(windows)]
mod platform {
    use super::{PerformanceError, PowerScheme};
    use std::{mem::size_of, ptr};
    use windows::{
        Win32::Foundation::{ERROR_NO_MORE_ITEMS, HLOCAL, LocalFree},
        Win32::System::Power::{
            ACCESS_SCHEME, PowerEnumerate, PowerGetActiveScheme, PowerReadFriendlyName,
            PowerSetActiveScheme,
        },
        core::GUID,
    };

    fn windows_error(operation: &'static str, code: u32) -> PerformanceError {
        PerformanceError::WindowsApi { operation, code }
    }

    pub fn list_power_schemes() -> Result<Vec<PowerScheme>, PerformanceError> {
        let active_id = active_power_scheme_id()?;
        let mut schemes = Vec::new();

        for index in 0..128 {
            let mut guid = GUID::zeroed();
            let mut size = size_of::<GUID>() as u32;

            // SAFETY: guid is writable storage of exactly the size required
            // for a GUID, and size contains that buffer length in bytes.
            let status = unsafe {
                PowerEnumerate(
                    None,
                    None,
                    None,
                    ACCESS_SCHEME,
                    index,
                    Some((&mut guid as *mut GUID).cast::<u8>()),
                    &mut size,
                )
            };

            if status == ERROR_NO_MORE_ITEMS {
                break;
            }
            if status.0 != 0 {
                return Err(windows_error("PowerEnumerate", status.0));
            }
            if size as usize != size_of::<GUID>() {
                return Err(windows_error(
                    "PowerEnumerate returned an invalid GUID size",
                    size,
                ));
            }

            let id = format!("{guid:?}");
            let name = power_scheme_name(&guid).unwrap_or_else(|_| format!("Схема {id}"));
            schemes.push(PowerScheme {
                id: id.clone(),
                name,
                is_active: id.eq_ignore_ascii_case(&active_id),
            });
        }

        Ok(schemes)
    }

    pub fn active_power_scheme_id() -> Result<String, PerformanceError> {
        let mut active_ptr: *mut GUID = ptr::null_mut();

        // SAFETY: the API writes a pointer to a system-allocated GUID.
        let status = unsafe { PowerGetActiveScheme(None, &mut active_ptr) };
        if status.0 != 0 {
            return Err(windows_error("PowerGetActiveScheme", status.0));
        }
        if active_ptr.is_null() {
            return Err(windows_error("PowerGetActiveScheme returned null", 0));
        }

        // SAFETY: PowerGetActiveScheme returned a valid pointer on success.
        let active = unsafe { *active_ptr };
        // SAFETY: the allocation returned by PowerGetActiveScheme must be
        // released with LocalFree, including on successful reads.
        unsafe {
            let _ = LocalFree(Some(HLOCAL(active_ptr.cast())));
        }

        Ok(format!("{active:?}"))
    }

    pub fn set_active_power_scheme(id: &str) -> Result<(), PerformanceError> {
        let schemes = list_power_schemes()?;
        let scheme = schemes
            .iter()
            .find(|scheme| scheme.id.eq_ignore_ascii_case(id))
            .ok_or_else(|| PerformanceError::UnknownPowerScheme(id.to_owned()))?;
        let guid =
            GUID::try_from(scheme.id.as_str()).map_err(|_| windows_error("GUID::try_from", 87))?;

        // SAFETY: guid is a valid GUID obtained from PowerEnumerate.
        let status = unsafe { PowerSetActiveScheme(None, Some(&guid as *const GUID)) };
        if status.0 != 0 {
            return Err(windows_error("PowerSetActiveScheme", status.0));
        }
        Ok(())
    }

    fn power_scheme_name(guid: &GUID) -> Result<String, PerformanceError> {
        let mut buffer = vec![0u16; 512];
        let mut size = (buffer.len() * size_of::<u16>()) as u32;

        // SAFETY: buffer is aligned UTF-16 storage; size is its length in bytes.
        let status = unsafe {
            PowerReadFriendlyName(
                None,
                Some(guid as *const GUID),
                None,
                None,
                Some(buffer.as_mut_ptr().cast::<u8>()),
                &mut size,
            )
        };
        if status.0 != 0 {
            return Err(windows_error("PowerReadFriendlyName", status.0));
        }

        let units = (size as usize / size_of::<u16>()).min(buffer.len());
        let end = buffer[..units]
            .iter()
            .position(|unit| *unit == 0)
            .unwrap_or(units);
        let name = String::from_utf16_lossy(&buffer[..end]).trim().to_owned();
        if name.is_empty() {
            return Err(windows_error(
                "PowerReadFriendlyName returned an empty name",
                0,
            ));
        }
        Ok(name)
    }
}

#[cfg(not(windows))]
mod platform {
    use super::{PerformanceError, PowerScheme};

    pub fn list_power_schemes() -> Result<Vec<PowerScheme>, PerformanceError> {
        Err(PerformanceError::UnsupportedPlatform)
    }

    pub fn active_power_scheme_id() -> Result<String, PerformanceError> {
        Err(PerformanceError::UnsupportedPlatform)
    }

    pub fn set_active_power_scheme(_id: &str) -> Result<(), PerformanceError> {
        Err(PerformanceError::UnsupportedPlatform)
    }
}

#[cfg(test)]
mod tests {
    use super::{PerformanceEngine, PowerPlanChange};
    use ourwindows_core::modules::{ModuleStatus, OurWindowsModule};

    #[test]
    fn performance_engine_reports_in_development_status() {
        assert_eq!(PerformanceEngine.id(), "performance-engine");
        assert_eq!(PerformanceEngine.status(), ModuleStatus::InDevelopment);
    }

    #[test]
    fn power_plan_change_round_trips_through_toml() {
        let change = PowerPlanChange {
            previous_scheme: "381b4222-f694-41f0-9685-ff5bb260df2e".to_owned(),
            applied_scheme: "8c5e7fda-e8bf-4a96-9a85-a6e23a8c635c".to_owned(),
        };

        let serialized = toml::to_string(&change).unwrap();
        let restored: PowerPlanChange = toml::from_str(&serialized).unwrap();
        assert_eq!(restored, change);
    }

    #[test]
    fn rollback_journal_is_persisted_and_loaded() {
        use std::time::{SystemTime, UNIX_EPOCH};

        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let directory = std::env::temp_dir().join(format!(
            "ourwindows-power-plan-{}-{stamp}",
            std::process::id()
        ));
        let path = directory.join("power-plan-rollback.toml");
        let change = PowerPlanChange {
            previous_scheme: "381b4222-f694-41f0-9685-ff5bb260df2e".to_owned(),
            applied_scheme: "8c5e7fda-e8bf-4a96-9a85-a6e23a8c635c".to_owned(),
        };

        super::write_journal(&path, &change).unwrap();
        assert_eq!(super::read_journal(&path).unwrap(), change);
        assert_eq!(
            super::pending_power_plan_change(&path).unwrap(),
            Some(change)
        );

        std::fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn journal_rejects_unknown_fields() {
        let journal = r#"
previous_scheme = "381b4222-f694-41f0-9685-ff5bb260df2e"
applied_scheme = "8c5e7fda-e8bf-4a96-9a85-a6e23a8c635c"
unexpected = true
"#;

        assert!(toml::from_str::<PowerPlanChange>(journal).is_err());
    }
}
