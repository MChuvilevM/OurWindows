#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GpuAdapterSnapshot {
    pub name: String,
    pub is_primary: bool,
    pub is_attached_to_desktop: bool,
}

pub fn enumerate_adapters() -> Vec<GpuAdapterSnapshot> {
    platform::enumerate_adapters()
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

    const DISPLAY_DEVICE_ATTACHED_TO_DESKTOP: u32 = 0x0000_0001;
    const DISPLAY_DEVICE_PRIMARY_DEVICE: u32 = 0x0000_0004;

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
        let mut adapters = Vec::new();

        // EnumDisplayDevicesW enumerates display adapters without changing
        // display settings or requiring elevated privileges.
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

            adapters.push(GpuAdapterSnapshot {
                name,
                is_primary: device.state_flags & DISPLAY_DEVICE_PRIMARY_DEVICE != 0,
                is_attached_to_desktop: device.state_flags & DISPLAY_DEVICE_ATTACHED_TO_DESKTOP
                    != 0,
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
    use super::{decode_wide_string, is_mirroring_driver};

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
}
