use std::{
    ffi::{OsStr, OsString},
    fs::{self, OpenOptions},
    io::{ErrorKind, Write},
    os::windows::ffi::{OsStrExt, OsStringExt},
    path::{Path, PathBuf},
    process::{Command, Output},
};

use crate::{
    APPX_REMOVAL_OPTIONS, BuildProgress, BuildStage, ImageInventory, InstallImageKind,
    IsoBuildPlan, IsoBuildReport, IsoBuilderError, IsoInspection, WINDOWS_FEATURE_OPTIONS,
    WindowsImageInfo,
    dism::parse_dism_image_info,
    inventory::{
        parse_driver_packages, parse_image_inventory, parse_optional_features,
        parse_provisioned_appx_packages, parse_servicing_packages,
    },
    updates::{parse_update_manifest, validate_relative_package_path},
};
use serde::Serialize;
use windows::{
    Win32::System::Registry::{HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ, RegGetValueW},
    core::PCWSTR,
};

const MOUNT_SCRIPT: &str = r#"
$ErrorActionPreference = 'Stop'
[Console]::OutputEncoding = [System.Text.Encoding]::UTF8
$path = $env:OURWINDOWS_ISO_PATH
$mountedByThisProcess = $true
$disk = Get-DiskImage -ImagePath $path -ErrorAction SilentlyContinue
if ($null -ne $disk -and $disk.Attached) {
    $mountedByThisProcess = $false
} else {
    $disk = Mount-DiskImage -ImagePath $path -StorageType ISO -Access ReadOnly -PassThru -ErrorAction Stop
}
$volume = $disk | Get-Volume -ErrorAction Stop | Where-Object { $_.DriveLetter } | Select-Object -First 1
if ($null -eq $volume) {
    if ($mountedByThisProcess) {
        Dismount-DiskImage -ImagePath $path -ErrorAction SilentlyContinue
    }
    throw 'Mounted ISO volume has no drive letter.'
}
[Console]::Out.WriteLine(('{0}|{1}|{2}' -f $volume.DriveLetter, [int]$mountedByThisProcess, $volume.FileSystemLabel))
"#;

const DISMOUNT_SCRIPT: &str = r#"
$ErrorActionPreference = 'Stop'
Dismount-DiskImage -ImagePath $env:OURWINDOWS_ISO_PATH -ErrorAction Stop
"#;

struct MountedIso {
    source_iso: PathBuf,
    root: PathBuf,
    mounted_by_this_process: bool,
    volume_label: Option<String>,
}

impl MountedIso {
    fn mount(source_iso: &Path) -> Result<Self, IsoBuilderError> {
        let output = run_powershell(MOUNT_SCRIPT, source_iso)?;
        if !output.status.success() {
            return Err(power_shell_error(output));
        }

        let stdout = String::from_utf8_lossy(&output.stdout);
        let marker = stdout
            .lines()
            .rev()
            .find(|line| line.trim().contains('|'))
            .ok_or(IsoBuilderError::MountedVolumeNotFound)?;
        let mut fields = marker.trim().splitn(3, '|');
        let drive_letter = fields.next().unwrap_or_default().trim();
        let mounted_flag = fields.next().unwrap_or_default().trim();
        let volume_label = fields.next().unwrap_or_default().trim();

        if drive_letter.len() != 1 || !drive_letter.as_bytes()[0].is_ascii_alphabetic() {
            return Err(IsoBuilderError::MountedVolumeNotFound);
        }

        let mounted_by_this_process = match mounted_flag {
            "1" => true,
            "0" => false,
            _ => return Err(IsoBuilderError::MountedVolumeNotFound),
        };

        Ok(Self {
            source_iso: source_iso.to_path_buf(),
            root: PathBuf::from(format!("{drive_letter}:\\")),
            mounted_by_this_process,
            volume_label: if volume_label.is_empty() {
                None
            } else {
                Some(volume_label.to_owned())
            },
        })
    }
}

impl MountedIso {
    fn dismount(&mut self) -> Result<(), IsoBuilderError> {
        if !self.mounted_by_this_process {
            return Ok(());
        }

        let output = run_powershell(DISMOUNT_SCRIPT, &self.source_iso)?;
        if !output.status.success() {
            return Err(power_shell_error(output));
        }

        self.mounted_by_this_process = false;
        Ok(())
    }
}

impl Drop for MountedIso {
    fn drop(&mut self) {
        let _ = self.dismount();
    }
}

fn run_powershell(script: &str, iso_path: &Path) -> Result<Output, IsoBuilderError> {
    Command::new("powershell.exe")
        .args([
            OsStr::new("-NoLogo"),
            OsStr::new("-NoProfile"),
            OsStr::new("-NonInteractive"),
            OsStr::new("-Command"),
            OsStr::new(script),
        ])
        .env("OURWINDOWS_ISO_PATH", iso_path)
        .output()
        .map_err(IsoBuilderError::Io)
}

fn power_shell_error(output: Output) -> IsoBuilderError {
    IsoBuilderError::PowerShellFailed {
        code: output.status.code().unwrap_or(-1),
        output: format!(
            "{}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        )
        .trim()
        .to_owned(),
    }
}

struct DismClient {
    executable: PathBuf,
}

impl DismClient {
    fn discover() -> Result<Self, IsoBuilderError> {
        let system_root = std::env::var_os("SystemRoot").ok_or(IsoBuilderError::DismNotFound)?;
        let candidate = PathBuf::from(system_root).join("System32").join("Dism.exe");
        if candidate.is_file() {
            Ok(Self {
                executable: candidate,
            })
        } else {
            Err(IsoBuilderError::DismNotFound)
        }
    }

    fn run(&self, args: Vec<OsString>) -> Result<String, IsoBuilderError> {
        let output = Command::new(&self.executable)
            .arg("/English")
            .args(args)
            .output()?;

        if !output.status.success() {
            return Err(IsoBuilderError::ToolFailed {
                tool: "DISM",
                code: output.status.code().unwrap_or(-1),
                output: format!(
                    "{}{}",
                    String::from_utf8_lossy(&output.stdout),
                    String::from_utf8_lossy(&output.stderr)
                )
                .trim()
                .to_owned(),
            });
        }

        Ok(String::from_utf8_lossy(&output.stdout).into_owned())
    }

    fn get_images(&self, image_file: &Path) -> Result<Vec<WindowsImageInfo>, IsoBuilderError> {
        let output = self.run(vec![
            OsString::from("/Get-WimInfo"),
            path_argument("/WimFile:", image_file),
        ])?;
        parse_dism_image_info(&output)
    }

    fn export_image(
        &self,
        source_file: &Path,
        source_index: u32,
        destination_file: &Path,
        swm_file_pattern: Option<&Path>,
    ) -> Result<(), IsoBuilderError> {
        let args = export_image_arguments(
            source_file,
            source_index,
            destination_file,
            swm_file_pattern,
        );
        self.run(args)?;
        Ok(())
    }

    fn mount_image_read_only(
        &self,
        image_file: &Path,
        image_index: u32,
        mount_directory: &Path,
    ) -> Result<(), IsoBuilderError> {
        self.mount_image(image_file, image_index, mount_directory, true)
    }

    fn mount_image_for_servicing(
        &self,
        image_file: &Path,
        image_index: u32,
        mount_directory: &Path,
    ) -> Result<(), IsoBuilderError> {
        self.mount_image(image_file, image_index, mount_directory, false)
    }

    fn mount_image(
        &self,
        image_file: &Path,
        image_index: u32,
        mount_directory: &Path,
        read_only: bool,
    ) -> Result<(), IsoBuilderError> {
        let mut args = vec![
            OsString::from("/Mount-Image"),
            path_argument("/ImageFile:", image_file),
            OsString::from(format!("/Index:{image_index}")),
            path_argument("/MountDir:", mount_directory),
        ];
        if read_only {
            args.push(OsString::from("/ReadOnly"));
        }
        args.push(OsString::from("/CheckIntegrity"));
        self.run(args)?;
        Ok(())
    }

    fn dismount_image_discard(&self, mount_directory: &Path) -> Result<(), IsoBuilderError> {
        self.run(vec![
            OsString::from("/Unmount-Image"),
            path_argument("/MountDir:", mount_directory),
            OsString::from("/Discard"),
        ])?;
        Ok(())
    }

    fn dismount_image_commit(&self, mount_directory: &Path) -> Result<(), IsoBuilderError> {
        self.run(vec![
            OsString::from("/Unmount-Image"),
            path_argument("/MountDir:", mount_directory),
            OsString::from("/Commit"),
            OsString::from("/CheckIntegrity"),
        ])?;
        Ok(())
    }

    fn get_provisioned_appx_packages(
        &self,
        mount_directory: &Path,
    ) -> Result<Vec<crate::ProvisionedAppxInventory>, IsoBuilderError> {
        let output = self.run(vec![
            path_argument("/Image:", mount_directory),
            OsString::from("/Get-ProvisionedAppxPackages"),
        ])?;
        Ok(parse_provisioned_appx_packages(&output))
    }

    fn remove_provisioned_appx_package(
        &self,
        mount_directory: &Path,
        package_name: &str,
    ) -> Result<(), IsoBuilderError> {
        self.run(vec![
            path_argument("/Image:", mount_directory),
            OsString::from("/Remove-ProvisionedAppxPackage"),
            OsString::from(format!("/PackageName:{package_name}")),
        ])?;
        Ok(())
    }

    fn get_optional_features(
        &self,
        mount_directory: &Path,
    ) -> Result<Vec<crate::OptionalFeatureInventory>, IsoBuilderError> {
        let output = self.run(vec![
            path_argument("/Image:", mount_directory),
            OsString::from("/Get-Features"),
            OsString::from("/Format:List"),
        ])?;
        Ok(parse_optional_features(&output))
    }

    fn disable_optional_feature(
        &self,
        mount_directory: &Path,
        feature_name: &str,
    ) -> Result<(), IsoBuilderError> {
        self.run(vec![
            path_argument("/Image:", mount_directory),
            OsString::from("/Disable-Feature"),
            OsString::from(format!("/FeatureName:{feature_name}")),
        ])?;
        Ok(())
    }

    fn get_driver_packages(
        &self,
        mount_directory: &Path,
    ) -> Result<Vec<crate::WindowsDriverInventory>, IsoBuilderError> {
        let output = self.run(vec![
            path_argument("/Image:", mount_directory),
            OsString::from("/Get-Drivers"),
            OsString::from("/All"),
            OsString::from("/Format:List"),
        ])?;
        Ok(parse_driver_packages(&output))
    }

    fn add_driver_packages(
        &self,
        mount_directory: &Path,
        driver_directory: &Path,
    ) -> Result<(), IsoBuilderError> {
        self.run(vec![
            path_argument("/Image:", mount_directory),
            OsString::from("/Add-Driver"),
            path_argument("/Driver:", driver_directory),
            OsString::from("/Recurse"),
        ])?;
        Ok(())
    }

    fn get_servicing_packages(
        &self,
        mount_directory: &Path,
    ) -> Result<Vec<crate::ServicingPackageInventory>, IsoBuilderError> {
        let output = self.run(vec![
            path_argument("/Image:", mount_directory),
            OsString::from("/Get-Packages"),
            OsString::from("/Format:List"),
        ])?;
        Ok(parse_servicing_packages(&output))
    }

    fn add_update_packages(
        &self,
        mount_directory: &Path,
        packages: &[ResolvedUpdatePackage],
    ) -> Result<(), IsoBuilderError> {
        let mut args = vec![
            path_argument("/Image:", mount_directory),
            OsString::from("/Add-Package"),
        ];
        // Preserve manifest order. DISM receives only individually verified files.
        for package in packages {
            args.push(path_argument("/PackagePath:", &package.path));
        }
        args.push(OsString::from("/PreventPending"));
        self.run(args)?;
        Ok(())
    }

    fn read_image_inventory(
        &self,
        mount_directory: &Path,
        source_index: u32,
        exported_index: u32,
        image_name: String,
    ) -> Result<ImageInventory, IsoBuilderError> {
        let image_argument = path_argument("/Image:", mount_directory);
        let appx = self.run(vec![
            image_argument.clone(),
            OsString::from("/Get-ProvisionedAppxPackages"),
        ])?;
        let features = self.run(vec![
            image_argument.clone(),
            OsString::from("/Get-Features"),
            OsString::from("/Format:List"),
        ])?;
        let drivers = self.run(vec![
            image_argument.clone(),
            OsString::from("/Get-Drivers"),
            OsString::from("/All"),
            OsString::from("/Format:List"),
        ])?;
        let packages = self.run(vec![
            image_argument,
            OsString::from("/Get-Packages"),
            OsString::from("/Format:List"),
        ])?;

        Ok(parse_image_inventory(
            source_index,
            exported_index,
            image_name,
            &appx,
            &features,
            &drivers,
            &packages,
        ))
    }
}

struct MountedWim<'a> {
    dism: &'a DismClient,
    mount_directory: PathBuf,
    mounted: bool,
}

impl<'a> MountedWim<'a> {
    fn mount(
        dism: &'a DismClient,
        image_file: &Path,
        image_index: u32,
        mount_directory: PathBuf,
    ) -> Result<Self, IsoBuilderError> {
        Self::mount_with_access(dism, image_file, image_index, mount_directory, true)
    }

    fn mount_for_servicing(
        dism: &'a DismClient,
        image_file: &Path,
        image_index: u32,
        mount_directory: PathBuf,
    ) -> Result<Self, IsoBuilderError> {
        Self::mount_with_access(dism, image_file, image_index, mount_directory, false)
    }

    fn mount_with_access(
        dism: &'a DismClient,
        image_file: &Path,
        image_index: u32,
        mount_directory: PathBuf,
        read_only: bool,
    ) -> Result<Self, IsoBuilderError> {
        fs::create_dir(&mount_directory)?;
        let mount_result = if read_only {
            dism.mount_image_read_only(image_file, image_index, &mount_directory)
        } else {
            dism.mount_image_for_servicing(image_file, image_index, &mount_directory)
        };
        if let Err(error) = mount_result {
            let _ = fs::remove_dir(&mount_directory);
            return Err(error);
        }

        Ok(Self {
            dism,
            mount_directory,
            mounted: true,
        })
    }

    fn path(&self) -> &Path {
        &self.mount_directory
    }

    fn dismount(&mut self) -> Result<(), IsoBuilderError> {
        if !self.mounted {
            return Ok(());
        }

        self.dism.dismount_image_discard(&self.mount_directory)?;
        self.mounted = false;
        fs::remove_dir(&self.mount_directory)?;
        Ok(())
    }

    fn commit(&mut self) -> Result<(), IsoBuilderError> {
        if !self.mounted {
            return Ok(());
        }

        self.dism.dismount_image_commit(&self.mount_directory)?;
        self.mounted = false;
        fs::remove_dir(&self.mount_directory)?;
        Ok(())
    }
}

impl Drop for MountedWim<'_> {
    fn drop(&mut self) {
        if self.mounted
            && self
                .dism
                .dismount_image_discard(&self.mount_directory)
                .is_ok()
        {
            self.mounted = false;
            let _ = fs::remove_dir(&self.mount_directory);
        }
    }
}

