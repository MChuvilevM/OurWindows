#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GpuAdapterSnapshot {
    pub name: String,
    pub is_primary: Option<bool>,
    pub is_attached_to_desktop: Option<bool>,
    pub is_software: Option<bool>,
    pub vendor_id: Option<u32>,
    pub device_id: Option<u32>,
    pub dedicated_video_memory: Option<u64>,
    pub dedicated_system_memory: Option<u64>,
    pub shared_system_memory: Option<u64>,
}

pub fn enumerate_adapters() -> Vec<GpuAdapterSnapshot> {
    platform::enumerate_adapters()
}

pub(crate) fn format_memory(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["Б", "КиБ", "МиБ", "ГиБ", "ТиБ"];
    let mut value = bytes as f64;
    let mut unit = 0;

    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }

    format!("{value:.1} {}", UNITS[unit])
}

fn decode_wide_string(value: &[u16]) -> String {
    let end = value
        .iter()
        .position(|unit| *unit == 0)
        .unwrap_or(value.len());
    String::from_utf16_lossy(&value[..end]).trim().to_owned()
}

fn is_mirroring_driver(state_flags: u32) -> bool {
    const DISPLAY_DEVICE_MIRRORING_DRIVER: u32 = 0x0000_0008;
    state_flags & DISPLAY_DEVICE_MIRRORING_DRIVER != 0
}

#[cfg(windows)]
mod platform {
    use super::{GpuAdapterSnapshot, decode_wide_string, is_mirroring_driver};
    use std::mem::size_of;
    use std::ptr;
    use windows::Win32::Graphics::Dxgi::{
        CreateDXGIFactory1, DXGI_ADAPTER_FLAG_SOFTWARE, IDXGIFactory1,
    };

    const DISPLAY_DEVICE_ATTACHED_TO_DESKTOP: u32 = 0x0000_0001;
    const DISPLAY_DEVICE_PRIMARY_DEVICE: u32 = 0x0000_0004;

    #[derive(Clone)]
    struct DisplayAdapter {
        name: String,
        is_primary: bool,
        is_attached_to_desktop: bool,
    }

    struct DxgiAdapter {
        name: String,
        is_software: bool,
        vendor_id: u32,
        device_id: u32,
        dedicated_video_memory: u64,
        dedicated_system_memory: u64,
        shared_system_memory: u64,
    }

    #[repr(C)]
    #[allow(dead_code)]
    struct DisplayDeviceW {
        cb: u32,
        device_name: [u16; 32],
        device_string: [u16; 128],
        state_flags: u32,
        device_id: [u16; 128],
        device_key: [u16; 128],
    }

    #[link(name = "user32")]
    unsafe extern "system" {
        fn EnumDisplayDevicesW(
            device: *const u16,
            device_number: u32,
            display_device: *mut DisplayDeviceW,
            flags: u32,
        ) -> i32;
    }

    pub fn enumerate_adapters() -> Vec<GpuAdapterSnapshot> {
        let display_adapters = enumerate_display_adapters();
        let dxgi_adapters = enumerate_dxgi_adapters();

        if dxgi_adapters.is_empty() {
            return display_adapters
                .into_iter()
                .map(|adapter| GpuAdapterSnapshot {
                    name: adapter.name,
                    is_primary: Some(adapter.is_primary),
                    is_attached_to_desktop: Some(adapter.is_attached_to_desktop),
                    is_software: None,
                    vendor_id: None,
                    device_id: None,
                    dedicated_video_memory: None,
                    dedicated_system_memory: None,
                    shared_system_memory: None,
                })
                .collect();
        }

        dxgi_adapters
            .into_iter()
            .map(|adapter| {
                let display_adapter = display_adapters
                    .iter()
                    .find(|display| display.name.eq_ignore_ascii_case(&adapter.name));

                GpuAdapterSnapshot {
                    name: adapter.name,
                    is_primary: display_adapter.map(|display| display.is_primary),
                    is_attached_to_desktop: display_adapter
                        .map(|display| display.is_attached_to_desktop),
                    is_software: Some(adapter.is_software),
                    vendor_id: Some(adapter.vendor_id),
                    device_id: Some(adapter.device_id),
                    dedicated_video_memory: Some(adapter.dedicated_video_memory),
                    dedicated_system_memory: Some(adapter.dedicated_system_memory),
                    shared_system_memory: Some(adapter.shared_system_memory),
                }
            })
            .collect()
    }

