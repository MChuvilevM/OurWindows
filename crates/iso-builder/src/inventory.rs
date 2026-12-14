use std::collections::BTreeMap;

use crate::{
    ImageInventory, OptionalFeatureInventory, ProvisionedAppxInventory, ServicingPackageInventory,
    WindowsDriverInventory,
};

fn normalize_key(key: &str) -> String {
    key.chars()
        .filter(|character| character.is_ascii_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

fn parse_records(output: &str, start_key: &str) -> Vec<BTreeMap<String, String>> {
    let mut records = Vec::new();
    let mut current: Option<BTreeMap<String, String>> = None;

    for line in output.lines() {
        let Some((raw_key, raw_value)) = line.split_once(':') else {
            continue;
        };
        let key = normalize_key(raw_key);
        let value = raw_value.trim();

        if key == start_key {
            if let Some(record) = current.take() {
                records.push(record);
            }
            current = Some(BTreeMap::new());
        }

        if let Some(record) = current.as_mut()
            && !key.is_empty()
        {
            record.insert(key, value.to_owned());
        }
    }

    if let Some(record) = current {
        records.push(record);
    }

    records
}

fn field(record: &BTreeMap<String, String>, name: &str) -> Option<String> {
    record
        .get(name)
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty())
}

pub(crate) fn parse_provisioned_appx_packages(appx_output: &str) -> Vec<ProvisionedAppxInventory> {
    parse_records(appx_output, "displayname")
        .into_iter()
        .filter_map(|record| {
            let package_name = field(&record, "packagename");
            let display_name = field(&record, "displayname").or_else(|| package_name.clone())?;

            Some(ProvisionedAppxInventory {
                display_name,
                package_name,
                version: field(&record, "version"),
                architecture: field(&record, "architecture"),
                publisher_id: field(&record, "publisherid"),
                resource_id: field(&record, "resourceid"),
            })
        })
        .collect()
}

pub(crate) fn parse_optional_features(feature_output: &str) -> Vec<OptionalFeatureInventory> {
    parse_records(feature_output, "featurename")
        .into_iter()
        .filter_map(|record| {
            Some(OptionalFeatureInventory {
                name: field(&record, "featurename")?,
                state: field(&record, "state"),
            })
        })
        .collect()
}

pub(crate) fn parse_driver_packages(driver_output: &str) -> Vec<WindowsDriverInventory> {
    parse_records(driver_output, "publishedname")
        .into_iter()
        .filter_map(|record| {
            Some(WindowsDriverInventory {
                published_name: field(&record, "publishedname")?,
                original_file_name: field(&record, "originalfilename"),
                inbox: field(&record, "inbox"),
                class_name: field(&record, "classname"),
                provider_name: field(&record, "providername"),
                date: field(&record, "date"),
                version: field(&record, "version"),
            })
        })
        .collect()
}

pub(crate) fn parse_servicing_packages(package_output: &str) -> Vec<ServicingPackageInventory> {
    parse_records(package_output, "packageidentity")
        .into_iter()
        .filter_map(|record| {
            Some(ServicingPackageInventory {
                identity: field(&record, "packageidentity")?,
                state: field(&record, "state"),
                release_type: field(&record, "releasetype"),
                install_time: field(&record, "installtime"),
            })
        })
        .collect()
}

pub(crate) fn parse_image_inventory(
    source_index: u32,
    exported_index: u32,
    image_name: String,
    appx_output: &str,
    feature_output: &str,
    driver_output: &str,
    package_output: &str,
) -> ImageInventory {
    let provisioned_appx_packages = parse_provisioned_appx_packages(appx_output);

    let optional_features = parse_optional_features(feature_output);

    let driver_packages = parse_driver_packages(driver_output);

    let servicing_packages = parse_servicing_packages(package_output);

    ImageInventory {
        source_index,
        exported_index,
        image_name,
        provisioned_appx_packages,
        removed_provisioned_appx_packages: Vec::new(),
        disabled_optional_features: Vec::new(),
        added_driver_packages: Vec::new(),
        added_servicing_packages: Vec::new(),
        optional_features,
        driver_packages,
        servicing_packages,
    }
}

#[cfg(test)]
mod tests {
    use super::{
        parse_driver_packages, parse_image_inventory, parse_optional_features,
        parse_provisioned_appx_packages,
    };

    #[test]
    fn parses_all_inventory_categories() {
        let appx = r#"
Deployment Image Servicing and Management tool
Version: 10.0.26100.1

DisplayName : Microsoft.WindowsCalculator
Version : 11.2409.1.0
Architecture : neutral
ResourceId :
PackageName : Microsoft.WindowsCalculator_11.2409.1.0_neutral__8wekyb3d8bbwe
PublisherId : 8wekyb3d8bbwe

DisplayName : Microsoft.WindowsNotepad
Version : 11.2410.0.0
Architecture : neutral
PackageName : Microsoft.WindowsNotepad_11.2410.0.0_neutral__8wekyb3d8bbwe
PublisherId : 8wekyb3d8bbwe
"#;
        let features = r#"
Feature Name : NetFx3
State : Disabled

Feature Name : Printing-PrintToPDFServices-Features
State : Enabled
"#;
        let drivers = r#"
Published Name : oem0.inf
Original File Name : contoso.inf
Inbox : No
Class Name : Extension
Provider Name : Contoso
Date : 01/01/2025
Version : 1.2.3.4

Published Name : basicdisplay.inf
Original File Name : basicdisplay.inf
Inbox : Yes
Class Name : Display
Provider Name : Microsoft
Date : 06/21/2006
Version : 10.0.26100.1
"#;
        let packages = r#"
Package Identity : Microsoft-Windows-NetFx3-OC-Package~31bf3856ad364e35~amd64~~10.0.26100.1
State : Installed
Release Type : Feature Pack
Install Time : 12/01/2026 10:00 AM

Package Identity : Microsoft-Windows-LanguageFeatures-Basic-en-us-Package~31bf3856ad364e35~amd64~~10.0.26100.1
State : Staged
Release Type : Language Pack
"#;

        let inventory = parse_image_inventory(
            5,
            1,
            "Windows 11 Pro".to_owned(),
            appx,
            features,
            drivers,
            packages,
        );

        assert_eq!(inventory.source_index, 5);
        assert_eq!(inventory.exported_index, 1);
        assert_eq!(inventory.image_name, "Windows 11 Pro");
        assert_eq!(inventory.provisioned_appx_packages.len(), 2);
        assert_eq!(
            inventory.provisioned_appx_packages[0].display_name,
            "Microsoft.WindowsCalculator"
        );
        assert_eq!(
            inventory.provisioned_appx_packages[0]
                .architecture
                .as_deref(),
            Some("neutral")
        );
        assert_eq!(inventory.optional_features.len(), 2);
        assert_eq!(inventory.optional_features[0].name, "NetFx3");
        assert_eq!(
            inventory.optional_features[0].state.as_deref(),
            Some("Disabled")
        );
        assert_eq!(inventory.driver_packages.len(), 2);
        assert_eq!(inventory.driver_packages[0].published_name, "oem0.inf");
        assert_eq!(inventory.driver_packages[0].inbox.as_deref(), Some("No"));
        assert_eq!(inventory.servicing_packages.len(), 2);
        assert_eq!(
            inventory.servicing_packages[1].state.as_deref(),
            Some("Staged")
        );
    }

    #[test]
    fn parses_driver_package_details() {
        let output = "Published Name : oem12.inf\nOriginal File Name : network.inf\nInbox : No\nClass Name : Net\nProvider Name : Example\nDate : 01/01/2026\nVersion : 1.2.3.4";
        let drivers = parse_driver_packages(output);

        assert_eq!(drivers.len(), 1);
        assert_eq!(drivers[0].published_name, "oem12.inf");
        assert_eq!(
            drivers[0].original_file_name.as_deref(),
            Some("network.inf")
        );
        assert_eq!(drivers[0].inbox.as_deref(), Some("No"));
        assert_eq!(drivers[0].provider_name.as_deref(), Some("Example"));
    }

    #[test]
    fn parses_optional_feature_states_for_servicing() {
        let output =
            "Feature Name : TelnetClient\nState : Enabled\n\nFeature Name : TFTP\nState : Disabled";
        let features = parse_optional_features(output);

        assert_eq!(features.len(), 2);
        assert_eq!(features[0].name, "TelnetClient");
        assert_eq!(features[0].state.as_deref(), Some("Enabled"));
        assert_eq!(features[1].name, "TFTP");
        assert_eq!(features[1].state.as_deref(), Some("Disabled"));
    }

    #[test]
    fn parses_full_provisioned_appx_package_names() {
        let output = "DisplayName : Microsoft.BingNews\nPackageName : Microsoft.BingNews_4.1.0.0_neutral__8wekyb3d8bbwe\nVersion : 4.1.0.0";
        let packages = parse_provisioned_appx_packages(output);

        assert_eq!(packages.len(), 1);
        assert_eq!(packages[0].display_name, "Microsoft.BingNews");
        assert_eq!(
            packages[0].package_name.as_deref(),
            Some("Microsoft.BingNews_4.1.0.0_neutral__8wekyb3d8bbwe")
        );
    }

    #[test]
    fn empty_inventory_sections_are_valid() {
        let inventory = parse_image_inventory(1, 1, "Windows".to_owned(), "", "", "", "");

        assert!(inventory.provisioned_appx_packages.is_empty());
        assert!(inventory.optional_features.is_empty());
        assert!(inventory.driver_packages.is_empty());
        assert!(inventory.servicing_packages.is_empty());
    }

    #[test]
    fn parser_ignores_dism_header_before_first_record() {
        let features = "Deployment Image Servicing and Management tool\nVersion: 10.0.1\n\nFeature Name : TFTP\nState : Disabled";

        let inventory = parse_image_inventory(1, 1, "Windows".to_owned(), "", features, "", "");

        assert_eq!(inventory.optional_features.len(), 1);
        assert_eq!(inventory.optional_features[0].name, "TFTP");
    }
}