fn remove_provisioned_appx_packages(
    dism: &DismClient,
    wim_file: &Path,
    exported_image: &WindowsImageInfo,
    selected_families: &[String],
    workspace: &Path,
) -> Result<Vec<String>, IsoBuilderError> {
    let mount_directory = workspace.join(format!("servicing-mount-{}", exported_image.index));
    let mut mounted =
        MountedWim::mount_for_servicing(dism, wim_file, exported_image.index, mount_directory)?;

    let provisioned_packages = dism.get_provisioned_appx_packages(mounted.path())?;
    let mut package_names = provisioned_packages
        .iter()
        .filter_map(|package| package.package_name.as_ref())
        .filter(|package_name| {
            selected_families
                .iter()
                .any(|family| package_matches_family(package_name, family))
        })
        .cloned()
        .collect::<Vec<_>>();
    package_names.sort_unstable();
    package_names.dedup();

    for package_name in &package_names {
        dism.remove_provisioned_appx_package(mounted.path(), package_name)?;
    }

    if package_names.is_empty() {
        mounted.dismount()?;
        return Ok(package_names);
    }

    mounted.commit()?;

    // Проверяем результат уже после фиксации изменений в WIM.
    let verification_directory =
        workspace.join(format!("appx-verification-mount-{}", exported_image.index));
    let mut verification_mount =
        MountedWim::mount(dism, wim_file, exported_image.index, verification_directory)?;
    let packages_after_servicing = dism.get_provisioned_appx_packages(verification_mount.path())?;
    let remaining = selected_appx_packages_remaining(&packages_after_servicing, selected_families);
    verification_mount.dismount()?;

    if !remaining.is_empty() {
        return Err(IsoBuilderError::VerificationFailed(format!(
            "после фиксации WIM остались отмеченные Appx-пакеты: {}",
            remaining.join(", ")
        )));
    }

    Ok(package_names)
}

fn selected_appx_packages_remaining(
    packages: &[crate::ProvisionedAppxInventory],
    selected_families: &[String],
) -> Vec<String> {
    let mut remaining = packages
        .iter()
        .filter_map(|package| package.package_name.as_ref())
        .filter(|package_name| {
            selected_families
                .iter()
                .any(|family| package_matches_family(package_name, family))
        })
        .cloned()
        .collect::<Vec<_>>();
    remaining.sort_unstable();
    remaining.dedup();
    remaining
}

fn package_matches_family(package_name: &str, family: &str) -> bool {
    package_name
        .get(..family.len())
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case(family))
        && package_name.as_bytes().get(family.len()) == Some(&b'_')
}

fn validate_appx_removal_selection(families: &[String]) -> Result<(), IsoBuilderError> {
    let mut seen = std::collections::HashSet::new();
    for family in families {
        let normalized = family.to_ascii_lowercase();
        if !seen.insert(normalized) {
            return Err(IsoBuilderError::DuplicateAppxRemovalFamily(family.clone()));
        }
        if !APPX_REMOVAL_OPTIONS
            .iter()
            .any(|option| option.package_family.eq_ignore_ascii_case(family))
        {
            return Err(IsoBuilderError::UnknownAppxRemovalFamily(family.clone()));
        }
    }
    Ok(())
}

#[derive(Clone, Debug)]
struct DriverDirectoryInfo {
    path: PathBuf,
    inf_count: u64,
    total_bytes: u64,
}

fn inspect_driver_directory(path: &Path) -> Result<DriverDirectoryInfo, IsoBuilderError> {
    let canonical = path
        .canonicalize()
        .map_err(|_| IsoBuilderError::InvalidDriverDirectory(path.to_path_buf()))?;
    if !canonical.is_dir() {
        return Err(IsoBuilderError::InvalidDriverDirectory(canonical));
    }

    let (inf_count, total_bytes) = scan_driver_directory(&canonical)?;
    if inf_count == 0 {
        return Err(IsoBuilderError::NoDriverInfFiles(canonical));
    }

    Ok(DriverDirectoryInfo {
        path: canonical,
        inf_count,
        total_bytes,
    })
}

fn scan_driver_directory(directory: &Path) -> Result<(u64, u64), IsoBuilderError> {
    let mut inf_count = 0u64;
    let mut total_bytes = 0u64;

    for entry in fs::read_dir(directory)? {
        let entry = entry?;
        let path = entry.path();
        let file_type = entry.file_type()?;
        if file_type.is_symlink() {
            return Err(IsoBuilderError::DriverDirectoryContainsSymlink(path));
        }
        if file_type.is_dir() {
            let (nested_inf_count, nested_bytes) = scan_driver_directory(&path)?;
            inf_count = inf_count.saturating_add(nested_inf_count);
            total_bytes = total_bytes.saturating_add(nested_bytes);
        } else if file_type.is_file() {
            total_bytes = total_bytes.saturating_add(entry.metadata()?.len());
            if path
                .extension()
                .is_some_and(|extension| extension.eq_ignore_ascii_case("inf"))
            {
                inf_count = inf_count.saturating_add(1);
            }
        }
    }

    Ok((inf_count, total_bytes))
}

fn newly_added_driver_packages(
    before: &[crate::WindowsDriverInventory],
    after: &[crate::WindowsDriverInventory],
) -> Vec<String> {
    let existing = before
        .iter()
        .map(|driver| driver.published_name.to_ascii_lowercase())
        .collect::<std::collections::HashSet<_>>();
    let mut added = after
        .iter()
        .filter(|driver| !existing.contains(&driver.published_name.to_ascii_lowercase()))
        .map(|driver| driver.published_name.clone())
        .collect::<Vec<_>>();
    added.sort_unstable_by_key(|name| name.to_ascii_lowercase());
    added.dedup_by(|left, right| left.eq_ignore_ascii_case(right));
    added
}

#[derive(Clone, Debug)]
struct ResolvedUpdatePackage {
    label: String,
    path: PathBuf,
    sha256: String,
    size_bytes: u64,
}

struct UpdatePackageSource {
    manifest_path: PathBuf,
    packages: Vec<ResolvedUpdatePackage>,
    total_bytes: u64,
}

fn load_update_packages(manifest_path: &Path) -> Result<UpdatePackageSource, IsoBuilderError> {
    let metadata = fs::symlink_metadata(manifest_path)
        .map_err(|_| IsoBuilderError::InvalidUpdateManifest(manifest_path.to_path_buf()))?;
    if metadata.file_type().is_symlink()
        || !metadata.is_file()
        || !manifest_path
            .extension()
            .is_some_and(|extension| extension.eq_ignore_ascii_case("toml"))
        || metadata.len() > 64 * 1024
    {
        return Err(IsoBuilderError::InvalidUpdateManifest(
            manifest_path.to_path_buf(),
        ));
    }

    let canonical_manifest = manifest_path
        .canonicalize()
        .map_err(|_| IsoBuilderError::InvalidUpdateManifest(manifest_path.to_path_buf()))?;
    let manifest_directory = canonical_manifest
        .parent()
        .ok_or_else(|| IsoBuilderError::InvalidUpdateManifest(canonical_manifest.clone()))?
        .to_path_buf();
    let contents = fs::read_to_string(&canonical_manifest)?;
    let manifest =
        parse_update_manifest(&contents).map_err(IsoBuilderError::UpdateManifestParse)?;

    let mut packages = Vec::with_capacity(manifest.packages.len());
    let mut total_bytes = 0u64;
    for entry in manifest.packages {
        let relative_path = validate_relative_package_path(&entry.path)
            .map_err(IsoBuilderError::InvalidUpdatePackagePath)?;
        let mut candidate = manifest_directory.clone();

        for component in relative_path.components() {
            let std::path::Component::Normal(name) = component else {
                return Err(IsoBuilderError::InvalidUpdatePackagePath(
                    entry.path.clone(),
                ));
            };
            candidate.push(name);
            let component_metadata = fs::symlink_metadata(&candidate)
                .map_err(|_| IsoBuilderError::InvalidUpdatePackage(candidate.clone()))?;
            if component_metadata.file_type().is_symlink() {
                return Err(IsoBuilderError::InvalidUpdatePackage(candidate));
            }
        }

        let canonical_package = candidate
            .canonicalize()
            .map_err(|_| IsoBuilderError::InvalidUpdatePackage(candidate.clone()))?;
        if !canonical_package.starts_with(&manifest_directory) || !canonical_package.is_file() {
            return Err(IsoBuilderError::InvalidUpdatePackage(canonical_package));
        }

        let actual_hash = sha256_file(&canonical_package)?;
        if !actual_hash.eq_ignore_ascii_case(&entry.sha256) {
            return Err(IsoBuilderError::UpdatePackageHashMismatch(
                canonical_package,
            ));
        }

        let size_bytes = fs::metadata(&canonical_package)?.len();
        total_bytes = total_bytes.saturating_add(size_bytes);
        packages.push(ResolvedUpdatePackage {
            label: entry.label,
            path: canonical_package,
            sha256: actual_hash,
            size_bytes,
        });
    }

    Ok(UpdatePackageSource {
        manifest_path: canonical_manifest,
        packages,
        total_bytes,
    })
}

fn newly_added_servicing_packages(
    before: &[crate::ServicingPackageInventory],
    after: &[crate::ServicingPackageInventory],
) -> Vec<String> {
    let existing = before
        .iter()
        .map(|package| package.identity.to_ascii_lowercase())
        .collect::<std::collections::HashSet<_>>();
    let mut added = after
        .iter()
        .filter(|package| !existing.contains(&package.identity.to_ascii_lowercase()))
        .map(|package| package.identity.clone())
        .collect::<Vec<_>>();
    added.sort_unstable_by_key(|identity| identity.to_ascii_lowercase());
    added.dedup_by(|left, right| left.eq_ignore_ascii_case(right));
    added
}

fn pending_servicing_operations(packages: &[crate::ServicingPackageInventory]) -> Vec<String> {
    let mut pending = packages
        .iter()
        .filter(|package| {
            package
                .state
                .as_deref()
                .is_some_and(|state| state.to_ascii_lowercase().contains("pending"))
        })
        .map(|package| {
            format!(
                "{} ({})",
                package.identity,
                package.state.as_deref().unwrap_or("pending")
            )
        })
        .collect::<Vec<_>>();
    pending.sort_unstable();
    pending
}

fn add_update_packages_to_image(
    dism: &DismClient,
    wim_file: &Path,
    exported_image: &WindowsImageInfo,
    packages: &[ResolvedUpdatePackage],
    workspace: &Path,
) -> Result<Vec<String>, IsoBuilderError> {
    let mount_directory =
        workspace.join(format!("update-servicing-mount-{}", exported_image.index));
    let mut mounted =
        MountedWim::mount_for_servicing(dism, wim_file, exported_image.index, mount_directory)?;

    let before = dism.get_servicing_packages(mounted.path())?;
    let pending = pending_servicing_operations(&before);
    if !pending.is_empty() {
        return Err(IsoBuilderError::PendingServicingOperations(
            pending.join(", "),
        ));
    }

    dism.add_update_packages(mounted.path(), packages)?;
    mounted.commit()?;

    // Verify the committed WIM, not the transient mount. Install Pending is
    // an expected offline servicing state and is deliberately not rejected here.
    let verification_directory = workspace.join(format!(
        "update-verification-mount-{}",
        exported_image.index
    ));
    let mut verification_mount =
        MountedWim::mount(dism, wim_file, exported_image.index, verification_directory)?;
    let after = dism.get_servicing_packages(verification_mount.path())?;
    let added = newly_added_servicing_packages(&before, &after);
    verification_mount.dismount()?;

    Ok(added)
}

fn add_driver_packages_to_image(
    dism: &DismClient,
    wim_file: &Path,
    exported_image: &WindowsImageInfo,
    driver_directory: &Path,
    workspace: &Path,
) -> Result<Vec<String>, IsoBuilderError> {
    let mount_directory =
        workspace.join(format!("driver-servicing-mount-{}", exported_image.index));
    let mut mounted =
        MountedWim::mount_for_servicing(dism, wim_file, exported_image.index, mount_directory)?;

    let before = dism.get_driver_packages(mounted.path())?;
    dism.add_driver_packages(mounted.path(), driver_directory)?;
    mounted.commit()?;

    // Читаем состояние уже зафиксированного WIM.
    let verification_directory = workspace.join(format!(
        "driver-verification-mount-{}",
        exported_image.index
    ));
    let mut verification_mount =
        MountedWim::mount(dism, wim_file, exported_image.index, verification_directory)?;
    let after = dism.get_driver_packages(verification_mount.path())?;
    let added = newly_added_driver_packages(&before, &after);
    verification_mount.dismount()?;

    Ok(added)
}

#[derive(Serialize)]
struct BootWimImageManifest {
    index: u32,
    name: String,
    added_driver_packages: Vec<String>,
}

fn add_driver_packages_to_boot_wim(
    dism: &DismClient,
    boot_wim: &Path,
    driver_directory: &Path,
    workspace: &Path,
) -> Result<Vec<BootWimImageManifest>, IsoBuilderError> {
    let images = dism.get_images(boot_wim)?;
    if images.is_empty() {
        return Err(IsoBuilderError::NoWindowsImages);
    }

    let servicing_workspace = workspace.join("boot-wim-servicing");
    fs::create_dir(&servicing_workspace)?;
    let mut results = Vec::with_capacity(images.len());
    for image in images {
        let added_driver_packages = add_driver_packages_to_image(
            dism,
            boot_wim,
            &image,
            driver_directory,
            &servicing_workspace,
        )?;
        results.push(BootWimImageManifest {
            index: image.index,
            name: image.name,
            added_driver_packages,
        });
    }
    Ok(results)
}

fn validate_optional_feature_selection(names: &[String]) -> Result<(), IsoBuilderError> {
    let mut seen = std::collections::HashSet::new();
    for name in names {
        let normalized = name.to_ascii_lowercase();
        if !seen.insert(normalized) {
            return Err(IsoBuilderError::DuplicateOptionalFeature(name.clone()));
        }
        if !WINDOWS_FEATURE_OPTIONS
            .iter()
            .any(|option| option.feature_name.eq_ignore_ascii_case(name))
        {
            return Err(IsoBuilderError::UnknownOptionalFeature(name.clone()));
        }
    }
    Ok(())
}

fn selected_enabled_optional_features(
    features: &[crate::OptionalFeatureInventory],
    selected_names: &[String],
) -> Result<Vec<String>, IsoBuilderError> {
    let mut enabled = Vec::new();
    for selected_name in selected_names {
        let Some(feature) = features
            .iter()
            .find(|feature| feature.name.eq_ignore_ascii_case(selected_name))
        else {
            // Компонент может отсутствовать в конкретной редакции Windows.
            continue;
        };
        match feature.state.as_deref().map(str::trim) {
            Some(state) if state.eq_ignore_ascii_case("Enabled") => {
                enabled.push(feature.name.clone());
            }
            Some(state)
                if state.eq_ignore_ascii_case("Disabled")
                    || state.eq_ignore_ascii_case("Disabled with Payload Removed")
                    || state.eq_ignore_ascii_case("DisabledWithPayloadRemoved") => {}
            state => {
                return Err(IsoBuilderError::VerificationFailed(format!(
                    "невозможно безопасно отключить компонент {}: состояние DISM {:?}",
                    feature.name, state
                )));
            }
        }
    }
    enabled.sort_unstable_by_key(|name| name.to_ascii_lowercase());
    enabled.dedup_by(|left, right| left.eq_ignore_ascii_case(right));
    Ok(enabled)
}

fn optional_features_not_disabled(
    features: &[crate::OptionalFeatureInventory],
    disabled_names: &[String],
) -> Vec<String> {
    let mut remaining = disabled_names
        .iter()
        .filter_map(|name| {
            let Some(feature) = features
                .iter()
                .find(|feature| feature.name.eq_ignore_ascii_case(name))
            else {
                return Some(format!("{name} (не найден после фиксации WIM)"));
            };
            let disabled = feature.state.as_deref().is_some_and(|state| {
                state.trim().eq_ignore_ascii_case("Disabled")
                    || state
                        .trim()
                        .eq_ignore_ascii_case("Disabled with Payload Removed")
                    || state
                        .trim()
                        .eq_ignore_ascii_case("DisabledWithPayloadRemoved")
            });
            (!disabled).then(|| {
                format!(
                    "{} (состояние: {})",
                    feature.name,
                    feature.state.as_deref().unwrap_or("неизвестно")
                )
            })
        })
        .collect::<Vec<_>>();
    remaining.sort_unstable();
    remaining
}

