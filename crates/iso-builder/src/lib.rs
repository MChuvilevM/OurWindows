//! Подготовка пользовательского установочного ISO из исходного ISO Windows.
//!
//! Исходный образ открывается только для чтения. Все рабочие файлы создаются
//! отдельно. Изменение образа выполняется DISM, создание ISO — встроенным
//! Windows IMAPI2; oscdimg остаётся необязательным резервным механизмом.

mod dism;
mod inventory;
mod updates;
#[cfg(windows)]
mod windows_impl;
#[cfg(not(windows))]
mod windows_impl {
    use std::path::{Path, PathBuf};

    use crate::{BuildProgress, IsoBuildPlan, IsoBuildReport, IsoBuilderError, IsoInspection};

    pub fn inspect_iso(_source_iso: &Path) -> Result<IsoInspection, IsoBuilderError> {
        Err(IsoBuilderError::UnsupportedPlatform)
    }

    pub fn find_oscdimg() -> Option<PathBuf> {
        None
    }

    pub fn build_iso<F>(
        _plan: &IsoBuildPlan,
        _report_progress: &mut F,
    ) -> Result<IsoBuildReport, IsoBuilderError>
    where
        F: FnMut(BuildProgress),
    {
        Err(IsoBuilderError::UnsupportedPlatform)
    }
}

use std::path::{Path, PathBuf};
use thiserror::Error;

use ourwindows_core::modules::{ModuleStatus, OurWindowsModule};
use serde::Serialize;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InstallImageKind {
    Wim,
    Esd,
    Swm,
}

