use std::path::{Component, Path, PathBuf};

use serde::Deserialize;

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(crate) struct UpdatePackageManifest {
    pub schema_version: u32,
    pub packages: Vec<UpdatePackageEntry>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(crate) struct UpdatePackageEntry {
    pub label: String,
    pub path: String,
    pub sha256: String,
}

pub(crate) fn parse_update_manifest(contents: &str) -> Result<UpdatePackageManifest, String> {
    let manifest: UpdatePackageManifest =
        toml::from_str(contents).map_err(|error| format!("ошибка TOML: {error}"))?;

    if manifest.schema_version != 1 {
        return Err(format!(
            "неподдерживаемая версия схемы манифеста: {}",
            manifest.schema_version
        ));
    }
    if manifest.packages.is_empty() {
        return Err("в манифесте не указан ни один пакет".to_owned());
    }
    if manifest.packages.len() > 32 {
        return Err("за один проход разрешено не более 32 пакетов".to_owned());
    }

    let mut seen = std::collections::HashSet::new();
    for package in &manifest.packages {
        let label = package.label.trim();
        if label.is_empty() || label.len() > 128 || label.chars().any(char::is_control) {
            return Err("метка пакета должна содержать от 1 до 128 печатных символов".to_owned());
        }

        validate_relative_package_path(&package.path)?;
        let normalized_path = package.path.replace('/', "\\").to_ascii_lowercase();
        if !seen.insert(normalized_path) {
            return Err(format!("путь пакета указан повторно: {}", package.path));
        }

        if package.sha256.len() != 64
            || !package.sha256.bytes().all(|byte| byte.is_ascii_hexdigit())
        {
            return Err(format!(
                "для {} требуется SHA-256 из 64 шестнадцатеричных символов",
                package.path
            ));
        }
    }

    Ok(manifest)
}

pub(crate) fn validate_relative_package_path(raw_path: &str) -> Result<PathBuf, String> {
    if raw_path.is_empty()
        || raw_path.starts_with('/')
        || raw_path.contains('\\')
        || raw_path.contains(':')
        || raw_path.contains('\0')
    {
        return Err(format!(
            "путь должен быть относительным и использовать разделитель '/': {raw_path}"
        ));
    }

    let path = Path::new(raw_path);
    if path
        .components()
        .any(|component| !matches!(component, Component::Normal(_)))
    {
        return Err(format!("небезопасный относительный путь: {raw_path}"));
    }

    let extension = path
        .extension()
        .and_then(|value| value.to_str())
        .unwrap_or_default();
    if !extension.eq_ignore_ascii_case("cab") && !extension.eq_ignore_ascii_case("msu") {
        return Err(format!(
            "поддерживаются только файлы .cab и .msu: {raw_path}"
        ));
    }

    Ok(path.to_path_buf())
}

#[cfg(test)]
mod tests {
    use super::parse_update_manifest;

    const HASH_A: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    const HASH_B: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";

    fn manifest(entries: &str) -> String {
        format!("schema_version = 1\n{entries}")
    }

    fn package(label: &str, path: &str, hash: &str) -> String {
        format!("\n[[packages]]\nlabel = \"{label}\"\npath = \"{path}\"\nsha256 = \"{hash}\"\n")
    }

    #[test]
    fn accepts_cab_and_msu_in_manifest_order() {
        let contents = manifest(&format!(
            "{}{}",
            package("Servicing stack", "packages/ssu.cab", HASH_A),
            package("Cumulative update", "packages/lcu.msu", HASH_B)
        ));
        let parsed = parse_update_manifest(&contents).unwrap();

        assert_eq!(parsed.packages.len(), 2);
        assert_eq!(parsed.packages[0].label, "Servicing stack");
        assert_eq!(parsed.packages[1].label, "Cumulative update");
    }

    #[test]
    fn rejects_unsupported_schema_and_empty_package_lists() {
        assert!(parse_update_manifest("schema_version = 2\n[[packages]]").is_err());
        assert!(parse_update_manifest("schema_version = 1\n").is_err());
    }

    #[test]
    fn rejects_absolute_and_traversal_paths() {
        for path in [
            "../outside.cab",
            "/root/update.cab",
            "C:/updates/update.cab",
            r"updates\update.cab",
        ] {
            assert!(
                parse_update_manifest(&manifest(&package("Update", path, HASH_A))).is_err(),
                "{path}"
            );
        }
    }

    #[test]
    fn rejects_non_servicing_file_types_and_invalid_hashes() {
        assert!(
            parse_update_manifest(&manifest(&package(
                "Executable",
                "packages/setup.exe",
                HASH_A
            )))
            .is_err()
        );
        assert!(
            parse_update_manifest(&manifest(&package(
                "Missing hash",
                "packages/update.cab",
                "not-a-sha256"
            )))
            .is_err()
        );
    }

    #[test]
    fn rejects_duplicate_paths_case_insensitively() {
        let contents = manifest(&format!(
            "{}{}",
            package("First", "updates/one.cab", HASH_A),
            package("Duplicate", "UPDATES/ONE.CAB", HASH_B)
        ));
        assert!(parse_update_manifest(&contents).is_err());
    }
}