fn disable_optional_features(
    dism: &DismClient,
    wim_file: &Path,
    exported_image: &WindowsImageInfo,
    selected_names: &[String],
    workspace: &Path,
) -> Result<Vec<String>, IsoBuilderError> {
    let mount_directory =
        workspace.join(format!("feature-servicing-mount-{}", exported_image.index));
    let mut mounted =
        MountedWim::mount_for_servicing(dism, wim_file, exported_image.index, mount_directory)?;

    let features = dism.get_optional_features(mounted.path())?;
    let enabled = selected_enabled_optional_features(&features, selected_names)?;
    if enabled.is_empty() {
        mounted.dismount()?;
        return Ok(enabled);
    }

    for feature_name in &enabled {
        dism.disable_optional_feature(mounted.path(), feature_name)?;
    }
    mounted.commit()?;

    // Сверяем фактическое состояние после записи изменений в WIM.
    let verification_directory = workspace.join(format!(
        "feature-verification-mount-{}",
        exported_image.index
    ));
    let mut verification_mount =
        MountedWim::mount(dism, wim_file, exported_image.index, verification_directory)?;
    let features_after = dism.get_optional_features(verification_mount.path())?;
    let remaining = optional_features_not_disabled(&features_after, &enabled);
    verification_mount.dismount()?;

    if !remaining.is_empty() {
        return Err(IsoBuilderError::VerificationFailed(format!(
            "после фиксации WIM компоненты не отключены: {}",
            remaining.join(", ")
        )));
    }

    Ok(enabled)
}

fn collect_image_inventory(
    dism: &DismClient,
    wim_file: &Path,
    source_image: &WindowsImageInfo,
    exported_image: &WindowsImageInfo,
    workspace: &Path,
) -> Result<ImageInventory, IsoBuilderError> {
    let mount_directory = workspace.join(format!("inventory-mount-{}", exported_image.index));
    let mut mounted = MountedWim::mount(dism, wim_file, exported_image.index, mount_directory)?;

    let inventory = dism.read_image_inventory(
        mounted.path(),
        source_image.index,
        exported_image.index,
        exported_image.name.clone(),
    );
    let dismount_result = mounted.dismount();
    let inventory = inventory?;
    dismount_result?;
    Ok(inventory)
}

fn write_image_inventory(
    workspace: &Path,
    inventory: &[ImageInventory],
) -> Result<PathBuf, IsoBuilderError> {
    let contents = toml::to_string_pretty(inventory)
        .map_err(|error| IsoBuilderError::InventorySerialization(error.to_string()))?;
    let inventory_path = workspace.join("image-inventory.toml");
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&inventory_path)?;
    file.write_all(contents.as_bytes())?;
    file.sync_all()?;
    Ok(inventory_path)
}

fn export_image_arguments(
    source_file: &Path,
    source_index: u32,
    destination_file: &Path,
    swm_file_pattern: Option<&Path>,
) -> Vec<OsString> {
    let destination_is_new = !destination_file.exists();
    let mut args = vec![
        OsString::from("/Export-Image"),
        path_argument("/SourceImageFile:", source_file),
        OsString::from(format!("/SourceIndex:{source_index}")),
        path_argument("/DestinationImageFile:", destination_file),
    ];

    if let Some(pattern) = swm_file_pattern {
        args.push(path_argument("/SWMFile:", pattern));
    }

    // DISM accepts /Compress only while creating the destination WIM.
    // Subsequent image exports append to that WIM and inherit its compression.
    if destination_is_new {
        args.push(OsString::from("/Compress:max"));
    }

    args.push(OsString::from("/CheckIntegrity"));
    args
}

fn path_argument(prefix: &str, path: &Path) -> OsString {
    let mut argument = OsString::from(prefix);
    argument.push(path.as_os_str());
    argument
}

#[derive(Debug)]
struct InstallImageSource {
    primary_file: PathBuf,
    kind: InstallImageKind,
    files: Vec<PathBuf>,
}

impl InstallImageSource {
    fn swm_file_pattern(&self) -> Option<PathBuf> {
        (self.kind == InstallImageKind::Swm)
            .then(|| self.primary_file.with_file_name("install*.swm"))
    }
}

fn inspect_mounted_iso(
    mounted: &MountedIso,
    dism: &DismClient,
) -> Result<(IsoInspection, InstallImageSource), IsoBuilderError> {
    let sources_directory = mounted.root.join("sources");
    if !sources_directory.is_dir() || !sources_directory.join("boot.wim").is_file() {
        return Err(IsoBuilderError::BootFileNotFound(
            sources_directory.join("boot.wim"),
        ));
    }

    let install_image = find_install_image(&sources_directory)?;
    let images = dism.get_images(&install_image.primary_file)?;
    if images.is_empty() {
        return Err(IsoBuilderError::NoWindowsImages);
    }

    let bios_boot = mounted.root.join("boot").join("etfsboot.com").is_file();
    let uefi_boot = mounted
        .root
        .join("efi")
        .join("microsoft")
        .join("boot")
        .join("efisys.bin")
        .is_file();

    if !bios_boot && !uefi_boot {
        return Err(IsoBuilderError::BootFileNotFound(
            mounted
                .root
                .join("boot/etfsboot.com или efi/microsoft/boot/efisys.bin"),
        ));
    }

    Ok((
        IsoInspection {
            source_iso: mounted.source_iso.clone(),
            install_image_kind: install_image.kind,
            images,
            has_bios_boot: bios_boot,
            has_uefi_boot: uefi_boot,
            volume_label: mounted.volume_label.clone(),
        },
        install_image,
    ))
}

fn split_install_image_files(sources_directory: &Path) -> Result<Vec<PathBuf>, IsoBuilderError> {
    let mut first_part = None;
    let mut numbered_parts = std::collections::BTreeMap::<u32, PathBuf>::new();

    for entry in fs::read_dir(sources_directory)? {
        let entry = entry?;
        if !entry.file_type()?.is_file() {
            continue;
        }

        let file_name = entry.file_name().to_string_lossy().to_ascii_lowercase();
        if !file_name.starts_with("install") || !file_name.ends_with(".swm") {
            continue;
        }

        let part_number = &file_name["install".len()..file_name.len() - ".swm".len()];
        let path = entry.path();

        if part_number.is_empty() {
            if first_part.replace(path).is_some() {
                return Err(IsoBuilderError::InvalidSplitInstallImageSet(
                    "найдено несколько файлов install.swm".to_owned(),
                ));
            }
            continue;
        }

        let number = part_number
            .parse::<u32>()
            .ok()
            .filter(|number| *number >= 2);
        let Some(number) = number else {
            return Err(IsoBuilderError::InvalidSplitInstallImageSet(format!(
                "неожиданное имя части: {file_name}"
            )));
        };

        if numbered_parts.insert(number, path).is_some() {
            return Err(IsoBuilderError::InvalidSplitInstallImageSet(format!(
                "номер части {number} встречается несколько раз"
            )));
        }
    }

    let Some(first_part) = first_part else {
        if numbered_parts.is_empty() {
            return Ok(Vec::new());
        }
        return Err(IsoBuilderError::InvalidSplitInstallImageSet(
            "отсутствует первая часть install.swm".to_owned(),
        ));
    };

    if let Some((&last_number, _)) = numbered_parts.last_key_value() {
        for number in 2..=last_number {
            if !numbered_parts.contains_key(&number) {
                return Err(IsoBuilderError::InvalidSplitInstallImageSet(format!(
                    "отсутствует часть install{number}.swm"
                )));
            }
        }
    }

    let mut files = Vec::with_capacity(numbered_parts.len() + 1);
    files.push(first_part);
    files.extend(numbered_parts.into_values());
    Ok(files)
}

fn find_install_image(sources_directory: &Path) -> Result<InstallImageSource, IsoBuilderError> {
    let mut wim = None;
    let mut esd = None;

    for entry in fs::read_dir(sources_directory)? {
        let entry = entry?;
        let file_name = entry.file_name();
        if file_name
            .to_string_lossy()
            .eq_ignore_ascii_case("install.wim")
        {
            wim = Some(entry.path());
        } else if file_name
            .to_string_lossy()
            .eq_ignore_ascii_case("install.esd")
        {
            esd = Some(entry.path());
        }
    }

    let swm_files = split_install_image_files(sources_directory)?;
    let source_count =
        (wim.is_some() as usize) + (esd.is_some() as usize) + (!swm_files.is_empty() as usize);
    if source_count > 1 {
        return Err(IsoBuilderError::AmbiguousInstallImages);
    }

    if let Some(path) = wim {
        return Ok(InstallImageSource {
            primary_file: path.clone(),
            kind: InstallImageKind::Wim,
            files: vec![path],
        });
    }
    if let Some(path) = esd {
        return Ok(InstallImageSource {
            primary_file: path.clone(),
            kind: InstallImageKind::Esd,
            files: vec![path],
        });
    }
    if let Some(primary_file) = swm_files.first().cloned() {
        return Ok(InstallImageSource {
            primary_file,
            kind: InstallImageKind::Swm,
            files: swm_files,
        });
    }

    Err(IsoBuilderError::InstallImageNotFound)
}

pub fn inspect_iso(source_iso: &Path) -> Result<IsoInspection, IsoBuilderError> {
    validate_source_iso(source_iso)?;
    let source_iso = source_iso.canonicalize()?;
    let mut mounted = MountedIso::mount(&source_iso)?;
    let dism = DismClient::discover()?;
    let inspection_result = inspect_mounted_iso(&mounted, &dism);
    let dismount_result = mounted.dismount();
    let (inspection, _) = inspection_result?;
    dismount_result?;
    Ok(inspection)
}

pub fn find_oscdimg() -> Option<PathBuf> {
    let mut roots = Vec::new();

    for variable in ["ProgramFiles(x86)", "ProgramFiles"] {
        if let Some(program_files) = std::env::var_os(variable) {
            roots.push(PathBuf::from(program_files).join("Windows Kits").join("10"));
        }
    }

    roots.extend(installed_kits_roots_from_registry());

    let mut candidates = roots
        .iter()
        .flat_map(|root| oscdimg_candidates_from_root(root))
        .collect::<Vec<_>>();

    if let Some(path) = std::env::var_os("PATH") {
        candidates
            .extend(std::env::split_paths(&path).map(|directory| directory.join("oscdimg.exe")));
    }

    candidates.into_iter().find(|path| path.is_file())
}

fn oscdimg_candidates_from_root(root: &Path) -> Vec<PathBuf> {
    let deployment_tools_roots = [
        root.join("Assessment and Deployment Kit")
            .join("Deployment Tools"),
        root.join("Deployment Tools"),
        root.to_path_buf(),
    ];

    let mut candidates = Vec::new();
    for deployment_tools in deployment_tools_roots {
        for architecture in ["amd64", "x86"] {
            candidates.push(
                deployment_tools
                    .join(architecture)
                    .join("Oscdimg")
                    .join("oscdimg.exe"),
            );
        }
    }

    candidates
}

fn installed_kits_roots_from_registry() -> Vec<PathBuf> {
    const REGISTRY_KEYS: [&str; 2] = [
        r"SOFTWARE\Microsoft\Windows Kits\Installed Roots",
        r"SOFTWARE\WOW6432Node\Microsoft\Windows Kits\Installed Roots",
    ];

    REGISTRY_KEYS
        .iter()
        .filter_map(|subkey| read_registry_string(HKEY_LOCAL_MACHINE, subkey, "KitsRoot10"))
        .map(PathBuf::from)
        .collect()
}

fn read_registry_string(
    root: windows::Win32::System::Registry::HKEY,
    subkey: &str,
    value_name: &str,
) -> Option<OsString> {
    use std::iter::once;

    let subkey = OsStr::new(subkey)
        .encode_wide()
        .chain(once(0))
        .collect::<Vec<_>>();
    let value_name = OsStr::new(value_name)
        .encode_wide()
        .chain(once(0))
        .collect::<Vec<_>>();
    let mut buffer = vec![0_u16; 16 * 1024];
    let mut bytes = u32::try_from(buffer.len() * std::mem::size_of::<u16>()).ok()?;

    // SAFETY: both registry names are valid null-terminated UTF-16 strings.
    // The output buffer is writable and its byte capacity is passed to the API.
    let result = unsafe {
        RegGetValueW(
            root,
            PCWSTR(subkey.as_ptr()),
            PCWSTR(value_name.as_ptr()),
            RRF_RT_REG_SZ,
            None,
            Some(buffer.as_mut_ptr().cast()),
            Some(&mut bytes),
        )
    };

    if result.0 != 0 {
        return None;
    }

    let written_units = (bytes as usize / std::mem::size_of::<u16>()).min(buffer.len());
    let value = buffer[..written_units]
        .split(|unit| *unit == 0)
        .next()
        .unwrap_or_default();

    if value.is_empty() {
        None
    } else {
        Some(OsString::from_wide(value))
    }
}

