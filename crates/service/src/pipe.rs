//! Length-prefixed JSON. The server never waits indefinitely for a reader or a heartbeat.
use serde::{Serialize, de::DeserializeOwned};
use std::{
    ffi::OsStr,
    fs::{File, OpenOptions},
    io::{self, Read, Write},
    os::windows::{
        ffi::OsStrExt,
        fs::OpenOptionsExt,
        io::{AsRawHandle, FromRawHandle},
    },
    ptr::null_mut,
    sync::atomic::{AtomicBool, Ordering},
    thread,
    time::{Duration, Instant},
};
use windows_sys::Win32::{
    Foundation::{
        ERROR_NO_DATA, ERROR_PIPE_BUSY, ERROR_PIPE_CONNECTED, ERROR_PIPE_LISTENING, GENERIC_READ,
        INVALID_HANDLE_VALUE, LocalFree,
    },
    Security::{
        Authorization::{ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1},
        SECURITY_ATTRIBUTES,
    },
    Storage::FileSystem::{
        FILE_FLAG_FIRST_PIPE_INSTANCE, FILE_WRITE_DATA, PIPE_ACCESS_DUPLEX, SECURITY_IDENTIFICATION,
    },
    System::Pipes::{
        ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, GetNamedPipeServerProcessId,
        PIPE_NOWAIT, PIPE_REJECT_REMOTE_CLIENTS, PeekNamedPipe,
    },
};

pub struct Pipe(File);

pub fn connect(name: &str) -> io::Result<Pipe> {
    let crate::State::Running(pid) = crate::state()? else {
        return Err(io::Error::other("请先安装并启动 MyDeviceCenter 服务"));
    };
    open(name, pid)
}

pub(crate) fn open(name: &str, expected: u32) -> io::Result<Pipe> {
    let start = Instant::now();
    let file = loop {
        match OpenOptions::new()
            .access_mode(GENERIC_READ | FILE_WRITE_DATA)
            .security_qos_flags(SECURITY_IDENTIFICATION)
            .open(name)
        {
            Ok(f) => break f,
            Err(e)
                if e.raw_os_error() == Some(ERROR_PIPE_BUSY as i32)
                    && start.elapsed() < Duration::from_secs(2) =>
            {
                thread::sleep(Duration::from_millis(30))
            }
            Err(e) => return Err(e),
        }
    };
    let mut pid = 0;
    // SAFETY: file owns a live pipe handle and pid is writable.
    if unsafe { GetNamedPipeServerProcessId(file.as_raw_handle(), &mut pid) } == 0
        || pid != expected
    {
        return Err(io::Error::other("服务进程身份不匹配"));
    }
    Ok(Pipe(file))
}

impl Pipe {
    pub fn create(name: &str) -> io::Result<Self> {
        let wide: Vec<_> = OsStr::new(name).encode_wide().chain([0]).collect();
        // Interactive users may read and write data, without FILE_CREATE_PIPE_INSTANCE.
        let mut descriptor = null_mut();
        // SAFETY: static SDDL, valid output slot. CreateNamedPipe copies the descriptor.
        let handle = unsafe {
            if ConvertStringSecurityDescriptorToSecurityDescriptorW(
                windows_sys::w!("D:P(A;;GA;;;SY)(A;;GA;;;BA)(A;;0x12008b;;;IU)"),
                SDDL_REVISION_1,
                &mut descriptor,
                null_mut(),
            ) == 0
            {
                return Err(io::Error::last_os_error());
            }
            let attrs = SECURITY_ATTRIBUTES {
                nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
                lpSecurityDescriptor: descriptor,
                bInheritHandle: 0,
            };
            let handle = CreateNamedPipeW(
                wide.as_ptr(),
                PIPE_ACCESS_DUPLEX | FILE_FLAG_FIRST_PIPE_INSTANCE,
                PIPE_NOWAIT | PIPE_REJECT_REMOTE_CLIENTS,
                1,
                262148,
                4096,
                0,
                &attrs,
            );
            let error = io::Error::last_os_error();
            LocalFree(descriptor);
            if handle == INVALID_HANDLE_VALUE {
                return Err(error);
            }
            handle
        };
        // SAFETY: ownership of the newly created handle transfers to File.
        Ok(Self(unsafe { File::from_raw_handle(handle) }))
    }

    pub fn listen(
        &mut self,
        running: &AtomicBool,
        mut session: impl FnMut(&mut Self) -> io::Result<()>,
    ) -> io::Result<()> {
        self.listen_with_poll(running, |peer| peer.map_or(Ok(()), &mut session))
    }

    /// Poll service work on the same thread as commands, even with no client connected.
    pub(crate) fn listen_with_poll(
        &mut self,
        running: &AtomicBool,
        mut poll: impl FnMut(Option<&mut Self>) -> io::Result<()>,
    ) -> io::Result<()> {
        let handle = self.0.as_raw_handle();
        while running.load(Ordering::Acquire) {
            poll(None)?;
            // SAFETY: synchronous nonblocking pipe remains open until this method returns.
            if unsafe { ConnectNamedPipe(handle, null_mut()) } != 0 {
                // PIPE_NOWAIT can report success when entering the listening state.
                continue;
            }
            let error = io::Error::last_os_error();
            match error.raw_os_error().map(|e| e as u32) {
                Some(ERROR_PIPE_LISTENING) => {
                    thread::sleep(Duration::from_millis(80));
                    continue;
                }
                Some(ERROR_PIPE_CONNECTED) => {
                    let _ = poll(Some(self));
                }
                Some(ERROR_NO_DATA) => {}
                _ => return Err(error),
            }
            // SAFETY: reset the server instance even for malformed or interrupted sessions.
            unsafe {
                DisconnectNamedPipe(handle);
            }
        }
        Ok(())
    }

    pub fn send(&mut self, value: &impl Serialize) -> io::Result<()> {
        let data = serde_json::to_vec(value)?;
        self.0.write_all(&(data.len() as u32).to_le_bytes())?;
        self.0.write_all(&data)
    }

    pub fn receive<T: DeserializeOwned>(
        &mut self,
        max: usize,
        timeout: Duration,
        active: &AtomicBool,
    ) -> io::Result<T> {
        let deadline = Instant::now() + timeout;
        let mut header = [0; 4];
        self.read(&mut header, deadline, active)?;
        let len = u32::from_le_bytes(header) as usize;
        if len == 0 || len > max {
            return Err(io::Error::other("服务消息长度无效"));
        }
        let mut bytes = vec![0; len];
        self.read(&mut bytes, deadline, active)?;
        Ok(serde_json::from_slice(&bytes)?)
    }

    fn read(&mut self, buf: &mut [u8], deadline: Instant, active: &AtomicBool) -> io::Result<()> {
        loop {
            if !active.load(Ordering::Acquire) || Instant::now() >= deadline {
                return Err(io::ErrorKind::TimedOut.into());
            }
            let mut available = 0;
            // SAFETY: query only the byte count on our live handle, with one reader.
            if unsafe {
                PeekNamedPipe(
                    self.0.as_raw_handle(),
                    null_mut(),
                    0,
                    null_mut(),
                    &mut available,
                    null_mut(),
                )
            } == 0
            {
                return Err(io::Error::last_os_error());
            }
            if available as usize >= buf.len() {
                return self.0.read_exact(buf);
            }
            thread::sleep(Duration::from_millis(15));
        }
    }
}
