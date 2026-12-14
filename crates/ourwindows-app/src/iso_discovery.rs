use std::{
    fs,
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant, SystemTime},
};

#[cfg(windows)]
use std::{
    ffi::OsStr,
    iter::once,
    os::windows::{ffi::OsStrExt, fs::MetadataExt},
};

#[cfg(windows)]
use windows::{Win32::Storage::FileSystem::GetDriveTypeW, core::PCWSTR};

#[cfg(windows)]
const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0000_0400;
#[cfg(windows)]
const DRIVE_REMOVABLE: u32 = 2;
#[cfg(windows)]
const DRIVE_FIXED: u32 = 3;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DriveKind {
    Fixed,
    Removable,
}

impl DriveKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::Fixed => "Локальный диск",
            Self::Removable => "Съёмный накопитель",
        }
    }

    pub fn sort_order(self) -> u8 {
        match self {
            Self::Removable => 0,
            Self::Fixed => 1,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScanRoot {
    pub path: PathBuf,
    pub kind: DriveKind,
}

#[derive(Clone, Debug)]
pub struct IsoCandidate {
    pub path: PathBuf,
    pub drive_root: PathBuf,
    pub drive_kind: DriveKind,
    pub size_bytes: u64,
    pub modified: Option<SystemTime>,
}

#[derive(Clone, Debug, Default)]
pub struct DiscoverySummary {
    pub roots_total: u64,
    pub roots_scanned: u64,
    pub directories_scanned: u64,
    pub entries_checked: u64,
    pub inaccessible_entries: u64,
    pub iso_found: u64,
    pub cancelled: bool,
}

#[derive(Clone, Debug)]
pub enum DiscoveryEvent {
    Started {
        roots: Vec<ScanRoot>,
    },
    Found(IsoCandidate),
    Progress {
        current_root: PathBuf,
        directories_scanned: u64,
        entries_checked: u64,
        inaccessible_entries: u64,
    },
    Completed(DiscoverySummary),
}

pub fn discover_iso_images<F>(cancel: &AtomicBool, mut report: F)
where
    F: FnMut(DiscoveryEvent),
{
    let roots = discover_scan_roots();
    report(DiscoveryEvent::Started {
        roots: roots.clone(),
    });

    let mut summary = DiscoverySummary {
        roots_total: roots.len() as u64,
        ..DiscoverySummary::default()
    };

    for root in &roots {
        if cancel.load(Ordering::Relaxed) {
            summary.cancelled = true;
            break;
        }

        summary.roots_scanned = summary.roots_scanned.saturating_add(1);
        scan_root(root, cancel, &mut summary, &mut report);
    }

    summary.cancelled |= cancel.load(Ordering::Relaxed);
    report(DiscoveryEvent::Completed(summary));
}

#[cfg(windows)]
fn discover_scan_roots() -> Vec<ScanRoot> {
    let mut roots = Vec::new();

    for letter in b'A'..=b'Z' {
        let drive = format!("{}:\\", char::from(letter));
        let root = PathBuf::from(&drive);
        if !root.is_dir() {
            continue;
        }

        let wide = OsStr::new(&drive)
            .encode_wide()
            .chain(once(0))
            .collect::<Vec<_>>();
        // SAFETY: the drive path is a valid, null-terminated UTF-16 root path.
        let drive_type = unsafe { GetDriveTypeW(PCWSTR(wide.as_ptr())) };

        let kind = match drive_type {
            DRIVE_REMOVABLE => DriveKind::Removable,
            DRIVE_FIXED => DriveKind::Fixed,
            _ => continue,
        };

        roots.push(ScanRoot { path: root, kind });
    }

    roots.sort_by(|left, right| {
        left.kind
            .sort_order()
            .cmp(&right.kind.sort_order())
            .then_with(|| left.path.cmp(&right.path))
    });
    roots
}

#[cfg(not(windows))]
fn discover_scan_roots() -> Vec<ScanRoot> {
    Vec::new()
}

fn scan_root<F>(
    root: &ScanRoot,
    cancel: &AtomicBool,
    summary: &mut DiscoverySummary,
    report: &mut F,
) where
    F: FnMut(DiscoveryEvent),
{
    let mut pending = vec![root.path.clone()];
    let mut last_progress = Instant::now();

    while let Some(directory) = pending.pop() {
        if cancel.load(Ordering::Relaxed) {
            summary.cancelled = true;
            break;
        }

        summary.directories_scanned = summary.directories_scanned.saturating_add(1);
        let entries = match fs::read_dir(&directory) {
            Ok(entries) => entries,
            Err(_) => {
                summary.inaccessible_entries = summary.inaccessible_entries.saturating_add(1);
                continue;
            }
        };

        for entry in entries {
            if cancel.load(Ordering::Relaxed) {
                summary.cancelled = true;
                break;
            }

            if last_progress.elapsed() >= Duration::from_millis(350) {
                report(DiscoveryEvent::Progress {
                    current_root: root.path.clone(),
                    directories_scanned: summary.directories_scanned,
                    entries_checked: summary.entries_checked,
                    inaccessible_entries: summary.inaccessible_entries,
                });
                last_progress = Instant::now();
            }

            let entry = match entry {
                Ok(entry) => entry,
                Err(_) => {
                    summary.inaccessible_entries = summary.inaccessible_entries.saturating_add(1);
                    continue;
                }
            };
            summary.entries_checked = summary.entries_checked.saturating_add(1);

            let path = entry.path();
            let metadata = match fs::symlink_metadata(&path) {
                Ok(metadata) => metadata,
                Err(_) => {
                    summary.inaccessible_entries = summary.inaccessible_entries.saturating_add(1);
                    continue;
                }
            };

            if is_reparse_point(&metadata) || metadata.file_type().is_symlink() {
                continue;
            }

            if metadata.is_file() {
                if is_iso_path(&path) {
                    let candidate = IsoCandidate {
                        path,
                        drive_root: root.path.clone(),
                        drive_kind: root.kind,
                        size_bytes: metadata.len(),
                        modified: metadata.modified().ok(),
                    };
                    summary.iso_found = summary.iso_found.saturating_add(1);
                    report(DiscoveryEvent::Found(candidate));
                }
                continue;
            }

            if metadata.is_dir() && !should_skip_directory(&entry.file_name()) {
                pending.push(path);
            }
        }

        if last_progress.elapsed() >= Duration::from_millis(350) {
            report(DiscoveryEvent::Progress {
                current_root: root.path.clone(),
                directories_scanned: summary.directories_scanned,
                entries_checked: summary.entries_checked,
                inaccessible_entries: summary.inaccessible_entries,
            });
            last_progress = Instant::now();
        }
    }

    report(DiscoveryEvent::Progress {
        current_root: root.path.clone(),
        directories_scanned: summary.directories_scanned,
        entries_checked: summary.entries_checked,
        inaccessible_entries: summary.inaccessible_entries,
    });
}

#[cfg(windows)]
fn is_reparse_point(metadata: &fs::Metadata) -> bool {
    metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
}

#[cfg(not(windows))]
fn is_reparse_point(_metadata: &fs::Metadata) -> bool {
    false
}

fn is_iso_path(path: &Path) -> bool {
    path.extension()
        .is_some_and(|extension| extension.to_string_lossy().eq_ignore_ascii_case("iso"))
}

fn should_skip_directory(name: &std::ffi::OsStr) -> bool {
    let name = name.to_string_lossy();
    name.eq_ignore_ascii_case("$RECYCLE.BIN")
        || name.eq_ignore_ascii_case("System Volume Information")
        || name.eq_ignore_ascii_case("$Extend")
}

#[cfg(test)]
mod tests {
    use super::{
        DiscoveryEvent, DiscoverySummary, DriveKind, ScanRoot, is_iso_path, scan_root,
        should_skip_directory,
    };
    use std::{
        ffi::OsStr,
        fs,
        path::PathBuf,
        sync::atomic::AtomicBool,
        time::{SystemTime, UNIX_EPOCH},
    };

    fn temporary_directory() -> PathBuf {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path = std::env::temp_dir().join(format!(
            "ourwindows-iso-discovery-{}-{nonce}",
            std::process::id()
        ));
        fs::create_dir_all(&path).unwrap();
        path
    }

    #[test]
    fn recognizes_iso_extension_without_case_sensitivity() {
        assert!(is_iso_path(PathBuf::from("Windows.iso").as_path()));
        assert!(is_iso_path(PathBuf::from("Windows.ISO").as_path()));
        assert!(!is_iso_path(PathBuf::from("Windows.iso.txt").as_path()));
        assert!(!is_iso_path(PathBuf::from("Windows").as_path()));
    }

    #[test]
    fn skips_windows_managed_directories() {
        assert!(should_skip_directory(OsStr::new("$RECYCLE.BIN")));
        assert!(should_skip_directory(OsStr::new(
            "System Volume Information"
        )));
        assert!(should_skip_directory(OsStr::new("$Extend")));
        assert!(!should_skip_directory(OsStr::new("Downloads")));
    }

    #[test]
    fn recursively_finds_iso_files_and_reports_metadata() {
        let root_path = temporary_directory();
        let nested = root_path.join("Downloads").join("Images");
        let recycle = root_path.join("$RECYCLE.BIN");
        fs::create_dir_all(&nested).unwrap();
        fs::create_dir_all(&recycle).unwrap();

        fs::write(nested.join("Windows 11.iso"), b"windows image").unwrap();
        fs::write(nested.join("tools.ISO"), b"tools").unwrap();
        fs::write(nested.join("readme.txt"), b"not an image").unwrap();
        fs::write(recycle.join("hidden.iso"), b"recycled image").unwrap();

        let root = ScanRoot {
            path: root_path.clone(),
            kind: DriveKind::Fixed,
        };
        let cancel = AtomicBool::new(false);
        let mut summary = DiscoverySummary::default();
        let mut found = Vec::new();

        scan_root(&root, &cancel, &mut summary, &mut |event| {
            if let DiscoveryEvent::Found(candidate) = event {
                found.push(candidate);
            }
        });

        assert_eq!(summary.iso_found, 2);
        assert_eq!(found.len(), 2);
        assert!(found.iter().any(|item| {
            item.path
                .file_name()
                .is_some_and(|name| name == "Windows 11.iso")
                && item.size_bytes == 13
                && item.drive_kind == DriveKind::Fixed
        }));
        assert!(!found.iter().any(|item| {
            item.path
                .file_name()
                .is_some_and(|name| name == "hidden.iso")
        }));

        fs::remove_dir_all(root_path).unwrap();
    }

    #[test]
    fn cancellation_stops_directory_walk() {
        let root_path = temporary_directory();
        fs::write(root_path.join("Windows.iso"), b"image").unwrap();
        let root = ScanRoot {
            path: root_path.clone(),
            kind: DriveKind::Removable,
        };
        let cancel = AtomicBool::new(true);
        let mut summary = DiscoverySummary::default();
        scan_root(&root, &cancel, &mut summary, &mut |_| {});

        assert!(summary.cancelled);
        assert_eq!(summary.iso_found, 0);
        fs::remove_dir_all(root_path).unwrap();
    }
}