pub fn build_iso<F>(
    plan: &IsoBuildPlan,
    report_progress: &mut F,
) -> Result<IsoBuildReport, IsoBuilderError>
where
    F: FnMut(BuildProgress),
{
    report_progress(BuildProgress {
        stage: BuildStage::Preparing,
        message: "Проверка исходного ISO и выбранных редакций".to_owned(),
        completed: None,
        total: None,
    });

    validate_source_iso(&plan.source_iso)?;
    let source_iso = plan.source_iso.canonicalize()?;
    if plan.selected_image_indices.is_empty() {
        return Err(IsoBuilderError::NoImagesSelected);
    }
    validate_appx_removal_selection(&plan.remove_provisioned_appx_families)?;
    validate_optional_feature_selection(&plan.disable_optional_features)?;
    let driver_source = plan
        .driver_directory
        .as_deref()
        .map(inspect_driver_directory)
        .transpose()?;
    let update_source = plan
        .update_manifest
        .as_deref()
        .map(load_update_packages)
        .transpose()?;
    validate_output_path(&plan.output_iso)?;
    let oscdimg = plan
        .oscdimg_path
        .clone()
        .or_else(find_oscdimg)
        .filter(|path| path.is_file());

    let output_parent = plan
        .output_iso
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let output_name = plan
        .output_iso
        .file_name()
        .ok_or_else(|| IsoBuilderError::InvalidOutputExtension(plan.output_iso.clone()))?;
    let output_parent = output_parent.canonicalize()?;
    let canonical_output = output_parent.join(output_name);

    let mut mounted = MountedIso::mount(&source_iso)?;
    let dism = DismClient::discover()?;
    let (inspection, source_install_image) = inspect_mounted_iso(&mounted, &dism)?;
    if plan.laptop_profile && mounted.root.join("autounattend.xml").exists() {
        return Err(IsoBuilderError::LaptopProfileAnswerFileConflict);
    }
    validate_selected_images(&inspection.images, &plan.selected_image_indices)?;
    let boot_image_count = if driver_source.is_some() {
        dism.get_images(&mounted.root.join("sources").join("boot.wim"))?
            .len() as u64
    } else {
        0
    };
    if driver_source.is_some() && boot_image_count == 0 {
        return Err(IsoBuilderError::NoWindowsImages);
    }

    let workspace = prepare_workspace(&plan.workspace_directory)?;
    let mounted_root = mounted.root.canonicalize()?;
    if workspace.starts_with(&mounted_root) {
        return Err(IsoBuilderError::WorkspaceOnSourceImage);
    }
    if canonical_output.starts_with(&workspace) {
        return Err(IsoBuilderError::OutputInsideWorkspace);
    }
    if let Some(driver_source) = &driver_source
        && (driver_source.path.starts_with(&workspace)
            || workspace.starts_with(&driver_source.path))
    {
        return Err(IsoBuilderError::DriverDirectoryOverlapsWorkspace(
            driver_source.path.clone(),
        ));
    }
    if let Some(update_source) = &update_source
        && (update_source.manifest_path.starts_with(&workspace)
            || update_source
                .packages
                .iter()
                .any(|package| package.path.starts_with(&workspace)))
    {
        return Err(IsoBuilderError::UpdatePackageOverlapsWorkspace(
            update_source.manifest_path.clone(),
        ));
    }

    let excluded_relative = source_install_image
        .files
        .iter()
        .map(|path| {
            path.strip_prefix(&mounted.root)
                .map(PathBuf::from)
                .map_err(|_| IsoBuilderError::WorkspaceOnSourceImage)
        })
        .collect::<Result<Vec<_>, _>>()?;
    let media_bytes = directory_size(&mounted.root, &mounted.root, &excluded_relative)?;
    let install_image_bytes = source_install_image
        .files
        .iter()
        .try_fold(0u64, |total, path| {
            Ok::<u64, IsoBuilderError>(total.saturating_add(fs::metadata(path)?.len()))
        })?;

    report_progress(BuildProgress {
        stage: BuildStage::CheckingSpace,
        message: "Оценка свободного места на дисках".to_owned(),
        completed: None,
        total: None,
    });
    let driver_source_bytes = driver_source
        .as_ref()
        .map(|source| source.total_bytes)
        .unwrap_or_default();
    let update_source_bytes = update_source
        .as_ref()
        .map(|source| source.total_bytes)
        .unwrap_or_default();
    let estimate = ensure_disk_space(
        &workspace,
        &output_parent,
        SpaceEstimateInput {
            media_bytes,
            install_image_bytes,
            kind: inspection.install_image_kind,
            driver_source_bytes,
            update_source_bytes,
            target_image_count: (plan.selected_image_indices.len() as u64)
                .saturating_add(boot_image_count),
        },
    )?;
    report_progress(BuildProgress {
        stage: BuildStage::CheckingSpace,
        message: format!(
            "Свободного места достаточно. Оценка: {} для рабочей папки и {} для итогового ISO.",
            format_bytes(estimate.workspace_bytes),
            format_bytes(estimate.output_bytes)
        ),
        completed: None,
        total: None,
    });

    let media_directory = workspace.join("media");
    fs::create_dir(&media_directory)?;

    report_progress(BuildProgress {
        stage: BuildStage::CopyingMedia,
        message: "Копирование установочных файлов. Исходный ISO открыт только для чтения."
            .to_owned(),
        completed: Some(0),
        total: Some(media_bytes),
    });

    let copied_bytes = copy_media_tree(
        &mounted.root,
        &media_directory,
        &excluded_relative,
        media_bytes,
        report_progress,
    )?;

    let destination_wim = media_directory.join("sources").join("install.wim");
    let selected_images = select_images(&inspection.images, &plan.selected_image_indices);
    if plan.laptop_profile {
        install_laptop_profile_files(&media_directory)?;
    }

    report_progress(BuildProgress {
        stage: BuildStage::ExportingImages,
        message: format!(
            "Экспорт редакций Windows в новый install.wim ({}/{})",
            0,
            selected_images.len()
        ),
        completed: Some(0),
        total: Some(selected_images.len() as u64),
    });

    let mut exported_images = Vec::with_capacity(selected_images.len());
    for (position, image) in selected_images.iter().enumerate() {
        let swm_file_pattern = source_install_image.swm_file_pattern();
        dism.export_image(
            &source_install_image.primary_file,
            image.index,
            &destination_wim,
            swm_file_pattern.as_deref(),
        )?;
        exported_images.push((*image).clone());

        report_progress(BuildProgress {
            stage: BuildStage::ExportingImages,
            message: format!("Экспортировано: {}", image.name),
            completed: Some((position + 1) as u64),
            total: Some(selected_images.len() as u64),
        });
    }

    let exported_metadata = dism.get_images(&destination_wim)?;
    ensure_image_catalog_matches(
        &selected_images,
        &exported_metadata,
        "созданном install.wim",
    )?;

    let mut removed_appx_by_image = std::collections::BTreeMap::new();
    let mut disabled_features_by_image = std::collections::BTreeMap::new();
    let mut added_drivers_by_image = std::collections::BTreeMap::new();
    let mut added_servicing_by_image = std::collections::BTreeMap::new();
    if !plan.remove_provisioned_appx_families.is_empty()
        || !plan.disable_optional_features.is_empty()
        || driver_source.is_some()
        || update_source.is_some()
    {
        report_progress(BuildProgress {
            stage: BuildStage::Servicing,
            message: "Применение выбранных действий к offline-редакциям Windows".to_owned(),
            completed: Some(0),
            total: Some(exported_metadata.len() as u64),
        });

        for (position, exported_image) in exported_metadata.iter().enumerate() {
            let removed = if plan.remove_provisioned_appx_families.is_empty() {
                Vec::new()
            } else {
                remove_provisioned_appx_packages(
                    &dism,
                    &destination_wim,
                    exported_image,
                    &plan.remove_provisioned_appx_families,
                    &workspace,
                )?
            };
            removed_appx_by_image.insert(exported_image.index, removed);

            let disabled = if plan.disable_optional_features.is_empty() {
                Vec::new()
            } else {
                disable_optional_features(
                    &dism,
                    &destination_wim,
                    exported_image,
                    &plan.disable_optional_features,
                    &workspace,
                )?
            };
            disabled_features_by_image.insert(exported_image.index, disabled);

            let added_drivers = if let Some(driver_source) = &driver_source {
                add_driver_packages_to_image(
                    &dism,
                    &destination_wim,
                    exported_image,
                    &driver_source.path,
                    &workspace,
                )?
            } else {
                Vec::new()
            };
            added_drivers_by_image.insert(exported_image.index, added_drivers);

            let added_servicing_packages = if let Some(update_source) = &update_source {
                add_update_packages_to_image(
                    &dism,
                    &destination_wim,
                    exported_image,
                    &update_source.packages,
                    &workspace,
                )?
            } else {
                Vec::new()
            };
            added_servicing_by_image.insert(exported_image.index, added_servicing_packages);

            report_progress(BuildProgress {
                stage: BuildStage::Servicing,
                message: format!("Обслуживание завершено: {}", exported_image.name),
                completed: Some((position + 1) as u64),
                total: Some(exported_metadata.len() as u64),
            });
        }
    }

    let boot_wim_added_driver_packages = if let Some(driver_source) = &driver_source {
        report_progress(BuildProgress {
            stage: BuildStage::Servicing,
            message: "Интеграция INF-драйверов в boot.wim для Windows Setup/WinPE".to_owned(),
            completed: Some(0),
            total: None,
        });
        let boot_wim = media_directory.join("sources").join("boot.wim");
        let added =
            add_driver_packages_to_boot_wim(&dism, &boot_wim, &driver_source.path, &workspace)?;
        report_progress(BuildProgress {
            stage: BuildStage::Servicing,
            message: format!("Обслуживание boot.wim завершено: {} индексов", added.len()),
            completed: Some(added.len() as u64),
            total: Some(added.len() as u64),
        });
        added
    } else {
        Vec::new()
    };

    // С исходным ISO больше не работаем. Освобождаем его до offline inventory,
    // сохраняя пользовательские ранее смонтированные образы.
    mounted.dismount()?;

    report_progress(BuildProgress {
        stage: BuildStage::Inventory,
        message: "Инвентаризация Appx, компонентов, драйверов и пакетов выбранных редакций"
            .to_owned(),
        completed: Some(0),
        total: Some(exported_metadata.len() as u64),
    });

    let mut inventories = Vec::with_capacity(exported_metadata.len());
    for (position, exported_image) in exported_metadata.iter().enumerate() {
        let source_image = selected_images
            .iter()
            .find(|image| image_identity(image) == image_identity(exported_image))
            .ok_or_else(|| {
                IsoBuilderError::VerificationFailed(format!(
                    "не найден исходный индекс для экспортированной редакции {}",
                    exported_image.name
                ))
            })?;

        let mut inventory = collect_image_inventory(
            &dism,
            &destination_wim,
            source_image,
            exported_image,
            &workspace,
        )?;
        inventory.removed_provisioned_appx_packages = removed_appx_by_image
            .remove(&exported_image.index)
            .unwrap_or_default();
        inventory.disabled_optional_features = disabled_features_by_image
            .remove(&exported_image.index)
            .unwrap_or_default();
        inventory.added_driver_packages = added_drivers_by_image
            .remove(&exported_image.index)
            .unwrap_or_default();
        inventory.added_servicing_packages = added_servicing_by_image
            .remove(&exported_image.index)
            .unwrap_or_default();
        report_progress(BuildProgress {
            stage: BuildStage::Inventory,
            message: format!("Инвентаризация завершена: {}", exported_image.name),
            completed: Some((position + 1) as u64),
            total: Some(exported_metadata.len() as u64),
        });
        inventories.push(inventory);
    }

    let inventory_path = write_image_inventory(&workspace, &inventories)?;

    report_progress(BuildProgress {
        stage: BuildStage::CreatingIso,
        message: "Создание ISO встроенным механизмом Windows IMAPI2".to_owned(),
        completed: None,
        total: None,
    });

    let temporary_output = TemporaryIsoOutput::new(&canonical_output)?;
    let native_result = create_iso_with_imapi2(
        &media_directory,
        temporary_output.path(),
        &workspace,
        inspection.volume_label.as_deref(),
        inspection.has_bios_boot,
        inspection.has_uefi_boot,
    );

    if let Err(native_error) = native_result {
        if let Some(oscdimg) = oscdimg.as_deref() {
            report_progress(BuildProgress {
                stage: BuildStage::CreatingIso,
                message: format!(
                    "IMAPI2 не сработал ({native_error}). Используется доступный oscdimg как резервный механизм."
                ),
                completed: None,
                total: None,
            });
            let _ = fs::remove_file(temporary_output.path());
            let boot_order_file = create_boot_order_file(&media_directory, &workspace)?;
            create_bootable_iso(
                oscdimg,
                &media_directory,
                temporary_output.path(),
                &boot_order_file,
                inspection.has_bios_boot,
                inspection.has_uefi_boot,
            )?;
        } else {
            return Err(native_error);
        }
    }

    let output_size_bytes = fs::metadata(temporary_output.path())?.len();
    if output_size_bytes == 0 {
        return Err(IsoBuilderError::VerificationFailed(
            "механизм создания ISO создал пустой файл".to_owned(),
        ));
    }

    report_progress(BuildProgress {
        stage: BuildStage::Verifying,
        message: "Повторное монтирование ISO и проверка состава".to_owned(),
        completed: None,
        total: None,
    });

    let mut output_mount = MountedIso::mount(temporary_output.path())?;
    let (output_inspection, output_wim) = inspect_mounted_iso(&output_mount, &dism)?;
    ensure_image_catalog_matches(&selected_images, &output_inspection.images, "итоговом ISO")?;
    if !output_wim.primary_file.is_file() {
        return Err(IsoBuilderError::VerificationFailed(
            "в итоговом ISO отсутствует sources/install.wim".to_owned(),
        ));
    }
    if inspection.has_bios_boot && !output_inspection.has_bios_boot {
        return Err(IsoBuilderError::VerificationFailed(
            "в итоговом ISO отсутствует BIOS-загрузчик".to_owned(),
        ));
    }
    if inspection.has_uefi_boot && !output_inspection.has_uefi_boot {
        return Err(IsoBuilderError::VerificationFailed(
            "в итоговом ISO отсутствует UEFI-загрузчик".to_owned(),
        ));
    }

    // Сначала отключаем временный образ, затем считаем хеши, создаём
    // манифест в рабочей папке и только после этого публикуем ISO.
    output_mount.dismount()?;

    report_progress(BuildProgress {
        stage: BuildStage::Hashing,
        message: "Вычисление SHA-256 исходного ISO".to_owned(),
        completed: None,
        total: None,
    });
    let source_sha256 = sha256_file(&source_iso)?;

    report_progress(BuildProgress {
        stage: BuildStage::Hashing,
        message: "Вычисление SHA-256 итогового ISO".to_owned(),
        completed: None,
        total: None,
    });
    let output_sha256 = sha256_file(temporary_output.path())?;

    report_progress(BuildProgress {
        stage: BuildStage::Hashing,
        message: "Сохранение манифеста сборки".to_owned(),
        completed: None,
        total: None,
    });
    let source_size_bytes = fs::metadata(&source_iso)?.len();
    let mut manifest_images = Vec::with_capacity(selected_images.len());
    for image in &selected_images {
        let inventory = inventories
            .iter()
            .find(|entry| entry.source_index == image.index)
            .ok_or_else(|| {
                IsoBuilderError::VerificationFailed(format!(
                    "инвентаризация для редакции {} отсутствует",
                    image.name
                ))
            })?;

        manifest_images.push(ManifestImage {
            source_index: image.index,
            exported_index: inventory.exported_index,
            name: image.name.clone(),
            description: image.description.clone(),
            architecture: image.architecture.clone(),
            version: image.version.clone(),
            languages: image.languages.clone(),
            provisioned_appx_count: inventory.provisioned_appx_packages.len(),
            optional_features_count: inventory.optional_features.len(),
            driver_packages_count: inventory.driver_packages.len(),
            servicing_packages_count: inventory.servicing_packages.len(),
            removed_provisioned_appx_count: inventory.removed_provisioned_appx_packages.len(),
            disabled_optional_feature_count: inventory.disabled_optional_features.len(),
            added_driver_package_count: inventory.added_driver_packages.len(),
            added_servicing_package_count: inventory.added_servicing_packages.len(),
        });
    }

    let manifest = IsoBuildManifest {
        schema_version: 5,
        generated_at_unix_seconds: std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs(),
        source_iso_file: file_name_or_fallback(&source_iso, "source.iso"),
        source_iso_size_bytes: source_size_bytes,
        source_iso_sha256: source_sha256.clone(),
        install_image_format: inspection.install_image_kind.extension().to_owned(),
        output_iso_file: file_name_or_fallback(&plan.output_iso, "output.iso"),
        output_iso_size_bytes: output_size_bytes,
        output_iso_sha256: output_sha256.clone(),
        volume_label: inspection.volume_label.clone(),
        has_bios_boot: inspection.has_bios_boot,
        has_uefi_boot: inspection.has_uefi_boot,
        oscdimg_file: oscdimg
            .as_deref()
            .map(|path| file_name_or_fallback(path, "oscdimg.exe"))
            .unwrap_or_else(|| "IMAPI2".to_owned()),
        oscdimg_version: oscdimg.as_deref().and_then(file_version),
        dism_file: file_name_or_fallback(&dism.executable, "Dism.exe"),
        dism_version: file_version(&dism.executable),
        inventory_file: file_name_or_fallback(&inventory_path, "image-inventory.toml"),
        driver_source_directory: driver_source
            .as_ref()
            .map(|source| file_name_or_fallback(&source.path, "drivers")),
        driver_inf_count: driver_source
            .as_ref()
            .map(|source| source.inf_count)
            .unwrap_or_default(),
        update_manifest_file: update_source
            .as_ref()
            .map(|source| file_name_or_fallback(&source.manifest_path, "updates.toml")),
        requested_update_packages: update_source
            .as_ref()
            .map(|source| {
                source
                    .packages
                    .iter()
                    .map(|package| ManifestUpdatePackage {
                        label: package.label.clone(),
                        file: file_name_or_fallback(&package.path, "update.cab"),
                        sha256: package.sha256.clone(),
                        size_bytes: package.size_bytes,
                    })
                    .collect()
            })
            .unwrap_or_default(),
        boot_wim_images: boot_wim_added_driver_packages,
        selected_images: manifest_images,
    };
    let manifest_path = write_build_manifest(&workspace, &manifest)?;

    // MoveFileW не заменяет уже существующий файл результата.
    temporary_output.commit()?;

    report_progress(BuildProgress {
        stage: BuildStage::Completed,
        message: format!(
            "ISO создан и проверен. Скопировано файлов на {} байт.",
            copied_bytes
        ),
        completed: Some(selected_images.len() as u64),
        total: Some(selected_images.len() as u64),
    });

    Ok(IsoBuildReport {
        output_iso: plan.output_iso.clone(),
        workspace_directory: workspace,
        exported_images,
        inventories,
        inventory_path,
        output_size_bytes,
        manifest_path,
        source_sha256,
        output_sha256,
    })
}

fn image_identity(image: &WindowsImageInfo) -> (String, Option<String>, Option<String>) {
    (
        image.name.trim().to_ascii_lowercase(),
        image
            .architecture
            .as_ref()
            .map(|value| value.trim().to_ascii_lowercase()),
        image
            .version
            .as_ref()
            .map(|value| value.trim().to_ascii_lowercase()),
    )
}

