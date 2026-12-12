//! Windows PnP identity pairing and a scoped WinUSB control endpoint.
//! No driver installation, normal keyboard HID writes or service access.
use super::{
    Binding, Model, ROM, invalid,
    protocol::{Dfu, Memory},
};
use std::{
    fs::{File, OpenOptions},
    io,
    marker::PhantomData,
    os::windows::{fs::OpenOptionsExt, io::AsRawHandle},
    ptr::{null, null_mut},
};
use windows_sys::Win32::{
    Devices::{DeviceAndDriverInstallation::*, Properties::*, Usb::*},
    Foundation::DEVPROPKEY,
    Storage::FileSystem::FILE_FLAG_OVERLAPPED,
};

fn cm(code: CONFIGRET) -> io::Result<()> {
    if code == CR_SUCCESS {
        Ok(())
    } else {
        Err(io::Error::other(format!(
            "Windows USB 设备信息不可用（{code:#X}），请重新检测"
        )))
    }
}

fn instances() -> io::Result<Vec<(String, String)>> {
    let mut size = 0;
    let flag = CM_GET_DEVICE_INTERFACE_LIST_PRESENT;
    // SAFETY: the list is in UTF-16 units, and the second API enforces the
    // original buffer size even if the set of devices has changed.
    unsafe {
        cm(CM_Get_Device_Interface_List_SizeW(
            &mut size,
            &GUID_DEVINTERFACE_USB_DEVICE,
            null(),
            flag,
        ))?
    };
    if !(1..=1024 * 1024).contains(&size) {
        return Err(invalid("USB 接口列表长度异常"));
    }
    let mut list = vec![0u16; size as usize];
    unsafe {
        cm(CM_Get_Device_Interface_ListW(
            &GUID_DEVINTERFACE_USB_DEVICE,
            null(),
            list.as_mut_ptr(),
            size,
            flag,
        ))?
    };
    let mut result = Vec::new();
    for path in list.split(|&c| c == 0).take_while(|s| !s.is_empty()) {
        let mut id = [0u16; 512];
        let mut kind = 0;
        let mut len = size_of_val(&id) as u32;
        // SAFETY: path points into the multi-string, followed by its NUL.
        // id is writable for len bytes, its size is passed in bytes.
        unsafe {
            cm(CM_Get_Device_Interface_PropertyW(
                path.as_ptr(),
                &DEVPKEY_Device_InstanceId,
                &mut kind,
                id.as_mut_ptr().cast(),
                &mut len,
                0,
            ))?;
        }
        if kind != DEVPROP_TYPE_STRING {
            return Err(invalid("USB 设备实例信息异常"));
        }
        let end = id
            .iter()
            .position(|&ch| ch == 0)
            .ok_or_else(|| invalid("USB 设备实例过长"))?;
        let id = String::from_utf16_lossy(&id[..end]).to_ascii_uppercase();
        let path = String::from_utf16(path).map_err(|_| invalid("USB 接口路径异常"))?;
        result.push((id, path));
    }
    Ok(result)
}

fn property(id: &str, key: &DEVPROPKEY) -> io::Result<String> {
    let instance: Vec<u16> = id.encode_utf16().chain([0]).collect();
    let mut dev = 0;
    let mut kind = 0;
    let mut buf = [0u16; 4096];
    let mut len = size_of_val(&buf) as u32;
    // SAFETY: instance is NUL terminated. All output pointers are valid for
    // their respective types and the supplied byte count.
    unsafe {
        cm(CM_Locate_DevNodeW(
            &mut dev,
            instance.as_ptr(),
            CM_LOCATE_DEVNODE_NORMAL,
        ))?;
        cm(CM_Get_DevNode_PropertyW(
            dev,
            key,
            &mut kind,
            buf.as_mut_ptr().cast(),
            &mut len,
            0,
        ))?;
    }
    if !matches!(kind, DEVPROP_TYPE_STRING | DEVPROP_TYPE_STRING_LIST) {
        return Err(invalid("USB 设备属性类型异常"));
    }
    let end = buf
        .iter()
        .position(|&c| c == 0)
        .filter(|&n| n > 0)
        .ok_or_else(|| invalid("USB 设备属性缺失"))?;
    String::from_utf16(&buf[..end]).map_err(|_| invalid("USB 设备属性无效"))
}

fn matching(
    devices: &[(String, String)],
    ids: (u16, u16),
) -> impl Iterator<Item = &(String, String)> {
    let prefix = format!("USB\\VID_{:04X}&PID_{:04X}\\", ids.0, ids.1);
    devices
        .iter()
        .filter(move |(id, _)| id.starts_with(&prefix))
}

fn unique<'a>(
    mut found: impl Iterator<Item = &'a (String, String)>,
    missing: &'static str,
) -> io::Result<&'a (String, String)> {
    let device = found.next().ok_or_else(|| invalid(missing))?;
    if found.next().is_some() {
        return Err(invalid("匹配到多个 USB 设备，请只连接一台目标键盘"));
    }
    Ok(device)
}

