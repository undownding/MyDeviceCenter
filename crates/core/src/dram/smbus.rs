//! A controller exposes SMBus primitives, never device-specific register commands.
use libloading::Library;
use sha2::{Digest, Sha256};
use std::{ffi::c_void, io, path::Path};

const DLL_SHA: &str = "d71f62627d66983bb9f5b1c269f27bcd8c1b8a46e794377a6330f84c198f4443";
const DLL: &str = r"C:\Program Files\PawnIO\PawnIOLib.dll";
type Handle = *mut c_void;
type Open = unsafe extern "system" fn(*mut Handle) -> i32;
type Load = unsafe extern "system" fn(Handle, *const u8, usize) -> i32;
type Execute = unsafe extern "system" fn(
    Handle,
    *const i8,
    *const u64,
    usize,
    *mut u64,
    usize,
    *mut usize,
) -> i32;
type Close = unsafe extern "system" fn(Handle) -> i32;

struct I801 {
    handle: Handle,
    execute: Execute,
    close: Close,
    _library: Library,
}

fn checked(path: &Path, expected: &str) -> io::Result<Vec<u8>> {
    let bytes = std::fs::read(path)?;
    if format!("{:x}", Sha256::digest(&bytes)) != expected {
        return Err(io::Error::other("PawnIO 组件版本或校验值不匹配"));
    }
    Ok(bytes)
}

fn status(hr: i32) -> io::Result<()> {
    // PawnIO reports an unacknowledged slave as HRESULT_FROM_WIN32(433).
    // Preserve this specific error so address allocation never mistakes a
    // timeout, access denial or arbitrary transfer failure for a free address.
    if hr as u32 == 0x800701b1 {
        return Err(io::Error::from_raw_os_error(433));
    }
    if hr < 0 {
        Err(io::Error::other(format!("PawnIO 0x{hr:08X}")))
    } else {
        Ok(())
    }
}

fn module_digest(name: &str) -> io::Result<&'static str> {
    #[derive(serde::Deserialize)]
    struct Module<'a> {
        name: &'a str,
        sha256: &'a str,
    }
    #[derive(serde::Deserialize)]
    struct Manifest<'a> {
        #[serde(borrow)]
        modules: Vec<Module<'a>>,
    }
    let manifest: Manifest = serde_json::from_str(crate::LHM_MANIFEST)?;
    manifest
        .modules
        .into_iter()
        .find(|m| m.name == name)
        .map(|m| m.sha256)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "Unknown PawnIO module"))
}

impl I801 {
    fn open(module: &Path, controller: &Controller) -> io::Result<Self> {
        let blob = checked(module, module_digest(controller.module)?)
            .map_err(|e| io::Error::other(format!("{}: {e}", controller.module)))?;
        checked(Path::new(DLL), DLL_SHA)
            .map_err(|e| io::Error::other(format!("PawnIOLib.dll: {e}")))?;
        // SAFETY: pinned x64 PawnIOLib 2.2.0, signatures from PawnIOLib.h.
        // Keep the DLL alive until the executor handle is closed.
        unsafe {
            let library = Library::new(DLL).map_err(io::Error::other)?;
            let open = *library
                .get::<Open>(b"pawnio_open")
                .map_err(io::Error::other)?;
            let load = *library
                .get::<Load>(b"pawnio_load")
                .map_err(io::Error::other)?;
            let close = *library
                .get::<Close>(b"pawnio_close")
                .map_err(io::Error::other)?;
            let execute = *library
                .get::<Execute>(b"pawnio_execute")
                .map_err(io::Error::other)?;
            let mut handle = std::ptr::null_mut();
            status(open(&mut handle)).map_err(|e| io::Error::other(format!("pawnio_open: {e}")))?;
            let bus = Self {
                handle,
                execute,
                close,
                _library: library,
            };
            status(load(handle, blob.as_ptr(), blob.len()))
                .map_err(|e| io::Error::other(format!("pawnio_load: {e}")))?;
            Ok(bus)
        }
    }

    fn pci_id(&self) -> io::Result<u32> {
        let mut out = [0u64; 3];
        let mut count = 0;
        // SAFETY: ioctl_identity takes no input and returns three 64-bit cells.
        let hr = unsafe {
            (self.execute)(
                self.handle,
                c"ioctl_identity".as_ptr(),
                std::ptr::null(),
                0,
                out.as_mut_ptr(),
                out.len(),
                &mut count,
            )
        };
        status(hr).map_err(|e| io::Error::other(format!("ioctl_identity: {e}")))?;
        if count != out.len() {
            return Err(io::Error::other(format!(
                "ioctl_identity 返回 {count} 项，预期 3 项"
            )));
        }
        Ok(out[2] as u32)
    }

    fn transfer(&self, addr: u8, read: bool, cmd: u8, protocol: u8, value: u16) -> io::Result<u8> {
        let input = [
            addr as u64,
            read as u64,
            cmd as u64,
            protocol as u64,
            value as u64,
        ];
        let mut out = 0;
        let mut count = 0;
        // SAFETY: byte reads return one cell. Word and byte writes have no output.
        let hr = unsafe {
            (self.execute)(
                self.handle,
                c"ioctl_smbus_xfer".as_ptr(),
                input.as_ptr(),
                if read { 4 } else { 5 },
                &mut out,
                usize::from(read),
                &mut count,
            )
        };
        status(hr)?;
        if read && (count != 1 || out > 255) {
            return Err(io::Error::other("SMBus 返回数据不完整"));
        }
        Ok(out as u8)
    }
}
impl Drop for I801 {
    fn drop(&mut self) {
        // SAFETY: this is the sole owner of a successfully opened executor.
        unsafe {
            (self.close)(self.handle);
        }
    }
}

pub(super) trait Smbus {
    fn read_byte(&self, addr: u8, cmd: u8) -> io::Result<u8>;
    fn write_word(&self, addr: u8, cmd: u8, value: u16) -> io::Result<()>;
    fn write_byte(&self, addr: u8, cmd: u8, value: u8) -> io::Result<()>;
}

impl Smbus for I801 {
    fn read_byte(&self, addr: u8, cmd: u8) -> io::Result<u8> {
        self.transfer(addr, true, cmd, 2, 0)
    }
    fn write_word(&self, addr: u8, cmd: u8, value: u16) -> io::Result<()> {
        self.transfer(addr, false, cmd, 3, value).map(|_| ())
    }
    fn write_byte(&self, addr: u8, cmd: u8, value: u8) -> io::Result<()> {
        self.transfer(addr, false, cmd, 2, value.into()).map(|_| ())
    }
}

type OpenController = fn(&Path, &Controller) -> io::Result<(u32, Box<dyn Smbus>)>;
pub(super) struct Controller {
    pub name: &'static str,
    pub module: &'static str,
    pub open: OpenController,
}

pub(super) const I801_CONTROLLER: Controller = Controller {
    name: "I801",
    module: "SmbusI801.bin",
    open: |path, controller| {
        let bus = I801::open(path, controller)?;
        Ok((bus.pci_id()?, Box::new(bus)))
    },
};

#[test]
fn vendored_module_matches_the_embedded_manifest() {
    let name = I801_CONTROLLER.module;
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../vendor/LibreHardwareMonitor/modules")
        .join(name);
    checked(&path, module_digest(name).unwrap()).unwrap();
    assert!(module_digest("unknown.bin").is_err());
}