fn ensure_image_catalog_matches(
    expected: &[&WindowsImageInfo],
    actual: &[WindowsImageInfo],
    context: &str,
) -> Result<(), IsoBuilderError> {
    let expected_catalog = expected
        .iter()
        .map(|image| image_identity(image))
        .collect::<std::collections::HashSet<_>>();
    let actual_catalog = actual
        .iter()
        .map(image_identity)
        .collect::<std::collections::HashSet<_>>();

    if expected.len() != actual.len() || expected_catalog != actual_catalog {
        return Err(IsoBuilderError::VerificationFailed(format!(
            "состав редакций в {context} отличается от выбранного: ожидалось {}, найдено {}",
            expected_catalog.len(),
            actual_catalog.len()
        )));
    }

    Ok(())
}

struct TemporaryIsoOutput {
    path: PathBuf,
    final_path: PathBuf,
    committed: bool,
}

impl TemporaryIsoOutput {
    fn new(final_path: &Path) -> Result<Self, IsoBuilderError> {
        let parent = final_path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        let name = final_path
            .file_stem()
            .and_then(OsStr::to_str)
            .unwrap_or("ourwindows");

        for attempt in 0..100u32 {
            let candidate = parent.join(format!(
                ".{name}.ourwindows-{}-{attempt}.tmp.iso",
                std::process::id()
            ));
            if !candidate.exists() {
                return Ok(Self {
                    path: candidate,
                    final_path: final_path.to_path_buf(),
                    committed: false,
                });
            }
        }

        Err(IsoBuilderError::Io(std::io::Error::new(
            ErrorKind::AlreadyExists,
            "не удалось подобрать свободное имя временного ISO",
        )))
    }

    fn path(&self) -> &Path {
        &self.path
    }

    fn commit(mut self) -> Result<(), IsoBuilderError> {
        if self.final_path.exists() {
            return Err(IsoBuilderError::OutputAlreadyExists(
                self.final_path.clone(),
            ));
        }

        move_file_without_replacement(&self.path, &self.final_path)?;
        self.committed = true;
        Ok(())
    }
}

fn move_file_without_replacement(source: &Path, destination: &Path) -> Result<(), IsoBuilderError> {
    use windows::{Win32::Storage::FileSystem::MoveFileW, core::PCWSTR};

    let source_wide = source
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect::<Vec<_>>();
    let destination_wide = destination
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect::<Vec<_>>();

    // SAFETY: both paths are valid null-terminated UTF-16 strings which stay
    // alive for the duration of the call. MoveFileW does not replace a target
    // that already exists.
    let result = unsafe {
        MoveFileW(
            PCWSTR(source_wide.as_ptr()),
            PCWSTR(destination_wide.as_ptr()),
        )
    };

    result.map_err(|error| {
        if destination.exists() {
            IsoBuilderError::OutputAlreadyExists(destination.to_path_buf())
        } else {
            IsoBuilderError::Io(std::io::Error::other(error.to_string()))
        }
    })
}

impl Drop for TemporaryIsoOutput {
    fn drop(&mut self) {
        if !self.committed {
            let _ = fs::remove_file(&self.path);
        }
    }
}

const SHA256_SCRIPT: &str = r#"
$ErrorActionPreference = 'Stop'
$hash = Get-FileHash -LiteralPath $env:OURWINDOWS_ISO_PATH -Algorithm SHA256 -ErrorAction Stop
[Console]::Out.WriteLine($hash.Hash)
"#;

const FILE_VERSION_SCRIPT: &str = r#"
$ErrorActionPreference = 'Stop'
$item = Get-Item -LiteralPath $env:OURWINDOWS_ISO_PATH -ErrorAction Stop
[Console]::Out.WriteLine($item.VersionInfo.FileVersion)
"#;

#[derive(Serialize)]
struct ManifestUpdatePackage {
    label: String,
    file: String,
    sha256: String,
    size_bytes: u64,
}

#[derive(Serialize)]
struct IsoBuildManifest {
    schema_version: u32,
    generated_at_unix_seconds: u64,
    source_iso_file: String,
    source_iso_size_bytes: u64,
    source_iso_sha256: String,
    install_image_format: String,
    output_iso_file: String,
    output_iso_size_bytes: u64,
    output_iso_sha256: String,
    volume_label: Option<String>,
    has_bios_boot: bool,
    has_uefi_boot: bool,
    oscdimg_file: String,
    oscdimg_version: Option<String>,
    dism_file: String,
    dism_version: Option<String>,
    inventory_file: String,
    driver_source_directory: Option<String>,
    driver_inf_count: u64,
    update_manifest_file: Option<String>,
    requested_update_packages: Vec<ManifestUpdatePackage>,
    boot_wim_images: Vec<BootWimImageManifest>,
    selected_images: Vec<ManifestImage>,
}

#[derive(Serialize)]
struct ManifestImage {
    source_index: u32,
    exported_index: u32,
    name: String,
    description: Option<String>,
    architecture: Option<String>,
    version: Option<String>,
    languages: Vec<String>,
    provisioned_appx_count: usize,
    optional_features_count: usize,
    driver_packages_count: usize,
    servicing_packages_count: usize,
    removed_provisioned_appx_count: usize,
    disabled_optional_feature_count: usize,
    added_driver_package_count: usize,
    added_servicing_package_count: usize,
}

fn file_name_or_fallback(path: &Path, fallback: &str) -> String {
    path.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| fallback.to_owned())
}

fn sha256_file(path: &Path) -> Result<String, IsoBuilderError> {
    let output = run_powershell(SHA256_SCRIPT, path)?;
    if !output.status.success() {
        return Err(power_shell_error(output));
    }

    let stdout = String::from_utf8_lossy(&output.stdout);
    let hash = stdout
        .lines()
        .map(str::trim)
        .rfind(|line| line.len() == 64 && line.bytes().all(|byte| byte.is_ascii_hexdigit()))
        .ok_or_else(|| IsoBuilderError::HashCalculationFailed(path.to_path_buf()))?;

    Ok(hash.to_ascii_lowercase())
}

fn file_version(path: &Path) -> Option<String> {
    let output = run_powershell(FILE_VERSION_SCRIPT, path).ok()?;
    if !output.status.success() {
        return None;
    }

    String::from_utf8_lossy(&output.stdout)
        .lines()
        .map(str::trim)
        .rfind(|line| !line.is_empty())
        .map(str::to_owned)
}

fn write_build_manifest(
    workspace: &Path,
    manifest: &IsoBuildManifest,
) -> Result<PathBuf, IsoBuilderError> {
    let contents = toml::to_string_pretty(manifest)
        .map_err(|error| IsoBuilderError::ManifestSerialization(error.to_string()))?;
    let manifest_path = workspace.join("build-manifest.toml");
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&manifest_path)?;
    file.write_all(contents.as_bytes())?;
    file.sync_all()?;
    Ok(manifest_path)
}

#[cfg(test)]
mod update_servicing_tests {
    use super::{newly_added_servicing_packages, pending_servicing_operations};
    use crate::ServicingPackageInventory;

    fn package(identity: &str, state: &str) -> ServicingPackageInventory {
        ServicingPackageInventory {
            identity: identity.to_owned(),
            state: Some(state.to_owned()),
            release_type: Some("Update".to_owned()),
            install_time: None,
        }
    }

    #[test]
    fn identifies_new_package_identities_case_insensitively() {
        let before = vec![package("Existing~amd64~~1.0", "Installed")];
        let after = vec![
            package("Existing~amd64~~1.0", "Superseded"),
            package("New~amd64~~2.0", "Install Pending"),
        ];

        assert_eq!(
            newly_added_servicing_packages(&before, &after),
            ["New~amd64~~2.0"]
        );
    }

    #[test]
    fn detects_pending_servicing_states() {
        let packages = vec![
            package("Ready~amd64~~1.0", "Installed"),
            package("Pending~amd64~~2.0", "Install Pending"),
            package("Removal~amd64~~3.0", "Uninstall Pending"),
        ];
        let pending = pending_servicing_operations(&packages);

        assert_eq!(pending.len(), 2);
        assert!(pending[0].contains("Pending~amd64~~2.0"));
        assert!(pending[1].contains("Removal~amd64~~3.0"));
    }

    #[test]
    fn accepts_images_without_pending_servicing_actions() {
        let packages = vec![package("Ready~amd64~~1.0", "Installed")];
        assert!(pending_servicing_operations(&packages).is_empty());
    }
}

#[cfg(test)]
mod manifest_tests {
    use super::{
        BootWimImageManifest, IsoBuildManifest, ManifestImage, ManifestUpdatePackage,
        file_name_or_fallback,
    };
    use std::path::Path;

    fn sample_manifest() -> IsoBuildManifest {
        IsoBuildManifest {
            schema_version: 5,
            generated_at_unix_seconds: 1_800_000_000,
            source_iso_file: "Windows.iso".to_owned(),
            source_iso_size_bytes: 10_000,
            source_iso_sha256: "a".repeat(64),
            install_image_format: "esd".to_owned(),
            output_iso_file: "OurWindows.iso".to_owned(),
            output_iso_size_bytes: 8_000,
            output_iso_sha256: "b".repeat(64),
            volume_label: Some("CCCOMA_X64FRE".to_owned()),
            has_bios_boot: true,
            has_uefi_boot: true,
            oscdimg_file: "oscdimg.exe".to_owned(),
            oscdimg_version: Some("10.0.26100.1".to_owned()),
            dism_file: "Dism.exe".to_owned(),
            dism_version: Some("10.0.26100.1".to_owned()),
            inventory_file: "image-inventory.toml".to_owned(),
            driver_source_directory: Some("Drivers".to_owned()),
            driver_inf_count: 2,
            update_manifest_file: Some("updates.toml".to_owned()),
            requested_update_packages: vec![ManifestUpdatePackage {
                label: "KB-example".to_owned(),
                file: "update.msu".to_owned(),
                sha256: "c".repeat(64),
                size_bytes: 1024,
            }],
            boot_wim_images: vec![BootWimImageManifest {
                index: 2,
                name: "Microsoft Windows Setup (x64)".to_owned(),
                added_driver_packages: vec!["oem0.inf".to_owned()],
            }],
            selected_images: vec![ManifestImage {
                source_index: 4,
                exported_index: 1,
                name: "Windows 11 Pro".to_owned(),
                description: Some("Windows 11 Pro".to_owned()),
                architecture: Some("x64".to_owned()),
                version: Some("10.0.26100".to_owned()),
                languages: vec!["en-US".to_owned(), "ru-RU".to_owned()],
                provisioned_appx_count: 12,
                optional_features_count: 45,
                driver_packages_count: 3,
                servicing_packages_count: 180,
                removed_provisioned_appx_count: 2,
                disabled_optional_feature_count: 3,
                added_driver_package_count: 1,
                added_servicing_package_count: 2,
            }],
        }
    }

    #[test]
    fn manifest_serializes_hashes_tools_and_selected_editions() {
        let serialized = toml::to_string_pretty(&sample_manifest()).unwrap();

        assert!(serialized.contains("source_iso_sha256"));
        assert!(serialized.contains("output_iso_sha256"));
        assert!(serialized.contains("oscdimg_version"));
        assert!(serialized.contains("dism_version"));
        assert!(serialized.contains("inventory_file"));
        assert!(serialized.contains("provisioned_appx_count"));
        assert!(serialized.contains("disabled_optional_feature_count = 3"));
        assert!(serialized.contains("added_driver_package_count = 1"));
        assert!(serialized.contains("driver_inf_count = 2"));
        assert!(serialized.contains("boot_wim_images"));
        assert!(serialized.contains("requested_update_packages"));
        assert!(serialized.contains("update.msu"));
        assert!(serialized.contains("added_servicing_package_count = 2"));
        assert!(serialized.contains("Microsoft Windows Setup (x64)"));
        assert!(serialized.contains("oem0.inf"));
        assert!(serialized.contains("Windows 11 Pro"));
        assert!(!serialized.contains("C:\\Users\\"));
    }

    #[test]
    fn file_name_helper_does_not_expose_parent_directories() {
        let file_name =
            file_name_or_fallback(Path::new(r"C:\Users\Alice\Windows.iso"), "fallback.iso");

        assert_eq!(file_name, "Windows.iso");
    }
}

fn validate_source_iso(source_iso: &Path) -> Result<(), IsoBuilderError> {
    if !source_iso.is_file() {
        return Err(IsoBuilderError::SourceNotFound(source_iso.to_path_buf()));
    }
    if !source_iso
        .extension()
        .and_then(OsStr::to_str)
        .is_some_and(|extension| extension.eq_ignore_ascii_case("iso"))
    {
        return Err(IsoBuilderError::InvalidIsoFile(source_iso.to_path_buf()));
    }
    Ok(())
}

fn validate_output_path(output_iso: &Path) -> Result<(), IsoBuilderError> {
    if !output_iso
        .extension()
        .and_then(OsStr::to_str)
        .is_some_and(|extension| extension.eq_ignore_ascii_case("iso"))
    {
        return Err(IsoBuilderError::InvalidOutputExtension(
            output_iso.to_path_buf(),
        ));
    }
    if output_iso.exists() {
        return Err(IsoBuilderError::OutputAlreadyExists(
            output_iso.to_path_buf(),
        ));
    }
    let parent = output_iso
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent)?;
    Ok(())
}

fn prepare_workspace(path: &Path) -> Result<PathBuf, IsoBuilderError> {
    if path.exists() {
        if !path.is_dir() || fs::read_dir(path)?.next().is_some() {
            return Err(IsoBuilderError::WorkspaceNotEmpty(path.to_path_buf()));
        }
    } else {
        fs::create_dir_all(path)?;
    }

    path.canonicalize().map_err(IsoBuilderError::Io)
}

fn validate_selected_images(
    images: &[WindowsImageInfo],
    selected_indices: &[u32],
) -> Result<(), IsoBuilderError> {
    let mut seen = std::collections::HashSet::new();
    for index in selected_indices {
        if !seen.insert(*index) {
            return Err(IsoBuilderError::DuplicateImageIndex(*index));
        }
        if !images.iter().any(|image| image.index == *index) {
            return Err(IsoBuilderError::UnknownImageIndex(*index));
        }
    }
    Ok(())
}

fn select_images<'a>(
    images: &'a [WindowsImageInfo],
    selected_indices: &[u32],
) -> Vec<&'a WindowsImageInfo> {
    selected_indices
        .iter()
        .filter_map(|index| images.iter().find(|image| image.index == *index))
        .collect()
}