fn check_revision(id: &str, model: Model) -> io::Result<()> {
    if let Some(product) = model.product {
        let hardware = property(id, &DEVPKEY_Device_HardwareIds)?;
        if !hardware.to_ascii_uppercase().ends_with("&REV_0001")
            || property(id, &DEVPKEY_Device_BusReportedDeviceDesc)? != product
        {
            return Err(invalid("无法确认 GMMK Pro Rev1 的版本或布局"));
        }
    }
    Ok(())
}

fn has_keyboard(devices: &[(String, String)]) -> bool {
    super::models().any(|model| {
        matching(devices, model.ids()).any(|(id, _)| check_revision(id, model).is_ok())
    })
}

/// Read-only presence check for supported keyboards in normal USB mode.
/// The shared STM32 bootloader ID alone cannot identify a keyboard.
pub fn keyboard_connected() -> bool {
    instances().is_ok_and(|devices| has_keyboard(&devices))
}

pub(super) fn keyboard_port(model: Model) -> io::Result<String> {
    let devices = instances()?;
    if matching(&devices, ROM).next().is_some() {
        return Err(invalid(
            "请先退出 DFU 并断开其他 DFU 设备，使用键盘正常有线模式识别",
        ));
    }
    let (id, _) = unique(
        matching(&devices, model.ids()),
        "未找到与固件 USB 标识一致的键盘，请检查型号、布局和有线模式",
    )?;
    check_revision(id, model)?;
    property(id, &DEVPKEY_Device_LocationPaths)
}

pub(super) fn rom_path(binding: &Binding) -> io::Result<String> {
    let devices = instances()?;
    if matching(&devices, binding.model.ids()).next().is_some() {
        return Err(invalid("目标键盘仍在正常模式，请按厂商说明进入 DFU"));
    }
    let (id, path) = unique(
        matching(&devices, ROM),
        "未找到 STM32 DFU 设备，请检查连接和 WinUSB 驱动",
    )?;
    if property(id, &DEVPKEY_Device_LocationPaths)? != binding.port {
        return Err(invalid("DFU 设备与原键盘所在的 USB 端口不同"));
    }
    Ok(path.clone())
}

pub(super) fn open(path: &str) -> io::Result<File> {
    OpenOptions::new()
        .read(true)
        .write(true)
        .custom_flags(FILE_FLAG_OVERLAPPED)
        .open(path)
        .map_err(|e| {
            io::Error::other(format!(
                "无法打开 DFU 接口，请检查 WinUSB 驱动并退出其他刷写程序。{e}"
            ))
        })
}

pub(super) struct Device<'a> {
    handle: WINUSB_INTERFACE_HANDLE,
    _file: PhantomData<&'a File>,
}

impl Drop for Device<'_> {
    fn drop(&mut self) {
        // SAFETY: one Free for each successful Initialize, before file close.
        unsafe {
            WinUsb_Free(self.handle);
        }
    }
}

impl<'a> Device<'a> {
    pub fn new(file: &'a File) -> io::Result<Self> {
        let mut handle = null_mut();
        // SAFETY: this object cannot outlive the overlapped file.
        if unsafe { WinUsb_Initialize(file.as_raw_handle(), &mut handle) } == 0 {
            return Err(io::Error::other(format!(
                "需要可用的 WinUSB 驱动。{}",
                io::Error::last_os_error()
            )));
        }
        Ok(Self {
            handle,
            _file: PhantomData,
        })
    }

    fn descriptor(&self, kind: u8, index: u8, language: u16) -> io::Result<Vec<u8>> {
        let mut buf = vec![
            0;
            match kind {
                1 => 18,
                3 => 255,
                _ => 1024,
            }
        ];
        let mut count = 0;
        // SAFETY: synchronous request on an initialized handle with an
        // exclusive buffer valid for the declared length.
        if unsafe {
            WinUsb_GetDescriptor(
                self.handle,
                kind,
                index,
                language,
                buf.as_mut_ptr(),
                buf.len() as u32,
                &mut count,
            )
        } == 0
        {
            return Err(io::Error::last_os_error());
        }
        buf.truncate(count as usize);
        Ok(buf)
    }