impl InstallImageKind {
    pub fn extension(self) -> &'static str {
        match self {
            Self::Wim => "wim",
            Self::Esd => "esd",
            Self::Swm => "swm",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WindowsImageInfo {
    pub index: u32,
    pub name: String,
    pub description: Option<String>,
    pub architecture: Option<String>,
    pub version: Option<String>,
    pub size_bytes: Option<u64>,
    pub languages: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IsoInspection {
    pub source_iso: PathBuf,
    pub install_image_kind: InstallImageKind,
    pub images: Vec<WindowsImageInfo>,
    pub has_bios_boot: bool,
    pub has_uefi_boot: bool,
    pub volume_label: Option<String>,
}

#[derive(Clone, Debug)]
pub struct IsoBuildPlan {
    /// Официальный исходный ISO, предоставленный пользователем.
    pub source_iso: PathBuf,
    /// Индексы редакций из массива IsoInspection::images. Можно выбрать несколько.
    pub selected_image_indices: Vec<u32>,
    /// Семейства Appx из allowlist, provisioning которых нужно удалить.
    pub remove_provisioned_appx_families: Vec<String>,
    /// Имена компонентов Windows из allowlist, которые нужно отключить без удаления payload.
    pub disable_optional_features: Vec<String>,
    /// Папка с INF-пакетами драйверов для install.wim и всех индексов boot.wim.
    pub driver_directory: Option<PathBuf>,
    /// TOML-манифест CAB/MSU-пакетов. Порядок записей задаёт порядок DISM.
    pub update_manifest: Option<PathBuf>,
    /// Отдельная рабочая папка. Она должна отсутствовать или быть пустой.
    pub workspace_directory: PathBuf,
    /// Путь итогового ISO. Существующие файлы не перезаписываются.
    pub output_iso: PathBuf,
    /// Включить базовый профиль электропитания для ноутбуков в устанавливаемую Windows.
    pub laptop_profile: bool,
    /// Необязательный путь к oscdimg.exe. Используется только если встроенный IMAPI2 не сработал.
    pub oscdimg_path: Option<PathBuf>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BuildStage {
    Preparing,
    CheckingSpace,
    CopyingMedia,
    ExportingImages,
    Servicing,
    Inventory,
    CreatingIso,
    Verifying,
    Hashing,
    Completed,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BuildProgress {
    pub stage: BuildStage,
    pub message: String,
    pub completed: Option<u64>,
    pub total: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ProvisionedAppxInventory {
    pub display_name: String,
    pub package_name: Option<String>,
    pub version: Option<String>,
    pub architecture: Option<String>,
    pub publisher_id: Option<String>,
    pub resource_id: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct OptionalFeatureInventory {
    pub name: String,
    pub state: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct WindowsDriverInventory {
    pub published_name: String,
    pub original_file_name: Option<String>,
    pub inbox: Option<String>,
    pub class_name: Option<String>,
    pub provider_name: Option<String>,
    pub date: Option<String>,
    pub version: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ServicingPackageInventory {
    pub identity: String,
    pub state: Option<String>,
    pub release_type: Option<String>,
    pub install_time: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ImageInventory {
    /// Индекс редакции в исходном install.wim/install.esd.
    pub source_index: u32,
    /// Индекс этой редакции в созданном install.wim.
    pub exported_index: u32,
    pub image_name: String,
    pub provisioned_appx_packages: Vec<ProvisionedAppxInventory>,
    /// Полные PackageName, provisioning которых удалён при текущей сборке.
    pub removed_provisioned_appx_packages: Vec<String>,
    /// Имена компонентов Windows, отключённых при текущей сборке.
    pub disabled_optional_features: Vec<String>,
    /// Published Name новых драйверов, добавленных при текущей сборке.
    pub added_driver_packages: Vec<String>,
    /// Новые servicing package identities, появившиеся после CAB/MSU-обслуживания.
    pub added_servicing_packages: Vec<String>,
    pub optional_features: Vec<OptionalFeatureInventory>,
    pub driver_packages: Vec<WindowsDriverInventory>,
    pub servicing_packages: Vec<ServicingPackageInventory>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IsoBuildReport {
    pub output_iso: PathBuf,
    pub workspace_directory: PathBuf,
    pub exported_images: Vec<WindowsImageInfo>,
    pub inventories: Vec<ImageInventory>,
    pub inventory_path: PathBuf,
    pub output_size_bytes: u64,
    pub manifest_path: PathBuf,
    pub source_sha256: String,
    pub output_sha256: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AppxRemovalOption {
    /// Префикс семейства пакетов. Сопоставление выполняется только до "_" версии.
    pub package_family: &'static str,
    pub label: &'static str,
    pub description: &'static str,
}

/// Ограниченный список необязательных приложений. Системные оболочки,
/// Microsoft Store, App Installer и инфраструктурные зависимости сюда не входят.
pub const APPX_REMOVAL_OPTIONS: &[AppxRemovalOption] = &[
    AppxRemovalOption {
        package_family: "Microsoft.BingNews",
        label: "Новости",
        description: "Предустановленное приложение Microsoft News.",
    },
    AppxRemovalOption {
        package_family: "Microsoft.BingWeather",
        label: "Погода",
        description: "Предустановленное приложение Microsoft Weather.",
    },
    AppxRemovalOption {
        package_family: "Microsoft.GetHelp",
        label: "Получить помощь",
        description: "Приложение справки и поддержки.",
    },
    AppxRemovalOption {
        package_family: "Microsoft.Getstarted",
        label: "Советы Windows",
        description: "Приветствие и подсказки по Windows.",
    },
    AppxRemovalOption {
        package_family: "Microsoft.MicrosoftOfficeHub",
        label: "Microsoft 365 (Office Hub)",
        description: "Центр запуска приложений Microsoft 365.",
    },
    AppxRemovalOption {
        package_family: "Microsoft.MicrosoftSolitaireCollection",
        label: "Microsoft Solitaire Collection",
        description: "Коллекция пасьянсов.",
    },
    AppxRemovalOption {
        package_family: "Microsoft.People",
        label: "Люди",
        description: "Устаревшее приложение контактов.",
    },
    AppxRemovalOption {
        package_family: "Microsoft.SkypeApp",
        label: "Skype",
        description: "Предустановленное приложение Skype, если оно присутствует.",
    },
    AppxRemovalOption {
        package_family: "Microsoft.Todos",
        label: "Microsoft To Do",
        description: "Планировщик задач Microsoft To Do.",
    },
    AppxRemovalOption {
        package_family: "Microsoft.WindowsFeedbackHub",
        label: "Центр отзывов",
        description: "Приложение отправки отзывов Microsoft.",
    },
    AppxRemovalOption {
        package_family: "Microsoft.XboxApp",
        label: "Xbox",
        description: "Приложение Xbox.",
    },
    AppxRemovalOption {
        package_family: "Microsoft.XboxGamingOverlay",
        label: "Xbox Game Bar",
        description: "Игровая панель Xbox.",
    },
    AppxRemovalOption {
        package_family: "Microsoft.YourPhone",
        label: "Связь с телефоном",
        description: "Предустановленное приложение Phone Link.",
    },
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WindowsFeatureOption {
    /// Точное имя optional feature, возвращаемое DISM.
    pub feature_name: &'static str,
    pub label: &'static str,
    pub description: &'static str,
}

/// Ограниченный список необязательных компонентов. Все пункты выключены по умолчанию.
/// Payload не удаляется: DISM только отключает выбранный компонент.
pub const WINDOWS_FEATURE_OPTIONS: &[WindowsFeatureOption] = &[
    WindowsFeatureOption {
        feature_name: "TelnetClient",
        label: "Клиент Telnet",
        description: "Устаревший клиент удалённого терминала без шифрования. Отключайте, если он не нужен.",
    },
    WindowsFeatureOption {
        feature_name: "TFTP",
        label: "Клиент TFTP",
        description: "Клиент простого протокола передачи файлов. Может требоваться для сетевого оборудования.",
    },
    WindowsFeatureOption {
        feature_name: "MicrosoftWindowsPowerShellV2Root",
        label: "Windows PowerShell 2.0",
        description: "Устаревший движок PowerShell. Отключение может нарушить старые сценарии и инструменты.",
    },
    WindowsFeatureOption {
        feature_name: "WorkFolders-Client",
        label: "Клиент «Рабочие папки»",
        description: "Корпоративная синхронизация файлов. Не отключайте, если используете Work Folders.",
    },
    WindowsFeatureOption {
        feature_name: "Printing-XPSServices-Features",
        label: "Службы XPS",
        description: "Поддержка печати и просмотра XPS-документов. Отключение затронет эти сценарии.",
    },
];

#[derive(Debug, Error)]
pub enum IsoBuilderError {
    #[error("создание и обслуживание ISO поддерживается только в Windows")]
    UnsupportedPlatform,
    #[error("файл исходного образа не найден: {0}")]
    SourceNotFound(PathBuf),
    #[error("ожидается ISO-файл: {0}")]
    InvalidIsoFile(PathBuf),
    #[error("установочный образ sources/install.wim или sources/install.esd не найден")]
    InstallImageNotFound,
    #[error("найдены одновременно install.wim и install.esd; источник неоднозначен")]
    AmbiguousInstallImages,
    #[error("набор разделённого install.swm некорректен: {0}")]
    InvalidSplitInstallImageSet(String),
    #[error("в исходном образе отсутствует загрузочный файл: {0}")]
    BootFileNotFound(PathBuf),
    #[error("в образе не найдено ни одной редакции Windows")]
    NoWindowsImages,
    #[error("не выбрана ни одна редакция Windows")]
    NoImagesSelected,
    #[error("неизвестное семейство Appx для удаления: {0}")]
    UnknownAppxRemovalFamily(String),
    #[error("семейство Appx выбрано несколько раз: {0}")]
    DuplicateAppxRemovalFamily(String),
    #[error("неизвестный компонент Windows для отключения: {0}")]
    UnknownOptionalFeature(String),
    #[error("компонент Windows выбран несколько раз: {0}")]
    DuplicateOptionalFeature(String),
    #[error("папка с драйверами не найдена или недоступна: {0}")]
    InvalidDriverDirectory(PathBuf),
    #[error("в папке не найдено ни одного INF-пакета драйверов: {0}")]
    NoDriverInfFiles(PathBuf),
    #[error("папка с драйверами пересекается с рабочей папкой сборки: {0}")]
    DriverDirectoryOverlapsWorkspace(PathBuf),
    #[error("папка драйверов содержит символическую ссылку, обработка запрещена: {0}")]
    DriverDirectoryContainsSymlink(PathBuf),
    #[error("манифест CAB/MSU-пакетов недоступен или имеет неверный формат: {0}")]
    InvalidUpdateManifest(PathBuf),
    #[error("ошибка манифеста CAB/MSU-пакетов: {0}")]
    UpdateManifestParse(String),
    #[error("недопустимый пакет обновления: {0}")]
    InvalidUpdatePackage(PathBuf),
    #[error("небезопасный относительный путь пакета обновления: {0}")]
    InvalidUpdatePackagePath(String),
    #[error("SHA-256 пакета обновления не совпадает с манифестом: {0}")]
    UpdatePackageHashMismatch(PathBuf),
    #[error("папка пакетов обновлений пересекается с рабочей папкой: {0}")]
    UpdatePackageOverlapsWorkspace(PathBuf),
    #[error("в образе есть незавершённые операции обслуживания: {0}")]
    PendingServicingOperations(String),
    #[error("индекс редакции указан несколько раз: {0}")]
    DuplicateImageIndex(u32),
    #[error("редакция с индексом {0} отсутствует в исходном образе")]
    UnknownImageIndex(u32),
    #[error("рабочая папка содержит файлы. Выберите новую пустую папку: {0}")]
    WorkspaceNotEmpty(PathBuf),
    #[error("итоговый ISO уже существует, перезапись запрещена: {0}")]
    OutputAlreadyExists(PathBuf),
    #[error("итоговый файл должен иметь расширение .iso: {0}")]
    InvalidOutputExtension(PathBuf),
    #[error("рабочая папка и итоговый ISO должны находиться в разных каталогах")]
    OutputInsideWorkspace,
    #[error("рабочая папка не должна находиться на исходном ISO")]
    WorkspaceOnSourceImage,
    #[error(
        "недостаточно свободного места на {volume}: требуется около {required_bytes} байт, доступно {available_bytes} байт"
    )]
    InsufficientDiskSpace {
        volume: PathBuf,
        required_bytes: u64,
        available_bytes: u64,
    },
    #[error("не удалось проверить свободное место для {path}: {message}")]
    DiskSpaceQueryFailed { path: PathBuf, message: String },
    #[error(
        "Windows не создала короткое имя для пути загрузчика. Выберите рабочую папку без пробелов: {0}"
    )]
    BootPathContainsSpaces(PathBuf),
    #[error("не удалось найти DISM.exe в Windows")]
    DismNotFound,
    #[error("встроенный механизм IMAPI2 не смог создать ISO: {0}")]
    Imapi2Failed(String),
    #[error(
        "в исходном ISO уже есть autounattend.xml. Для профиля ноутбука требуется объединить его настройки вручную; исходный файл не будет перезаписан"
    )]
    LaptopProfileAnswerFileConflict,
    #[error("OEM-сценарий уже существует и не будет перезаписан: {0}")]
    LaptopProfileScriptConflict(PathBuf),
    #[error("не найден oscdimg.exe для резервного создания ISO")]
    OscdimgNotFound,
    #[error("не удалось определить букву диска смонтированного ISO")]
    MountedVolumeNotFound,
    #[error("PowerShell завершился с кодом {code}: {output}")]
    PowerShellFailed { code: i32, output: String },
    #[error("{tool} завершился с кодом {code}: {output}")]
    ToolFailed {
        tool: &'static str,
        code: i32,
        output: String,
    },
    #[error("не удалось разобрать сведения DISM: {0}")]
    ImageInfoParse(String),
    #[error("не удалось сформировать манифест сборки: {0}")]
    ManifestSerialization(String),
    #[error("не удалось сериализовать инвентаризацию образа: {0}")]
    InventorySerialization(String),
    #[error("не удалось вычислить SHA-256 для файла: {0}")]
    HashCalculationFailed(PathBuf),
    #[error("итоговый ISO не прошёл проверку: {0}")]
    VerificationFailed(String),
    #[error("ошибка файловой системы: {0}")]
    Io(#[from] std::io::Error),
}

pub struct IsoBuilder;

impl OurWindowsModule for IsoBuilder {
    fn id(&self) -> &'static str {
        "iso-builder"
    }

    fn status(&self) -> ModuleStatus {
        ModuleStatus::InDevelopment
    }
}

/// Анализирует ISO без изменения его содержимого.
pub fn inspect_iso(source_iso: &Path) -> Result<IsoInspection, IsoBuilderError> {
    windows_impl::inspect_iso(source_iso)
}

/// Ищет необязательный oscdimg.exe для резервного создания ISO.
pub fn find_oscdimg() -> Option<PathBuf> {
    windows_impl::find_oscdimg()
}

/// Собирает новый установочный ISO из выбранных редакций исходного образа.
///
/// Исходный ISO не изменяется. Рабочие файлы сохраняются в указанной папке,
/// в том числе при ошибке, чтобы можно было изучить журнал DISM и повторить
/// операцию. Итоговый ISO не перезаписывается.
pub fn build_iso(
    plan: &IsoBuildPlan,
    mut report_progress: impl FnMut(BuildProgress),
) -> Result<IsoBuildReport, IsoBuilderError> {
    windows_impl::build_iso(plan, &mut report_progress)
}

#[cfg(test)]
mod tests {
    use super::{BuildStage, InstallImageKind, IsoBuilder, IsoBuilderError};
    use ourwindows_core::modules::{ModuleStatus, OurWindowsModule};

    #[test]
    fn iso_builder_reports_in_development_status() {
        assert_eq!(IsoBuilder.id(), "iso-builder");
        assert_eq!(IsoBuilder.status(), ModuleStatus::InDevelopment);
    }

    #[test]
    fn install_image_kind_has_expected_extensions() {
        assert_eq!(InstallImageKind::Wim.extension(), "wim");
        assert_eq!(InstallImageKind::Esd.extension(), "esd");
        assert_eq!(InstallImageKind::Swm.extension(), "swm");
    }

    #[test]
    fn build_stages_are_distinct_and_ordered_by_workflow() {
        let stages = [
            BuildStage::Preparing,
            BuildStage::CheckingSpace,
            BuildStage::CopyingMedia,
            BuildStage::ExportingImages,
            BuildStage::Servicing,
            BuildStage::Inventory,
            BuildStage::CreatingIso,
            BuildStage::Verifying,
            BuildStage::Hashing,
            BuildStage::Completed,
        ];
        for pair in stages.windows(2) {
            assert_ne!(pair[0], pair[1]);
        }
    }

    #[test]
    fn error_messages_do_not_imply_source_is_modified() {
        let error = IsoBuilderError::OutputAlreadyExists("result.iso".into());
        assert!(error.to_string().contains("перезапись запрещена"));
    }
}
