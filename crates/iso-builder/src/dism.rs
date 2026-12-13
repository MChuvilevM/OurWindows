use crate::{IsoBuilderError, WindowsImageInfo};

pub(crate) fn parse_dism_image_info(
    output: &str,
) -> Result<Vec<WindowsImageInfo>, IsoBuilderError> {
    let mut images = Vec::new();
    let mut current: Option<WindowsImageInfo> = None;

    for line in output.lines() {
        let Some((raw_key, raw_value)) = line.split_once(':') else {
            continue;
        };
        let key = raw_key.trim();
        let value = raw_value.trim();

        if key.eq_ignore_ascii_case("Index") {
            if let Some(image) = current.take() {
                images.push(image);
            }

            let index = value.parse::<u32>().map_err(|_| {
                IsoBuilderError::ImageInfoParse(format!("неверный индекс: {value}"))
            })?;

            current = Some(WindowsImageInfo {
                index,
                name: String::new(),
                description: None,
                architecture: None,
                version: None,
                size_bytes: None,
                languages: Vec::new(),
            });
            continue;
        }

        let Some(image) = current.as_mut() else {
            continue;
        };

        match key {
            "Name" => image.name = value.to_owned(),
            "Description" => {
                if !value.is_empty() {
                    image.description = Some(value.to_owned());
                }
            }
            "Architecture" => {
                if !value.is_empty() {
                    image.architecture = Some(value.to_owned());
                }
            }
            "Version" => {
                if !value.is_empty() {
                    image.version = Some(value.to_owned());
                }
            }
            "Size" => {
                let numeric = value
                    .split_whitespace()
                    .next()
                    .unwrap_or_default()
                    .replace(',', "");
                image.size_bytes = numeric.parse::<u64>().ok();
            }
            "Languages" => {
                image.languages = value
                    .split(',')
                    .map(|language| language.trim().trim_end_matches("(Default)").trim())
                    .filter(|language| !language.is_empty())
                    .map(str::to_owned)
                    .collect();
            }
            _ => {}
        }
    }

    if let Some(image) = current {
        images.push(image);
    }

    images.retain(|image| !image.name.is_empty());

    if images.is_empty() {
        return Err(IsoBuilderError::ImageInfoParse(
            "DISM не вернул редакции с полем Name".to_owned(),
        ));
    }

    Ok(images)
}

#[cfg(test)]
mod tests {
    use super::parse_dism_image_info;

    const DISM_OUTPUT: &str = r#"
Deployment Image Servicing and Management tool
Version: 10.0.26100.1

Details for image : install.esd

Index : 1
Name : Windows 11 Home
Description : Windows 11 Home
Size : 16,584,476,736 bytes
Architecture : x64
Version : 10.0.26100
Languages : en-US (Default), ru-RU

Index : 2
Name : Windows 11 Pro
Description : Windows 11 Pro
Size : 18,000,000,000 bytes
Architecture : x64
Version : 10.0.26100
Languages : en-US (Default)
"#;

    #[test]
    fn parses_multiple_images_and_metadata() {
        let images = parse_dism_image_info(DISM_OUTPUT).unwrap();

        assert_eq!(images.len(), 2);
        assert_eq!(images[0].index, 1);
        assert_eq!(images[0].name, "Windows 11 Home");
        assert_eq!(images[0].size_bytes, Some(16_584_476_736));
        assert_eq!(images[0].architecture.as_deref(), Some("x64"));
        assert_eq!(images[0].languages, ["en-US", "ru-RU"]);
        assert_eq!(images[1].index, 2);
        assert_eq!(images[1].name, "Windows 11 Pro");
    }

    #[test]
    fn ignores_dism_header_before_first_image() {
        let images = parse_dism_image_info(
            "Deployment Image Servicing and Management tool\nVersion: 10.0\n\nIndex : 7\nName : Windows",
        )
        .unwrap();

        assert_eq!(images.len(), 1);
        assert_eq!(images[0].index, 7);
    }

    #[test]
    fn rejects_output_without_image_entries() {
        assert!(parse_dism_image_info("DISM Version: 10.0").is_err());
    }

    #[test]
    fn rejects_invalid_image_index() {
        let output = "Index : abc\nName : Windows";
        assert!(parse_dism_image_info(output).is_err());
    }
}