    pub fn inspect(&mut self) -> io::Result<Memory> {
        let desc = self.descriptor(1, 0, 0)?;
        if desc.len() != 18 || desc[8..12] != [0x83, 4, 0x11, 0xdf] {
            return Err(invalid("设备不属于 STM32 DFU"));
        }
        let mut alt = 255;
        let mut interface = USB_INTERFACE_DESCRIPTOR::default();
        // SAFETY: both outputs have the exact WinUSB API types.
        unsafe {
            if WinUsb_GetCurrentAlternateSetting(self.handle, &mut alt) == 0
                || WinUsb_QueryInterfaceSettings(self.handle, 0, &mut interface) == 0
            {
                return Err(io::Error::last_os_error());
            }
        }
        if alt != 0
            || interface.bInterfaceNumber != 0
            || interface.bAlternateSetting != 0
            || interface.bInterfaceClass != 0xfe
            || interface.bInterfaceSubClass != 1
            || interface.bInterfaceProtocol != 2
            || interface.iInterface == 0
        {
            return Err(invalid("请重新进入 STM32 DFU 内部闪存模式"));
        }
        let chunk = transfer_size(&self.descriptor(2, 0, 0)?)?;
        let raw = self.descriptor(3, interface.iInterface, 0x0409)?;
        if raw.len() < 4
            || raw[0] as usize != raw.len()
            || raw[1] != 3
            || !raw.len().is_multiple_of(2)
        {
            return Err(invalid("DFU 闪存描述符异常"));
        }
        let text: Vec<u16> = raw[2..]
            .as_chunks::<2>()
            .0
            .iter()
            .copied()
            .map(u16::from_le_bytes)
            .collect();
        let memory = Memory::parse(&String::from_utf16_lossy(&text), chunk)?;
        self.idle()?;
        Ok(memory)
    }

    fn control(
        &mut self,
        direction: u8,
        request: u8,
        value: u16,
        buf: &mut [u8],
    ) -> io::Result<()> {
        let mut done = 0;
        let packet = WINUSB_SETUP_PACKET {
            RequestType: direction,
            Request: request,
            Value: value,
            Index: 0,
            Length: u16::try_from(buf.len()).map_err(|_| invalid("DFU 传输过长"))?,
        };
        let data = if buf.is_empty() {
            null_mut()
        } else {
            buf.as_mut_ptr()
        };
        // SAFETY: no OVERLAPPED pointer is passed, so the transfer completes
        // synchronously and the byte slice is live for the entire call.
        if unsafe {
            WinUsb_ControlTransfer(
                self.handle,
                packet,
                data,
                buf.len() as u32,
                &mut done,
                null(),
            )
        } == 0
        {
            return Err(io::Error::last_os_error());
        }
        if done as usize != buf.len() {
            return Err(invalid("DFU 传输未完成"));
        }
        Ok(())
    }
}

impl Dfu for Device<'_> {
    fn input(&mut self, request: u8, value: u16, buf: &mut [u8]) -> io::Result<()> {
        self.control(0xa1, request, value, buf)
    }
    fn output(&mut self, request: u8, value: u16, data: &[u8]) -> io::Result<()> {
        self.control(0x21, request, value, &mut data.to_vec())
    }
}

pub(super) fn transfer_size(mut config: &[u8]) -> io::Result<usize> {
    let bad = || invalid("DFU 功能描述符缺失或不支持读写");
    if config.len() < 9
        || config[..2] != [9, 2]
        || config[4] != 1
        || u16::from_le_bytes([config[2], config[3]]) as usize != config.len()
    {
        return Err(bad());
    }
    let mut size = None;
    while !config.is_empty() {
        let n = config[0] as usize;
        if n < 2 || n > config.len() {
            return Err(bad());
        }
        if config[1] == 0x21 {
            if n != 9 || size.is_some() || config[2] & 3 != 3 || config[7..9] != [0x1a, 1] {
                return Err(bad());
            }
            size = Some(u16::from_le_bytes([config[5], config[6]]) as usize);
        }
        config = &config[n..];
    }
    size.ok_or_else(bad)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_supported_application_devices_offer_keyboard_firmware() {
        assert!(!has_keyboard(&[]));
        let mut devices = [
            r"USB\VID_046A&PID_01BC\1",
            r"USB\VID_046D&PID_C35B\2",
            r"USB\VID_0483&PID_DF11\3",
            r"USB\VID_3434&PID_0106&MI_00\4",
        ]
        .map(|id| (id.to_owned(), String::new()));
        assert!(!has_keyboard(&devices));
        devices[3].0 = r"USB\VID_3434&PID_0106\4".into();
        assert!(has_keyboard(&devices));
    }

    #[test]
    fn only_whole_usb_devices_match_and_duplicates_are_rejected() {
        let mut ids = vec![
            (
                r"USB\VID_0483&PID_DF11&MI_00\1".to_owned(),
                "interface".to_owned(),
            ),
            (r"USB\VID_0483&PID_DF11\2".to_owned(), "rom".to_owned()),
        ];
        assert_eq!(unique(matching(&ids, ROM), "test").unwrap().1, "rom");
        ids.push((r"USB\VID_0483&PID_DF11\3".to_owned(), "other".to_owned()));
        assert!(unique(matching(&ids, ROM), "test").is_err());
    }

    #[test]
    #[ignore = "read-only PnP enumeration in an interactive Windows session"]
    fn enumerate_usb_ports() {
        let mut ports = 0;
        for (id, _) in instances().unwrap() {
            if id.starts_with("USB\\VID_") && !id.contains("&MI_") {
                property(&id, &DEVPKEY_Device_LocationPaths).unwrap();
                ports += 1;
            }
        }
        println!("{ports} USB location paths");
    }
}