    fn enumerate_display_adapters() -> Vec<DisplayAdapter> {
        let mut adapters = Vec::new();

        // EnumDisplayDevicesW provides display attachment information that
        // DXGI adapter descriptions do not contain.
        for index in 0..32 {
            let mut device = DisplayDeviceW {
                cb: size_of::<DisplayDeviceW>() as u32,
                device_name: [0; 32],
                device_string: [0; 128],
                state_flags: 0,
                device_id: [0; 128],
                device_key: [0; 128],
            };

            // SAFETY: device points to a correctly sized DISPLAY_DEVICEW
            // structure and remains valid for the duration of the call.
            let found = unsafe { EnumDisplayDevicesW(ptr::null(), index, &mut device, 0) };
            if found == 0 {
                break;
            }

            if is_mirroring_driver(device.state_flags) {
                continue;
            }

            let name = decode_wide_string(&device.device_string);
            if name.is_empty() {
                continue;
            }

            adapters.push(DisplayAdapter {
                name,
                is_primary: device.state_flags & DISPLAY_DEVICE_PRIMARY_DEVICE != 0,
                is_attached_to_desktop: device.state_flags & DISPLAY_DEVICE_ATTACHED_TO_DESKTOP
                    != 0,
            });
        }

        adapters
    }

    fn enumerate_dxgi_adapters() -> Vec<DxgiAdapter> {
        let factory = match unsafe { CreateDXGIFactory1::<IDXGIFactory1>() } {
            Ok(factory) => factory,
            Err(_) => return Vec::new(),
        };
        let mut adapters = Vec::new();

        for index in 0..32 {
            // SAFETY: EnumAdapters1 returns an owned COM interface or an error.
            let adapter = match unsafe { factory.EnumAdapters1(index) } {
                Ok(adapter) => adapter,
                Err(_) => break,
            };

            // SAFETY: GetDesc1 writes a value-type description for this adapter.
            let description = match unsafe { adapter.GetDesc1() } {
                Ok(description) => description,
                Err(_) => continue,
            };

            let name = decode_wide_string(&description.Description);
            if name.is_empty() {
                continue;
            }

            adapters.push(DxgiAdapter {
                name,
                is_software: description.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32 != 0,
                vendor_id: description.VendorId,
                device_id: description.DeviceId,
                dedicated_video_memory: description.DedicatedVideoMemory as u64,
                dedicated_system_memory: description.DedicatedSystemMemory as u64,
                shared_system_memory: description.SharedSystemMemory as u64,
            });
        }

        adapters
    }
}

#[cfg(not(windows))]
mod platform {
    use super::GpuAdapterSnapshot;

    pub fn enumerate_adapters() -> Vec<GpuAdapterSnapshot> {
        Vec::new()
    }
}

#[cfg(test)]
mod tests {
    use super::{decode_wide_string, format_memory, is_mirroring_driver};

    #[test]
    fn decodes_null_terminated_wide_strings() {
        let value = [b'G' as u16, b'P' as u16, b'U' as u16, 0, b'X' as u16];
        assert_eq!(decode_wide_string(&value), "GPU");
    }

    #[test]
    fn decodes_strings_without_a_null_terminator() {
        let value = [b'A' as u16, b'M' as u16, b'D' as u16];
        assert_eq!(decode_wide_string(&value), "AMD");
    }

    #[test]
    fn identifies_mirroring_display_drivers() {
        assert!(is_mirroring_driver(0x0000_0008));
        assert!(!is_mirroring_driver(0x0000_0001));
        assert!(!is_mirroring_driver(0));
    }

    #[test]
    fn formats_zero_memory() {
        assert_eq!(format_memory(0), "0.0 Б");
    }

    #[test]
    fn formats_video_memory_in_gibibytes() {
        assert_eq!(format_memory(4 * 1024 * 1024 * 1024), "4.0 ГиБ");
    }
}