fn directory_size(
    root: &Path,
    current: &Path,
    excluded_relative: &[PathBuf],
) -> Result<u64, IsoBuilderError> {
    let mut total = 0u64;
    for entry in fs::read_dir(current)? {
        let entry = entry?;
        let path = entry.path();
        let relative = path.strip_prefix(root).unwrap_or(&path);
        if excluded_relative
            .iter()
            .any(|excluded| relative == excluded)
        {
            continue;
        }

        let file_type = entry.file_type()?;
        if file_type.is_symlink() {
            return Err(IsoBuilderError::VerificationFailed(format!(
                "исходный ISO содержит ссылку, копирование которой запрещено: {}",
                path.display()
            )));
        }
        if file_type.is_dir() {
            total = total.saturating_add(directory_size(root, &path, excluded_relative)?);
        } else if file_type.is_file() {
            total = total.saturating_add(entry.metadata()?.len());
        }
    }
    Ok(total)
}
const MIB: u64 = 1024 * 1024;
const GIB: u64 = 1024 * MIB;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct SpaceEstimate {
    workspace_bytes: u64,
    output_bytes: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct SpaceEstimateInput {
    media_bytes: u64,
    install_image_bytes: u64,
    kind: InstallImageKind,
    driver_source_bytes: u64,
    update_source_bytes: u64,
    target_image_count: u64,
}

fn estimate_space_requirements(input: SpaceEstimateInput) -> SpaceEstimate {
    let SpaceEstimateInput {
        media_bytes,
        install_image_bytes,
        kind,
        driver_source_bytes,
        update_source_bytes,
        target_image_count,
    } = input;
    // ESD обычно сильнее сжат, поэтому закладываем больший запас при
    // преобразовании в WIM. Для WIM также используем запас на реэкспорт.
    let export_multiplier = match kind {
        InstallImageKind::Wim | InstallImageKind::Swm => 2,
        InstallImageKind::Esd => 3,
    };
    let estimated_wim_bytes = install_image_bytes.saturating_mul(export_multiplier);
    // Driver payload is expanded into the offline driver store. Reserve a
    // conservative allowance per selected edition; actual growth depends on
    // package count and shared payload files.
    let estimated_driver_bytes = driver_source_bytes
        .saturating_mul(2)
        .saturating_mul(target_image_count.max(1));
    // CAB/MSU payload can expand in the component store; reserve a conservative allowance.
    let estimated_update_bytes = update_source_bytes
        .saturating_mul(2)
        .saturating_mul(target_image_count.max(1));

    SpaceEstimate {
        workspace_bytes: media_bytes
            .saturating_add(estimated_wim_bytes)
            .saturating_add(estimated_driver_bytes)
            .saturating_add(estimated_update_bytes)
            .saturating_add(GIB / 2),
        output_bytes: media_bytes
            .saturating_add(estimated_wim_bytes)
            .saturating_add(estimated_driver_bytes)
            .saturating_add(estimated_update_bytes)
            .saturating_add(GIB / 4),
    }
}

#[derive(Debug)]
struct VolumeSpace {
    root: PathBuf,
    available_bytes: u64,
}

fn query_volume_space(path: &Path) -> Result<VolumeSpace, IsoBuilderError> {
    use windows::{
        Win32::Storage::FileSystem::{GetDiskFreeSpaceExW, GetVolumePathNameW},
        core::PCWSTR,
    };

    let path_wide = path
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect::<Vec<_>>();
    let mut volume_buffer = vec![0u16; 32_768];

    // SAFETY: path_wide is null-terminated UTF-16 and volume_buffer provides
    // writable storage for the volume root returned by Windows.
    let volume_result =
        unsafe { GetVolumePathNameW(PCWSTR(path_wide.as_ptr()), &mut volume_buffer) };
    if let Err(error) = volume_result {
        return Err(IsoBuilderError::DiskSpaceQueryFailed {
            path: path.to_path_buf(),
            message: error.to_string(),
        });
    }

    let volume_length = volume_buffer
        .iter()
        .position(|character| *character == 0)
        .unwrap_or(volume_buffer.len());
    let volume_root = PathBuf::from(OsString::from_wide(&volume_buffer[..volume_length]));
    if volume_root.as_os_str().is_empty() {
        return Err(IsoBuilderError::DiskSpaceQueryFailed {
            path: path.to_path_buf(),
            message: "Windows вернула пустой путь тома".to_owned(),
        });
    }

    let root_wide = volume_root
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect::<Vec<_>>();
    let mut available_bytes = 0u64;

    // SAFETY: root_wide is a null-terminated volume path. The output pointer
    // references a valid u64 for the duration of the call.
    let space_result = unsafe {
        GetDiskFreeSpaceExW(
            PCWSTR(root_wide.as_ptr()),
            Some(&mut available_bytes),
            None,
            None,
        )
    };
    if let Err(error) = space_result {
        return Err(IsoBuilderError::DiskSpaceQueryFailed {
            path: path.to_path_buf(),
            message: error.to_string(),
        });
    }

    Ok(VolumeSpace {
        root: volume_root,
        available_bytes,
    })
}

fn same_volume(left: &Path, right: &Path) -> bool {
    left.to_string_lossy()
        .eq_ignore_ascii_case(&right.to_string_lossy())
}

fn ensure_disk_space(
    workspace: &Path,
    output_parent: &Path,
    estimate_input: SpaceEstimateInput,
) -> Result<SpaceEstimate, IsoBuilderError> {
    let estimate = estimate_space_requirements(estimate_input);
    let workspace_space = query_volume_space(workspace)?;
    let output_space = query_volume_space(output_parent)?;

    if same_volume(&workspace_space.root, &output_space.root) {
        let required = estimate
            .workspace_bytes
            .saturating_add(estimate.output_bytes);
        if workspace_space.available_bytes < required {
            return Err(IsoBuilderError::InsufficientDiskSpace {
                volume: workspace_space.root,
                required_bytes: required,
                available_bytes: workspace_space.available_bytes,
            });
        }
    } else {
        if workspace_space.available_bytes < estimate.workspace_bytes {
            return Err(IsoBuilderError::InsufficientDiskSpace {
                volume: workspace_space.root,
                required_bytes: estimate.workspace_bytes,
                available_bytes: workspace_space.available_bytes,
            });
        }
        if output_space.available_bytes < estimate.output_bytes {
            return Err(IsoBuilderError::InsufficientDiskSpace {
                volume: output_space.root,
                required_bytes: estimate.output_bytes,
                available_bytes: output_space.available_bytes,
            });
        }
    }

    Ok(estimate)
}

fn format_bytes(bytes: u64) -> String {
    if bytes >= GIB {
        format!("{:.2} ГиБ", bytes as f64 / GIB as f64)
    } else {
        format!("{:.0} МиБ", bytes as f64 / MIB as f64)
    }
}

#[cfg(test)]
mod appx_removal_tests {
    use super::{
        package_matches_family, selected_appx_packages_remaining, validate_appx_removal_selection,
    };
    use crate::{APPX_REMOVAL_OPTIONS, IsoBuilderError, ProvisionedAppxInventory};

    #[test]
    fn family_matching_uses_an_exact_package_name_boundary() {
        assert!(package_matches_family(
            "Microsoft.BingNews_4.2.0.0_neutral__8wekyb3d8bbwe",
            "Microsoft.BingNews"
        ));
        assert!(package_matches_family(
            "microsoft.bingnews_4.2.0.0_neutral__8wekyb3d8bbwe",
            "Microsoft.BingNews"
        ));
        assert!(!package_matches_family(
            "Microsoft.BingNewsExtras_4.2.0.0_neutral__8wekyb3d8bbwe",
            "Microsoft.BingNews"
        ));
        assert!(!package_matches_family(
            "Microsoft.BingNews",
            "Microsoft.BingNews"
        ));
    }

    #[test]
    fn verification_reports_only_selected_families_that_remain() {
        let packages = vec![
            ProvisionedAppxInventory {
                display_name: "Bing News".to_owned(),
                package_name: Some("Microsoft.BingNews_4.2.0.0_neutral__8wekyb3d8bbwe".to_owned()),
                version: None,
                architecture: None,
                publisher_id: None,
                resource_id: None,
            },
            ProvisionedAppxInventory {
                display_name: "Calculator".to_owned(),
                package_name: Some(
                    "Microsoft.WindowsCalculator_11.0.0.0_neutral__8wekyb3d8bbwe".to_owned(),
                ),
                version: None,
                architecture: None,
                publisher_id: None,
                resource_id: None,
            },
        ];
        let selected = vec!["Microsoft.BingNews".to_owned()];

        assert_eq!(
            selected_appx_packages_remaining(&packages, &selected),
            ["Microsoft.BingNews_4.2.0.0_neutral__8wekyb3d8bbwe"]
        );
    }

    #[test]
    fn verification_passes_when_selected_families_are_absent() {
        let packages = vec![ProvisionedAppxInventory {
            display_name: "Calculator".to_owned(),
            package_name: Some(
                "Microsoft.WindowsCalculator_11.0.0.0_neutral__8wekyb3d8bbwe".to_owned(),
            ),
            version: None,
            architecture: None,
            publisher_id: None,
            resource_id: None,
        }];

        assert!(
            selected_appx_packages_remaining(&packages, &["Microsoft.BingNews".to_owned()])
                .is_empty()
        );
    }

    #[test]
    fn removal_selection_only_accepts_known_families() {
        let family = APPX_REMOVAL_OPTIONS[0].package_family.to_owned();
        assert!(validate_appx_removal_selection(std::slice::from_ref(&family)).is_ok());

        let error = validate_appx_removal_selection(&["Unknown.App".to_owned()]).unwrap_err();
        assert!(matches!(
            error,
            IsoBuilderError::UnknownAppxRemovalFamily(_)
        ));
    }

    #[test]
    fn duplicate_removal_families_are_rejected() {
        let family = APPX_REMOVAL_OPTIONS[0].package_family.to_owned();
        let error = validate_appx_removal_selection(&[family.clone(), family]).unwrap_err();

        assert!(matches!(
            error,
            IsoBuilderError::DuplicateAppxRemovalFamily(_)
        ));
    }
}

#[cfg(test)]
mod optional_feature_tests {
    use super::{
        newly_added_driver_packages, optional_features_not_disabled,
        selected_enabled_optional_features, validate_optional_feature_selection,
    };
    use crate::{IsoBuilderError, OptionalFeatureInventory, WINDOWS_FEATURE_OPTIONS};

    fn feature(name: &str, state: &str) -> OptionalFeatureInventory {
        OptionalFeatureInventory {
            name: name.to_owned(),
            state: Some(state.to_owned()),
        }
    }

    #[test]
    fn only_selected_enabled_features_are_scheduled_for_disabling() {
        let features = vec![
            feature("TelnetClient", "Enabled"),
            feature("TFTP", "Disabled"),
        ];
        let selected = vec!["TelnetClient".to_owned(), "TFTP".to_owned()];
        assert_eq!(
            selected_enabled_optional_features(&features, &selected).unwrap(),
            ["TelnetClient"]
        );
    }

    #[test]
    fn absent_features_are_skipped_and_unexpected_states_fail_closed() {
        let selected = vec!["TelnetClient".to_owned(), "TFTP".to_owned()];
        let features = vec![feature("TelnetClient", "Enable Pending")];
        assert!(selected_enabled_optional_features(&features, &selected).is_err());

        let absent = vec!["TFTP".to_owned()];
        assert!(
            selected_enabled_optional_features(&[], &absent)
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn verification_requires_each_changed_feature_to_be_disabled() {
        let names = vec!["TelnetClient".to_owned(), "TFTP".to_owned()];
        let after = vec![feature("TelnetClient", "Disabled")];
        let remaining = optional_features_not_disabled(&after, &names);
        assert_eq!(remaining, ["TFTP (не найден после фиксации WIM)"]);
    }

    #[test]
    fn driver_delta_contains_only_new_published_names() {
        let driver = |published_name: &str| crate::WindowsDriverInventory {
            published_name: published_name.to_owned(),
            original_file_name: None,
            inbox: Some("No".to_owned()),
            class_name: None,
            provider_name: None,
            date: None,
            version: None,
        };
        let before = vec![driver("oem0.inf")];
        let after = vec![driver("oem0.inf"), driver("oem1.inf")];

        assert_eq!(newly_added_driver_packages(&before, &after), ["oem1.inf"]);
    }

    #[test]
    fn selection_only_accepts_known_unique_features() {
        let name = WINDOWS_FEATURE_OPTIONS[0].feature_name.to_owned();
        assert!(validate_optional_feature_selection(std::slice::from_ref(&name)).is_ok());

        let unknown =
            validate_optional_feature_selection(&["UnknownFeature".to_owned()]).unwrap_err();
        assert!(matches!(
            unknown,
            IsoBuilderError::UnknownOptionalFeature(_)
        ));

        let duplicate = validate_optional_feature_selection(&[name.clone(), name]).unwrap_err();
        assert!(matches!(
            duplicate,
            IsoBuilderError::DuplicateOptionalFeature(_)
        ));
    }
}

#[cfg(test)]
mod disk_space_tests {
    use super::{SpaceEstimateInput, estimate_space_requirements, same_volume};
    use crate::InstallImageKind;
    use std::path::Path;

    #[test]
    fn estimates_workspace_and_output_separately() {
        let estimate = estimate_space_requirements(SpaceEstimateInput {
            media_bytes: 4 * 1024 * 1024 * 1024,
            install_image_bytes: 5 * 1024 * 1024 * 1024,
            kind: InstallImageKind::Wim,
            driver_source_bytes: 0,
            update_source_bytes: 0,
            target_image_count: 1,
        });

        assert!(estimate.workspace_bytes > 4 * 1024 * 1024 * 1024);
        assert!(estimate.output_bytes > 4 * 1024 * 1024 * 1024);
        assert!(estimate.workspace_bytes > estimate.output_bytes);
    }

    #[test]
    fn esd_export_reserves_more_space_than_wim_export() {
        let wim = estimate_space_requirements(SpaceEstimateInput {
            media_bytes: 1_000,
            install_image_bytes: 1_000,
            kind: InstallImageKind::Wim,
            driver_source_bytes: 0,
            update_source_bytes: 0,
            target_image_count: 1,
        });
        let esd = estimate_space_requirements(SpaceEstimateInput {
            media_bytes: 1_000,
            install_image_bytes: 1_000,
            kind: InstallImageKind::Esd,
            driver_source_bytes: 0,
            update_source_bytes: 0,
            target_image_count: 1,
        });

        assert!(esd.workspace_bytes > wim.workspace_bytes);
        assert!(esd.output_bytes > wim.output_bytes);
    }

    #[test]
    fn driver_source_reserves_space_for_selected_editions() {
        let no_drivers = estimate_space_requirements(SpaceEstimateInput {
            media_bytes: 1_000,
            install_image_bytes: 1_000,
            kind: InstallImageKind::Wim,
            driver_source_bytes: 0,
            update_source_bytes: 0,
            target_image_count: 1,
        });
        let with_drivers = estimate_space_requirements(SpaceEstimateInput {
            media_bytes: 1_000,
            install_image_bytes: 1_000,
            kind: InstallImageKind::Wim,
            driver_source_bytes: 500,
            update_source_bytes: 0,
            target_image_count: 2,
        });

        assert!(with_drivers.workspace_bytes > no_drivers.workspace_bytes);
        assert!(with_drivers.output_bytes > no_drivers.output_bytes);
    }

    #[test]
    fn update_source_reserves_space_for_selected_editions() {
        let no_updates = estimate_space_requirements(SpaceEstimateInput {
            media_bytes: 1_000,
            install_image_bytes: 1_000,
            kind: InstallImageKind::Wim,
            driver_source_bytes: 0,
            update_source_bytes: 0,
            target_image_count: 1,
        });
        let with_updates = estimate_space_requirements(SpaceEstimateInput {
            media_bytes: 1_000,
            install_image_bytes: 1_000,
            kind: InstallImageKind::Wim,
            driver_source_bytes: 0,
            update_source_bytes: 500,
            target_image_count: 2,
        });

        assert!(with_updates.workspace_bytes > no_updates.workspace_bytes);
        assert!(with_updates.output_bytes > no_updates.output_bytes);
    }

    #[test]
    fn space_estimation_saturates_instead_of_overflowing() {
        let estimate = estimate_space_requirements(SpaceEstimateInput {
            media_bytes: u64::MAX,
            install_image_bytes: u64::MAX,
            kind: InstallImageKind::Esd,
            driver_source_bytes: u64::MAX,
            update_source_bytes: u64::MAX,
            target_image_count: u64::MAX,
        });

        assert_eq!(estimate.workspace_bytes, u64::MAX);
        assert_eq!(estimate.output_bytes, u64::MAX);
    }

    #[test]
    fn volume_comparison_is_case_insensitive() {
        assert!(same_volume(Path::new("C:\\"), Path::new("c:\\")));
        assert!(!same_volume(Path::new("C:\\"), Path::new("D:\\")));
    }
}

fn copy_media_tree<F>(
    source: &Path,
    destination: &Path,
    excluded_relative: &[PathBuf],
    total: u64,
    report_progress: &mut F,
) -> Result<u64, IsoBuilderError>
where
    F: FnMut(BuildProgress),
{
    let mut copied = 0u64;
    copy_directory_entries(
        source,
        destination,
        source,
        excluded_relative,
        total,
        &mut copied,
        report_progress,
    )?;
    Ok(copied)
}

fn copy_directory_entries<F>(
    root: &Path,
    destination: &Path,
    current: &Path,
    excluded_relative: &[PathBuf],
    total: u64,
    copied: &mut u64,
    report_progress: &mut F,
) -> Result<(), IsoBuilderError>
where
    F: FnMut(BuildProgress),
{
    for entry in fs::read_dir(current)? {
        let entry = entry?;
        let source_path = entry.path();
        let relative = source_path
            .strip_prefix(root)
            .map_err(|_| IsoBuilderError::WorkspaceOnSourceImage)?;
        if excluded_relative
            .iter()
            .any(|excluded| relative == excluded)
        {
            continue;
        }

        let destination_path = destination.join(relative);
        let file_type = entry.file_type()?;

        if file_type.is_symlink() {
            return Err(IsoBuilderError::VerificationFailed(format!(
                "исходный ISO содержит ссылку, копирование которой запрещено: {}",
                source_path.display()
            )));
        }

        if file_type.is_dir() {
            fs::create_dir_all(&destination_path)?;
            copy_directory_entries(
                root,
                destination,
                &source_path,
                excluded_relative,
                total,
                copied,
                report_progress,
            )?;
        } else if file_type.is_file() {
            if let Some(parent) = destination_path.parent() {
                fs::create_dir_all(parent)?;
            }
            let size = entry.metadata()?.len();
            fs::copy(&source_path, &destination_path)?;
            *copied = copied.saturating_add(size);
            report_progress(BuildProgress {
                stage: BuildStage::CopyingMedia,
                message: format!("Копирование {}", relative.display()),
                completed: Some(*copied),
                total: Some(total),
            });
        }
    }
    Ok(())
}

const IMAPI2_CREATE_ISO_SCRIPT: &str = r#"
$ErrorActionPreference = 'Stop'
$media = $env:OURWINDOWS_MEDIA_ROOT
$output = $env:OURWINDOWS_ISO_OUTPUT
$workspace = $env:OURWINDOWS_IMAPI_WORKSPACE
$label = $env:OURWINDOWS_ISO_LABEL
$hasBios = $env:OURWINDOWS_HAS_BIOS -eq '1'
$hasUefi = $env:OURWINDOWS_HAS_UEFI -eq '1'
if (-not $hasBios -and -not $hasUefi) { throw 'В исходном ISO не найден BIOS- или UEFI-загрузчик.' }

$image = New-Object -ComObject IMAPI2FS.MsftFileSystemImage
$image.FileSystemsToCreate = 4
$image.UDFRevision = 0x102
$image.VolumeName = $label
$image.WorkingDirectory = $workspace
$image.StageFiles = $false
$image.Root.AddTree($media, $false)
$bootOptions = @()
$bootStreams = @()

function New-BootOptions([string]$path, [int]$platform) {
    if (-not (Test-Path -LiteralPath $path -PathType Leaf)) { throw "Не найден загрузочный файл: $path" }
    $stream = New-Object -ComObject ADODB.Stream
    $stream.Type = 1
    $stream.Open()
    $stream.LoadFromFile($path)
    $options = New-Object -ComObject IMAPI2FS.BootOptions
    $options.Manufacturer = 'Microsoft'
    $options.PlatformId = $platform
    $options.Emulation = 0
    $options.AssignBootImage($stream)
    $script:bootStreams += $stream
    return $options
}
if ($hasBios) { $bootOptions += New-BootOptions (Join-Path $media 'boot\etfsboot.com') 0 }
if ($hasUefi) { $bootOptions += New-BootOptions (Join-Path $media 'efi\microsoft\boot\efisys.bin') 239 }
$image.BootImageOptionsArray = $bootOptions
$result = $image.CreateResultImage()
$imageStream = $result.ImageStream
$outputStream = [System.IO.File]::Create($output)
$readCount = [System.Runtime.InteropServices.Marshal]::AllocHGlobal(4)
$buffer = New-Object byte[] (1024 * 1024)
try {
    while ($true) {
        [System.Runtime.InteropServices.Marshal]::WriteInt32($readCount, 0)
        $imageStream.Read($buffer, $buffer.Length, $readCount)
        $count = [System.Runtime.InteropServices.Marshal]::ReadInt32($readCount)
        if ($count -le 0) { break }
        $outputStream.Write($buffer, 0, $count)
    }
    $outputStream.Flush($true)
}
finally {
    [System.Runtime.InteropServices.Marshal]::FreeHGlobal($readCount)
    $outputStream.Dispose()
    foreach ($stream in $bootStreams) { try { $stream.Close() } catch {} }
}
if (-not (Test-Path -LiteralPath $output -PathType Leaf) -or (Get-Item -LiteralPath $output).Length -eq 0) { throw 'IMAPI2 не сформировал итоговый ISO.' }
"#;

const LAPTOP_PROFILE_SETUP_COMPLETE: &str = r#"@echo off
setlocal
"%WINDIR%\System32\WindowsPowerShell\v1.0\powershell.exe" -NoProfile -ExecutionPolicy Bypass -File "%WINDIR%\Setup\Scripts\OurWindows-LaptopProfile.ps1"
exit /b 0
"#;

const LAPTOP_PROFILE_POWERSHELL: &str = r#"
$ErrorActionPreference = 'Stop'
$stateDirectory = Join-Path $env:ProgramData 'OurWindows'
$logPath = Join-Path $stateDirectory 'LaptopProfile.log'
$markerPath = Join-Path $stateDirectory 'LaptopProfile.applied'
New-Item -ItemType Directory -Path $stateDirectory -Force | Out-Null
function Write-ProfileLog([string]$message) {
    Add-Content -LiteralPath $logPath -Value ('[{0}] {1}' -f (Get-Date -Format 's'), $message) -Encoding UTF8
}
if (Test-Path -LiteralPath $markerPath) { exit 0 }
try {
    $battery = Get-CimInstance -ClassName Win32_Battery -ErrorAction SilentlyContinue
    if (-not $battery) {
        Write-ProfileLog 'Профиль пропущен: аккумулятор не обнаружен.'
        Set-Content -LiteralPath $markerPath -Value 'skipped-no-battery' -Encoding ASCII
        exit 0
    }
    $powercfg = Join-Path $env:SystemRoot 'System32\powercfg.exe'
    function Invoke-PowerCfg([string[]]$arguments) {
        & $powercfg @arguments
        if ($LASTEXITCODE -ne 0) { throw ('powercfg завершился с кодом {0}: {1}' -f $LASTEXITCODE, ($arguments -join ' ')) }
    }
    $scheme = 'SCHEME_BALANCED'
    Invoke-PowerCfg @('/setacvalueindex', $scheme, 'SUB_VIDEO', 'VIDEOIDLE', '600')
    Invoke-PowerCfg @('/setdcvalueindex', $scheme, 'SUB_VIDEO', 'VIDEOIDLE', '300')
    Invoke-PowerCfg @('/setacvalueindex', $scheme, 'SUB_SLEEP', 'STANDBYIDLE', '1800')
    Invoke-PowerCfg @('/setdcvalueindex', $scheme, 'SUB_SLEEP', 'STANDBYIDLE', '900')
    Invoke-PowerCfg @('/setacvalueindex', $scheme, 'SUB_SLEEP', 'HIBERNATEIDLE', '10800')
    Invoke-PowerCfg @('/setdcvalueindex', $scheme, 'SUB_SLEEP', 'HIBERNATEIDLE', '3600')
    Invoke-PowerCfg @('/setacvalueindex', $scheme, 'SUB_BUTTONS', 'LIDACTION', '1')
    Invoke-PowerCfg @('/setdcvalueindex', $scheme, 'SUB_BUTTONS', 'LIDACTION', '1')
    Invoke-PowerCfg @('/setdcvalueindex', $scheme, 'SUB_ENERGYSAVER', 'ESBATTTHRESHOLD', '20')
    Invoke-PowerCfg @('/setactive', $scheme)
    Write-ProfileLog 'Профиль ноутбука применён: Balanced, экран/сон/гибернация, крышка, Energy Saver 20%.'
    Set-Content -LiteralPath $markerPath -Value 'applied' -Encoding ASCII
}
catch {
    Write-ProfileLog ('Ошибка применения профиля: ' + $_.Exception.Message)
    exit 1
}
"#;

fn create_iso_with_imapi2(
    media_directory: &Path,
    output_iso: &Path,
    workspace_directory: &Path,
    volume_label: Option<&str>,
    has_bios_boot: bool,
    has_uefi_boot: bool,
) -> Result<(), IsoBuilderError> {
    let script_path = workspace_directory.join("create-iso-imapi2.ps1");
    fs::write(&script_path, IMAPI2_CREATE_ISO_SCRIPT)?;
    let output = Command::new("powershell.exe")
        .args([
            OsStr::new("-NoLogo"),
            OsStr::new("-NoProfile"),
            OsStr::new("-NonInteractive"),
            OsStr::new("-ExecutionPolicy"),
            OsStr::new("Bypass"),
            OsStr::new("-File"),
            script_path.as_os_str(),
        ])
        .env("OURWINDOWS_MEDIA_ROOT", media_directory)
        .env("OURWINDOWS_ISO_OUTPUT", output_iso)
        .env("OURWINDOWS_IMAPI_WORKSPACE", workspace_directory)
        .env(
            "OURWINDOWS_ISO_LABEL",
            volume_label
                .filter(|label| !label.trim().is_empty())
                .unwrap_or("OURWINDOWS"),
        )
        .env("OURWINDOWS_HAS_BIOS", if has_bios_boot { "1" } else { "0" })
        .env("OURWINDOWS_HAS_UEFI", if has_uefi_boot { "1" } else { "0" })
        .output()
        .map_err(|error| IsoBuilderError::Imapi2Failed(error.to_string()))?;
    if !output.status.success() {
        let _ = fs::remove_file(output_iso);
        return Err(IsoBuilderError::Imapi2Failed(
            format!(
                "{}{}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            )
            .trim()
            .to_owned(),
        ));
    }
    if !output_iso.is_file() {
        return Err(IsoBuilderError::Imapi2Failed(
            "PowerShell завершился успешно, но ISO не найден.".to_owned(),
        ));
    }
    Ok(())
}

fn install_laptop_profile_files(media_directory: &Path) -> Result<(), IsoBuilderError> {
    let answer_file = media_directory.join("autounattend.xml");
    if answer_file.exists() {
        return Err(IsoBuilderError::LaptopProfileAnswerFileConflict);
    }
    let scripts_directory = media_directory
        .join("sources")
        .join("$OEM$")
        .join("\u{24}\u{24}")
        .join("Setup")
        .join("Scripts");
    for file_name in ["SetupComplete.cmd", "OurWindows-LaptopProfile.ps1"] {
        let path = scripts_directory.join(file_name);
        if path.exists() {
            return Err(IsoBuilderError::LaptopProfileScriptConflict(path));
        }
    }
    fs::create_dir_all(&scripts_directory)?;
    fs::write(
        scripts_directory.join("SetupComplete.cmd"),
        LAPTOP_PROFILE_SETUP_COMPLETE.as_bytes(),
    )?;
    fs::write(
        scripts_directory.join("OurWindows-LaptopProfile.ps1"),
        LAPTOP_PROFILE_POWERSHELL.as_bytes(),
    )?;

    let mut components = String::new();
    for architecture in ["amd64", "arm64", "x86"] {
        components.push_str(&format!(
            r#"
    <component name="Microsoft-Windows-Shell-Setup" processorArchitecture="{architecture}" publicKeyToken="31bf3856ad364e35" language="neutral" versionScope="nonSxS">
      <FirstLogonCommands>
        <SynchronousCommand wcm:action="add">
          <Order>1</Order>
          <CommandLine>cmd.exe /c %WINDIR%\System32\WindowsPowerShell\v1.0\powershell.exe -NoProfile -ExecutionPolicy Bypass -File %WINDIR%\Setup\Scripts\OurWindows-LaptopProfile.ps1</CommandLine>
          <Description>Применение профиля электропитания ноутбука OurWindows</Description>
          <WillReboot>Never</WillReboot>
        </SynchronousCommand>
      </FirstLogonCommands>
    </component>"#
        ));
    }
    let unattend = format!(
        r#"<?xml version="1.0" encoding="utf-8"?>
<unattend xmlns="urn:schemas-microsoft-com:unattend" xmlns:wcm="http://schemas.microsoft.com/WMIConfig/2002/State">
  <settings pass="oobeSystem">{components}
  </settings>
</unattend>
"#
    );
    fs::write(answer_file, unattend.as_bytes())?;
    Ok(())
}

#[cfg(test)]
mod laptop_profile_tests {
    use super::install_laptop_profile_files;
    use crate::IsoBuilderError;
    use std::{
        fs,
        path::PathBuf,
        time::{SystemTime, UNIX_EPOCH},
    };

    fn temporary_directory() -> PathBuf {
        let timestamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path = std::env::temp_dir().join(format!(
            "ourwindows-laptop-profile-{}-{timestamp}",
            std::process::id()
        ));
        fs::create_dir_all(&path).unwrap();
        path
    }

    fn scripts_directory(media_directory: &std::path::Path) -> PathBuf {
        media_directory
            .join("sources")
            .join("$OEM$")
            .join("\u{24}\u{24}")
            .join("Setup")
            .join("Scripts")
    }

    #[test]
    fn creates_unattend_and_setup_scripts() {
        let root = temporary_directory();
        let media = root.join("media");
        fs::create_dir_all(&media).unwrap();

        install_laptop_profile_files(&media).unwrap();

        let scripts = scripts_directory(&media);
        assert!(media.join("autounattend.xml").is_file());
        assert!(scripts.join("SetupComplete.cmd").is_file());
        assert!(scripts.join("OurWindows-LaptopProfile.ps1").is_file());
        let unattend = fs::read_to_string(media.join("autounattend.xml")).unwrap();
        assert!(unattend.contains("FirstLogonCommands"));
        assert!(unattend.contains("processorArchitecture=\"amd64\""));
        assert!(unattend.contains("processorArchitecture=\"arm64\""));
        assert!(unattend.contains("processorArchitecture=\"x86\""));

        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn preserves_existing_unattend_file() {
        let root = temporary_directory();
        let media = root.join("media");
        fs::create_dir_all(&media).unwrap();
        let answer_file = media.join("autounattend.xml");
        fs::write(&answer_file, b"user answer file").unwrap();

        let error = install_laptop_profile_files(&media).unwrap_err();

        assert!(matches!(
            error,
            IsoBuilderError::LaptopProfileAnswerFileConflict
        ));
        assert_eq!(fs::read(&answer_file).unwrap(), b"user answer file");
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn preserves_existing_setup_complete_script() {
        let root = temporary_directory();
        let media = root.join("media");
        let scripts = scripts_directory(&media);
        fs::create_dir_all(&scripts).unwrap();
        let setup_complete = scripts.join("SetupComplete.cmd");
        fs::write(&setup_complete, b"vendor script").unwrap();

        let error = install_laptop_profile_files(&media).unwrap_err();

        assert!(matches!(
            error,
            IsoBuilderError::LaptopProfileScriptConflict(_)
        ));
        assert_eq!(fs::read(&setup_complete).unwrap(), b"vendor script");
        assert!(!media.join("autounattend.xml").exists());
        fs::remove_dir_all(root).unwrap();
    }
}

fn create_boot_order_file(
    media_directory: &Path,
    workspace_directory: &Path,
) -> Result<PathBuf, IsoBuilderError> {
    const BOOT_ORDER: &[&str] = &[
        "boot/bcd",
        "boot/boot.sdi",
        "boot/bootfix.bin",
        "boot/bootsect.exe",
        "boot/etfsboot.com",
        "boot/memtest.efi",
        "boot/memtest.exe",
        "boot/en-us/bootsect.exe.mui",
        "boot/fonts/chs_boot.ttf",
        "boot/fonts/cht_boot.ttf",
        "boot/fonts/jpn_boot.ttf",
        "boot/fonts/kor_boot.ttf",
        "boot/fonts/wgl4_boot.ttf",
        "efi/boot/bootx64.efi",
        "efi/boot/bootaa64.efi",
        "efi/boot/bootia32.efi",
        "efi/microsoft/boot/efisys.bin",
        "sources/boot.wim",
    ];

    let mut entries = Vec::new();
    for relative in BOOT_ORDER {
        if media_directory.join(relative).is_file() {
            entries.push(relative.replace('/', "\\"));
        }
    }

    if entries.is_empty() {
        return Err(IsoBuilderError::VerificationFailed(
            "не удалось сформировать список файлов порядка загрузки".to_owned(),
        ));
    }

    let order_file = workspace_directory.join("oscdimg-boot-order.txt");
    let contents = format!("{}\r\n", entries.join("\r\n"));
    fs::write(&order_file, contents.as_bytes())?;
    Ok(order_file)
}

fn create_bootable_iso(
    oscdimg: &Path,
    media_directory: &Path,
    output_iso: &Path,
    boot_order_file: &Path,
    has_bios_boot: bool,
    has_uefi_boot: bool,
) -> Result<(), IsoBuilderError> {
    let mut args = vec![
        OsString::from("-m"),
        OsString::from("-o"),
        OsString::from("-u2"),
        OsString::from("-udfver102"),
    ];

    match (has_bios_boot, has_uefi_boot) {
        (true, true) => {
            let bios = short_path_for_oscdimg(&media_directory.join("boot/etfsboot.com"))?;
            let uefi =
                short_path_for_oscdimg(&media_directory.join("efi/microsoft/boot/efisys.bin"))?;

            let mut boot_data = OsString::from("-bootdata:2#p0,e,b");
            boot_data.push(&bios);
            boot_data.push("#pEF,e,b");
            boot_data.push(&uefi);
            args.push(boot_data);
        }
        (true, false) => {
            let bios = short_path_for_oscdimg(&media_directory.join("boot/etfsboot.com"))?;
            let mut boot_file = OsString::from("-b");
            boot_file.push(bios);
            args.push(boot_file);
            args.push(OsString::from("-p0"));
        }
        (false, true) => {
            let uefi =
                short_path_for_oscdimg(&media_directory.join("efi/microsoft/boot/efisys.bin"))?;
            let mut boot_file = OsString::from("-b");
            boot_file.push(uefi);
            args.push(boot_file);
            args.push(OsString::from("-pEF"));
        }
        (false, false) => {
            return Err(IsoBuilderError::VerificationFailed(
                "не найден BIOS- или UEFI-загрузчик".to_owned(),
            ));
        }
    }

    let short_order_file = short_path_for_oscdimg(boot_order_file)?;
    let mut order_argument = OsString::from("-yo");
    order_argument.push(short_order_file);
    args.push(order_argument);

    args.push(media_directory.as_os_str().to_owned());
    args.push(output_iso.as_os_str().to_owned());

    let output = Command::new(oscdimg).args(args).output()?;
    if !output.status.success() {
        if output_iso.exists() {
            let _ = fs::remove_file(output_iso);
        }
        return Err(IsoBuilderError::ToolFailed {
            tool: "oscdimg",
            code: output.status.code().unwrap_or(-1),
            output: format!(
                "{}{}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            )
            .trim()
            .to_owned(),
        });
    }
    if !output_iso.is_file() {
        return Err(IsoBuilderError::VerificationFailed(
            "oscdimg завершился без ошибки, но итоговый файл не найден".to_owned(),
        ));
    }
    Ok(())
}

fn short_path_for_oscdimg(path: &Path) -> Result<OsString, IsoBuilderError> {
    use windows::{Win32::Storage::FileSystem::GetShortPathNameW, core::PCWSTR};

    let mut input: Vec<u16> = path.as_os_str().encode_wide().collect();
    input.push(0);
    let mut buffer = vec![0u16; 32_768];

    // SAFETY: input is a null-terminated UTF-16 path and buffer is writable
    // storage with a known capacity in UTF-16 code units.
    let length = unsafe { GetShortPathNameW(PCWSTR(input.as_ptr()), Some(buffer.as_mut_slice())) };

    if length == 0 || length as usize >= buffer.len() {
        return Err(IsoBuilderError::BootPathContainsSpaces(path.to_path_buf()));
    }

    let short_path = OsString::from_wide(&buffer[..length as usize]);
    if short_path.to_string_lossy().contains(' ') {
        return Err(IsoBuilderError::BootPathContainsSpaces(path.to_path_buf()));
    }

    Ok(short_path)
}

#[cfg(test)]
mod dism_export_tests {
    use super::export_image_arguments;
    use std::{
        ffi::{OsStr, OsString},
        fs,
        path::PathBuf,
        time::{SystemTime, UNIX_EPOCH},
    };

    fn temp_dir() -> PathBuf {
        let timestamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path = std::env::temp_dir().join(format!("ourwindows-dism-{timestamp}"));
        fs::create_dir(&path).unwrap();
        path
    }

    #[test]
    fn first_export_uses_maximum_compression() {
        let directory = temp_dir();
        let source = directory.join("install.esd");
        let destination = directory.join("install.wim");

        let args = export_image_arguments(&source, 4, &destination, None);
        assert!(args.iter().any(|arg| arg == OsStr::new("/Compress:max")));
        assert!(args.iter().any(|arg| arg == OsStr::new("/CheckIntegrity")));

        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn subsequent_exports_do_not_pass_compression_option() {
        let directory = temp_dir();
        let source = directory.join("install.esd");
        let destination = directory.join("install.wim");
        fs::write(&destination, b"existing WIM").unwrap();

        let args = export_image_arguments(&source, 7, &destination, None);
        assert!(
            !args
                .iter()
                .any(|arg| arg.to_string_lossy().starts_with("/Compress"))
        );
        assert!(args.iter().any(|arg| arg == OsStr::new("/CheckIntegrity")));

        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn split_source_export_passes_swm_file_pattern() {
        let directory = temp_dir();
        let source = directory.join("install.swm");
        let pattern = directory.join("install*.swm");
        let destination = directory.join("install.wim");

        let args = export_image_arguments(&source, 4, &destination, Some(&pattern));
        let mut expected = OsString::from("/SWMFile:");
        expected.push(&pattern);
        assert!(args.iter().any(|arg| arg == &expected));
        assert!(args.iter().any(|arg| arg == OsStr::new("/Compress:max")));

        fs::remove_dir_all(directory).unwrap();
    }
}

#[cfg(test)]
mod publication_tests {
    use super::{TemporaryIsoOutput, ensure_image_catalog_matches, move_file_without_replacement};
    use crate::{IsoBuilderError, WindowsImageInfo};
    use std::{
        fs,
        path::PathBuf,
        time::{SystemTime, UNIX_EPOCH},
    };

    fn temporary_directory(label: &str) -> PathBuf {
        let timestamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path = std::env::temp_dir().join(format!(
            "ourwindows-iso-{label}-{}-{timestamp}",
            std::process::id()
        ));
        fs::create_dir(&path).unwrap();
        path
    }

    fn image(index: u32, name: &str) -> WindowsImageInfo {
        WindowsImageInfo {
            index,
            name: name.to_owned(),
            description: Some(name.to_owned()),
            architecture: Some("x64".to_owned()),
            version: Some("10.0.26100".to_owned()),
            size_bytes: Some(1_024),
            languages: vec!["en-US".to_owned()],
        }
    }

    #[test]
    fn move_file_without_replacement_moves_the_completed_iso() {
        let directory = temporary_directory("move-success");
        let source = directory.join("temporary.iso");
        let destination = directory.join("result.iso");
        fs::write(&source, b"complete ISO").unwrap();

        move_file_without_replacement(&source, &destination).unwrap();

        assert!(!source.exists());
        assert_eq!(fs::read(&destination).unwrap(), b"complete ISO");
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn move_file_without_replacement_preserves_existing_destination() {
        let directory = temporary_directory("move-existing");
        let source = directory.join("temporary.iso");
        let destination = directory.join("result.iso");
        fs::write(&source, b"new ISO").unwrap();
        fs::write(&destination, b"user file").unwrap();

        let error = move_file_without_replacement(&source, &destination).unwrap_err();

        assert!(matches!(error, IsoBuilderError::OutputAlreadyExists(_)));
        assert_eq!(fs::read(&source).unwrap(), b"new ISO");
        assert_eq!(fs::read(&destination).unwrap(), b"user file");
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn temporary_output_removes_unpublished_file_on_drop() {
        let directory = temporary_directory("drop");
        let destination = directory.join("result.iso");
        let temporary = TemporaryIsoOutput::new(&destination).unwrap();
        let temporary_path = temporary.path().to_path_buf();
        fs::write(&temporary_path, b"unfinished ISO").unwrap();

        drop(temporary);

        assert!(!temporary_path.exists());
        assert!(!destination.exists());
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn temporary_output_commit_does_not_replace_existing_file() {
        let directory = temporary_directory("commit-existing");
        let destination = directory.join("result.iso");
        let temporary = TemporaryIsoOutput::new(&destination).unwrap();
        let temporary_path = temporary.path().to_path_buf();
        fs::write(&temporary_path, b"new ISO").unwrap();
        fs::write(&destination, b"user file").unwrap();

        let error = temporary.commit().unwrap_err();

        assert!(matches!(error, IsoBuilderError::OutputAlreadyExists(_)));
        assert!(!temporary_path.exists());
        assert_eq!(fs::read(&destination).unwrap(), b"user file");
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn image_catalog_verification_accepts_reindexed_exports() {
        let home = image(1, "Windows 11 Home");
        let pro = image(2, "Windows 11 Pro");
        let expected = [&home, &pro];
        let actual = [image(1, "Windows 11 Pro"), image(2, "Windows 11 Home")];

        ensure_image_catalog_matches(&expected, &actual, "тестовом WIM").unwrap();
    }

    #[test]
    fn image_catalog_verification_rejects_missing_or_changed_editions() {
        let home = image(1, "Windows 11 Home");
        let pro = image(2, "Windows 11 Pro");
        let expected = [&home, &pro];
        let actual = [
            image(1, "Windows 11 Home"),
            image(2, "Windows 11 Enterprise"),
        ];

        assert!(ensure_image_catalog_matches(&expected, &actual, "тестовом WIM").is_err());
        assert!(
            ensure_image_catalog_matches(&expected, &[image(1, "Windows 11 Home")], "тестовом WIM")
                .is_err()
        );
    }
}

#[cfg(test)]
mod split_install_image_tests {
    use super::{find_install_image, split_install_image_files};
    use crate::{InstallImageKind, IsoBuilderError};
    use std::{
        fs,
        path::PathBuf,
        time::{SystemTime, UNIX_EPOCH},
    };

    fn temp_dir() -> PathBuf {
        let timestamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path = std::env::temp_dir().join(format!("ourwindows-swm-{timestamp}"));
        fs::create_dir(&path).unwrap();
        path
    }

    #[test]
    fn detects_and_orders_complete_split_install_image_set() {
        let directory = temp_dir();
        fs::write(directory.join("install3.swm"), b"part 3").unwrap();
        fs::write(directory.join("install.swm"), b"part 1").unwrap();
        fs::write(directory.join("install2.swm"), b"part 2").unwrap();
        fs::write(directory.join("boot.wim"), b"boot").unwrap();

        let files = split_install_image_files(&directory).unwrap();
        let names = files
            .iter()
            .map(|path| path.file_name().unwrap().to_string_lossy().into_owned())
            .collect::<Vec<_>>();
        assert_eq!(names, ["install.swm", "install2.swm", "install3.swm"]);

        let source = find_install_image(&directory).unwrap();
        assert_eq!(source.kind, InstallImageKind::Swm);
        assert_eq!(source.files.len(), 3);
        assert_eq!(source.primary_file.file_name().unwrap(), "install.swm");
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn rejects_missing_split_part() {
        let directory = temp_dir();
        fs::write(directory.join("install.swm"), b"part 1").unwrap();
        fs::write(directory.join("install3.swm"), b"part 3").unwrap();

        let error = split_install_image_files(&directory).unwrap_err();
        assert!(matches!(
            error,
            IsoBuilderError::InvalidSplitInstallImageSet(_)
        ));
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn rejects_numbered_parts_without_first_part() {
        let directory = temp_dir();
        fs::write(directory.join("install2.swm"), b"part 2").unwrap();

        let error = split_install_image_files(&directory).unwrap_err();
        assert!(matches!(
            error,
            IsoBuilderError::InvalidSplitInstallImageSet(_)
        ));
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn rejects_ambiguous_wim_and_swm_sources() {
        let directory = temp_dir();
        fs::write(directory.join("install.wim"), b"wim").unwrap();
        fs::write(directory.join("install.swm"), b"swm").unwrap();

        let error = find_install_image(&directory).unwrap_err();
        assert!(matches!(error, IsoBuilderError::AmbiguousInstallImages));
        fs::remove_dir_all(directory).unwrap();
    }
}

#[cfg(test)]
mod driver_directory_tests {
    use super::{IsoBuilderError, inspect_driver_directory};
    use std::{
        fs,
        path::PathBuf,
        time::{SystemTime, UNIX_EPOCH},
    };

    fn temporary_directory() -> PathBuf {
        let timestamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path = std::env::temp_dir().join(format!(
            "ourwindows-driver-scan-{}-{timestamp}",
            std::process::id()
        ));
        fs::create_dir_all(&path).unwrap();
        path
    }

    #[test]
    fn scans_nested_inf_files_case_insensitively_and_counts_payload_bytes() {
        let root = temporary_directory();
        let nested = root.join("vendor").join("network");
        fs::create_dir_all(&nested).unwrap();
        fs::write(root.join("README.txt"), b"docs").unwrap();
        fs::write(nested.join("net.INF"), b"inf").unwrap();
        fs::write(nested.join("net.sys"), b"driver").unwrap();

        let inspected = inspect_driver_directory(&root).unwrap();

        assert_eq!(inspected.inf_count, 1);
        assert_eq!(inspected.total_bytes, 13);
        assert_eq!(inspected.path, root.canonicalize().unwrap());

        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn rejects_directory_without_inf_files() {
        let root = temporary_directory();
        fs::write(root.join("driver.sys"), b"binary").unwrap();

        let error = inspect_driver_directory(&root).unwrap_err();

        assert!(matches!(error, IsoBuilderError::NoDriverInfFiles(_)));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn rejects_missing_driver_directory() {
        let root = temporary_directory();
        let missing = root.join("missing");

        let error = inspect_driver_directory(&missing).unwrap_err();

        assert!(matches!(error, IsoBuilderError::InvalidDriverDirectory(_)));
        fs::remove_dir_all(root).unwrap();
    }
}

#[cfg(test)]
mod oscdimg_discovery_tests {
    use super::oscdimg_candidates_from_root;
    use std::path::Path;

    #[test]
    fn searches_standard_windows_adk_installation() {
        let candidates =
            oscdimg_candidates_from_root(Path::new(r"C:\Program Files (x86)\Windows Kits\10"));

        assert!(candidates.contains(&Path::new(
            r"C:\Program Files (x86)\Windows Kits\10\Assessment and Deployment Kit\Deployment Tools\amd64\Oscdimg\oscdimg.exe"
        ).to_path_buf()));
    }

    #[test]
    fn searches_custom_adk_installation_root() {
        let candidates = oscdimg_candidates_from_root(Path::new(r"D:\Tools\WindowsADK"));

        assert!(
            candidates.contains(
                &Path::new(r"D:\Tools\WindowsADK\Deployment Tools\amd64\Oscdimg\oscdimg.exe")
                    .to_path_buf()
            )
        );
    }

    #[test]
    fn includes_x86_tool_as_a_fallback() {
        let candidates = oscdimg_candidates_from_root(Path::new(r"C:\Windows Kits\10"));

        assert!(
            candidates.contains(
                &Path::new(r"C:\Windows Kits\10\Deployment Tools\x86\Oscdimg\oscdimg.exe")
                    .to_path_buf()
            )
        );
    }
}
