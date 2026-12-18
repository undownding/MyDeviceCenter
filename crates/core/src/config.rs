//! Hardened machine-level service configuration storage under `%ProgramData%\MyDeviceCenter`.
use serde::Serialize;
use std::{
    ffi::{OsStr, OsString},
    fs,
    io::{self, Write},
    os::windows::ffi::{OsStrExt, OsStringExt},
    path::{Path, PathBuf},
    ptr::null_mut,
};
use windows_sys::Win32::{
    Foundation::{
        ERROR_ALREADY_EXISTS, ERROR_FILE_NOT_FOUND, ERROR_PATH_NOT_FOUND, ERROR_SUCCESS, LocalFree,
        S_OK,
    },
    Security::{
        ACCESS_ALLOWED_ACE, ACL, ACL_SIZE_INFORMATION, AclSizeInformation,
        Authorization::{
            ConvertStringSecurityDescriptorToSecurityDescriptorW, ConvertStringSidToSidW,
            GetNamedSecurityInfoW, SDDL_REVISION_1, SE_FILE_OBJECT, SetNamedSecurityInfoW,
        },
        Cryptography::{BCRYPT_USE_SYSTEM_PREFERRED_RNG, BCryptGenRandom},
        DACL_SECURITY_INFORMATION, EqualSid, GetAce, GetAclInformation,
        GetSecurityDescriptorControl, GetSecurityDescriptorDacl, GetSecurityDescriptorOwner,
        INHERIT_ONLY_ACE, IsWellKnownSid, OWNER_SECURITY_INFORMATION,
        PROTECTED_DACL_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, PSID, SE_DACL_PROTECTED,
        SECURITY_ATTRIBUTES, WinBuiltinAdministratorsSid, WinLocalSystemSid,
    },
    Storage::FileSystem::{
        CreateDirectoryW, DELETE, FILE_APPEND_DATA, FILE_ATTRIBUTE_REPARSE_POINT,
        FILE_DELETE_CHILD, FILE_WRITE_ATTRIBUTES, FILE_WRITE_DATA, FILE_WRITE_EA,
        GetFileAttributesW, INVALID_FILE_ATTRIBUTES, WRITE_DAC, WRITE_OWNER,
    },
    System::Com::CoTaskMemFree,
    UI::Shell::{FOLDERID_ProgramData, SHGetKnownFolderPath},
};

/// Whitelisted service-owned JSON configuration files stored in the machine config directory.
pub const SERVICE_CONFIG_FILES: &[&str] = &[
    "fans.json",
    "lighting.json",
    "cherry-keyboard.json",
    "logitech-keyboard.json",
];

// Same protected non-inherited DACL as installer/prepare.ps1:
// SYSTEM & Administrators: Full Control; Users: Read & Traverse (RX) only.
const DIR_SDDL: *const u16 =
    windows_sys::w!("O:BAG:BAD:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;OICI;0x1200a9;;;BU)");
const FILE_SDDL: *const u16 =
    windows_sys::w!("O:BAG:BAD:P(A;;FA;;;SY)(A;;FA;;;BA)(A;;0x1200a9;;;BU)");
const TRUSTED_INSTALLER_SID: *const u16 =
    windows_sys::w!("S-1-5-80-956008885-3418522649-1831038044-1853292631-2271478464");

const GENERIC_WRITE: u32 = 0x4000_0000;
const GENERIC_ALL: u32 = 0x1000_0000;
const UNSAFE_RIGHTS: u32 = DELETE
    | WRITE_DAC
    | WRITE_OWNER
    | GENERIC_WRITE
    | GENERIC_ALL
    | FILE_WRITE_DATA
    | FILE_APPEND_DATA
    | FILE_WRITE_EA
    | FILE_WRITE_ATTRIBUTES
    | FILE_DELETE_CHILD;

fn wide_nul(path: &Path) -> Vec<u16> {
    OsStr::new(path).encode_wide().chain([0]).collect()
}

/// Resolve `%ProgramData%` via the authoritative Windows Known Folder API.
pub fn program_data_dir() -> Option<PathBuf> {
    let mut raw = null_mut();
    // SAFETY: FOLDERID_ProgramData is a static GUID and raw receives a CoTaskMem-allocated UTF-16 string.
    let hr = unsafe { SHGetKnownFolderPath(&FOLDERID_ProgramData, 0, null_mut(), &mut raw) };
    if hr != S_OK || raw.is_null() {
        return None;
    }
    // SAFETY: SHGetKnownFolderPath guarantees a NUL-terminated UTF-16 string on S_OK.
    let path = unsafe {
        let mut len = 0usize;
        while *raw.add(len) != 0 {
            len += 1;
        }
        let slice = std::slice::from_raw_parts(raw, len);
        let dir = PathBuf::from(OsString::from_wide(slice));
        CoTaskMemFree(raw.cast());
        dir
    };
    (!path.as_os_str().is_empty()).then_some(path)
}

/// Machine-wide service configuration directory: `<ProgramData>\MyDeviceCenter`.
pub fn service_config_dir() -> Option<PathBuf> {
    Some(program_data_dir()?.join("MyDeviceCenter"))
}

/// Resolve a specific service configuration file under `<ProgramData>\MyDeviceCenter`.
pub fn service_config_file(name: &str) -> Option<PathBuf> {
    Some(service_config_dir()?.join(name))
}

/// Reject symlinks, junctions, and any other NTFS reparse point.
pub fn reject_reparse_point(path: &Path) -> io::Result<()> {
    let wide = wide_nul(path);
    // SAFETY: wide is NUL-terminated UTF-16.
    let attrs = unsafe { GetFileAttributesW(wide.as_ptr()) };
    if attrs == INVALID_FILE_ATTRIBUTES {
        let err = io::Error::last_os_error();
        return match err.raw_os_error().map(|e| e as u32) {
            Some(ERROR_FILE_NOT_FOUND | ERROR_PATH_NOT_FOUND) => Ok(()),
            _ => Err(err),
        };
    }
    if attrs & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!("拒绝访问重解析点路径: {}", path.display()),
        ));
    }
    Ok(())
}

fn is_trusted_sid(sid: PSID) -> bool {
    if sid.is_null() {
        return false;
    }
    // SAFETY: sid is a valid Windows SID returned from GetNamedSecurityInfoW or an ACE.
    unsafe {
        if IsWellKnownSid(sid, WinLocalSystemSid) != 0
            || IsWellKnownSid(sid, WinBuiltinAdministratorsSid) != 0
        {
            return true;
        }
        let mut ti = null_mut();
        if ConvertStringSidToSidW(TRUSTED_INSTALLER_SID, &mut ti) == 0 {
            return false;
        }
        let matched = EqualSid(sid, ti) != 0;
        LocalFree(ti);
        matched
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AclAudit {
    pub trusted_owner: bool,
    pub safe_dacl: bool,
    pub protected_dacl: bool,
}

impl AclAudit {
    pub fn is_hardened(self) -> bool {
        self.trusted_owner && self.safe_dacl && self.protected_dacl
    }
}

/// Inspect the owner, DACL inheritance protection flag (`SE_DACL_PROTECTED`), and effective DACL
/// of an existing filesystem object.
pub fn audit_path_acl(path: &Path) -> io::Result<AclAudit> {
    reject_reparse_point(path)?;
    let wide = wide_nul(path);
    let mut owner: PSID = null_mut();
    let mut dacl: *mut ACL = null_mut();
    let mut sd: PSECURITY_DESCRIPTOR = null_mut();
    // SAFETY: wide is NUL-terminated; sd is freed via LocalFree on success.
    let status = unsafe {
        GetNamedSecurityInfoW(
            wide.as_ptr(),
            SE_FILE_OBJECT,
            OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
            &mut owner,
            null_mut(),
            &mut dacl,
            null_mut(),
            &mut sd,
        )
    };
    if status != ERROR_SUCCESS {
        return Err(io::Error::from_raw_os_error(status as i32));
    }

    let audit = (|| {
        let trusted_owner = is_trusted_sid(owner);
        let mut control: u16 = 0;
        let mut revision: u32 = 0;
        // SAFETY: sd is a valid security descriptor returned by GetNamedSecurityInfoW.
        let protected_dacl = unsafe {
            GetSecurityDescriptorControl(sd, &mut control, &mut revision) != 0
                && (control & SE_DACL_PROTECTED) != 0
        };
        if dacl.is_null() {
            // A NULL DACL grants everyone full control.
            return AclAudit {
                trusted_owner,
                safe_dacl: false,
                protected_dacl,
            };
        }
        let mut info = ACL_SIZE_INFORMATION {
            AceCount: 0,
            AclBytesInUse: 0,
            AclBytesFree: 0,
        };
        // SAFETY: dacl points inside sd, which stays alive until LocalFree below.
        let ok = unsafe {
            GetAclInformation(
                dacl.cast_const(),
                (&mut info as *mut ACL_SIZE_INFORMATION).cast(),
                size_of::<ACL_SIZE_INFORMATION>() as u32,
                AclSizeInformation,
            )
        };
        if ok == 0 {
            return AclAudit {
                trusted_owner,
                safe_dacl: false,
                protected_dacl,
            };
        }
        let mut safe_dacl = true;
        for index in 0..info.AceCount {
            let mut ace_ptr = null_mut();
            // SAFETY: index < AceCount within valid dacl.
            if unsafe { GetAce(dacl.cast_const(), index, &mut ace_ptr) } == 0 || ace_ptr.is_null() {
                safe_dacl = false;
                break;
            }
            // SAFETY: every ACE begins with an ACE_HEADER; ACCESS_ALLOWED_ACE_TYPE (0) has ACCESS_ALLOWED_ACE layout.
            let ace = unsafe { &*(ace_ptr as *const ACCESS_ALLOWED_ACE) };
            if ace.Header.AceType != 0 {
                continue;
            }
            if u32::from(ace.Header.AceFlags) & INHERIT_ONLY_ACE != 0 {
                continue;
            }
            let sid: PSID = (&raw const ace.SidStart) as PSID;
            if is_trusted_sid(sid) {
                continue;
            }
            if ace.Mask & UNSAFE_RIGHTS != 0 {
                safe_dacl = false;
                break;
            }
        }
        AclAudit {
            trusted_owner,
            safe_dacl,
            protected_dacl,
        }
    })();

    // SAFETY: sd was allocated by GetNamedSecurityInfoW.
    unsafe {
        LocalFree(sd);
    }
    Ok(audit)
}

fn create_protected_directory(dir: &Path) -> io::Result<()> {
    let wide = wide_nul(dir);
    let mut sd: PSECURITY_DESCRIPTOR = null_mut();
    // SAFETY: static SDDL string, sd freed with LocalFree.
    unsafe {
        if ConvertStringSecurityDescriptorToSecurityDescriptorW(
            DIR_SDDL,
            SDDL_REVISION_1,
            &mut sd,
            null_mut(),
        ) == 0
        {
            return Err(io::Error::last_os_error());
        }
        let attrs = SECURITY_ATTRIBUTES {
            nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: sd,
            bInheritHandle: 0,
        };
        let ok = CreateDirectoryW(wide.as_ptr(), &attrs);
        let err = io::Error::last_os_error();
        LocalFree(sd);
        if ok == 0 {
            if err.raw_os_error() == Some(ERROR_ALREADY_EXISTS as i32) {
                Ok(())
            } else {
                Err(err)
            }
        } else {
            Ok(())
        }
    }
}

fn apply_protected_sddl(path: &Path, sddl: *const u16) -> io::Result<()> {
    reject_reparse_point(path)?;
    let mut wide = wide_nul(path);
    let mut sd: PSECURITY_DESCRIPTOR = null_mut();
    // SAFETY: static SDDL string; sd and extracted pointers remain valid until LocalFree.
    unsafe {
        if ConvertStringSecurityDescriptorToSecurityDescriptorW(
            sddl,
            SDDL_REVISION_1,
            &mut sd,
            null_mut(),
        ) == 0
        {
            return Err(io::Error::last_os_error());
        }
        let mut dacl_present = 0;
        let mut dacl_defaulted = 0;
        let mut dacl: *mut ACL = null_mut();
        let mut owner: PSID = null_mut();
        let mut owner_defaulted = 0;
        let ok = GetSecurityDescriptorDacl(sd, &mut dacl_present, &mut dacl, &mut dacl_defaulted)
            != 0
            && dacl_present != 0
            && GetSecurityDescriptorOwner(sd, &mut owner, &mut owner_defaulted) != 0;
        if !ok {
            let err = io::Error::last_os_error();
            LocalFree(sd);
            return Err(err);
        }
        let mut info = DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION;
        if !owner.is_null() {
            info |= OWNER_SECURITY_INFORMATION;
        }
        let status = SetNamedSecurityInfoW(
            wide.as_mut_ptr(),
            SE_FILE_OBJECT,
            info,
            owner,
            null_mut(),
            dacl,
            null_mut(),
        );
        LocalFree(sd);
        if status != ERROR_SUCCESS {
            return Err(io::Error::from_raw_os_error(status as i32));
        }
    }
    Ok(())
}

fn clean_stale_tmp_files(dir: &Path) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("tmp"))
            && reject_reparse_point(&path).is_ok()
            && entry.file_type().is_ok_and(|t| t.is_file())
        {
            let _ = fs::remove_file(path);
        }
    }
}

/// Ensure the machine-wide service configuration directory exists with a protected non-inherited ACL.
///
/// If a legacy installation directory exists with a trusted owner (`SYSTEM` or `Administrators`)
/// but still inherits user-writable ACLs from `%ProgramData%`, this tightens the directory and
/// whitelisted config JSON files in place and cleans stale `*.tmp` files.
pub fn ensure_service_config_dir() -> io::Result<PathBuf> {
    let dir = service_config_dir()
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "无法解析 ProgramData 目录"))?;
    ensure_protected_dir(&dir)?;
    Ok(dir)
}

fn ensure_protected_dir(dir: &Path) -> io::Result<()> {
    if let Some(parent) = dir.parent() {
        reject_reparse_point(parent)?;
    }
    reject_reparse_point(dir)?;
    if !dir.exists() {
        create_protected_directory(dir)?;
    }
    if !dir.is_dir() {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "配置路径不是常规目录",
        ));
    }
    let audit = audit_path_acl(dir)?;
    if !audit.trusted_owner {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "配置目录所有者不受信任，拒绝写入",
        ));
    }
    if !audit.is_hardened() {
        clean_stale_tmp_files(dir);
        apply_protected_sddl(dir, DIR_SDDL)?;
        let recheck = audit_path_acl(dir)?;
        if !recheck.is_hardened() {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "无法验证配置目录权限加固结果",
            ));
        }
    }
    // Always verify and harden every existing whitelisted config file independently
    // of whether the directory itself already had a protected DACL.
    for name in SERVICE_CONFIG_FILES {
        let file = dir.join(name);
        if !file.exists() {
            continue;
        }
        reject_reparse_point(&file)?;
        if !file.is_file() {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                format!("配置项不是常规文件: {name}"),
            ));
        }
        let file_audit = audit_path_acl(&file)?;
        if !file_audit.trusted_owner {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                format!("配置文件所有者不受信任: {name}"),
            ));
        }
        if !file_audit.is_hardened() {
            apply_protected_sddl(&file, FILE_SDDL)?;
            let recheck = audit_path_acl(&file)?;
            if !recheck.is_hardened() {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    format!("无法验证配置文件权限加固结果: {name}"),
                ));
            }
        }
    }
    Ok(())
}

fn is_same_dir(a: &Path, b: &Path) -> bool {
    a.as_os_str()
        .to_string_lossy()
        .trim_end_matches(['\\', '/'])
        .eq_ignore_ascii_case(
            b.as_os_str()
                .to_string_lossy()
                .trim_end_matches(['\\', '/']),
        )
}

fn random_u64() -> io::Result<u64> {
    let mut buf = [0u8; 8];
    // SAFETY: BCryptGenRandom fills buf using the system preferred CSPRNG.
    let status = unsafe {
        BCryptGenRandom(
            null_mut(),
            buf.as_mut_ptr(),
            buf.len() as u32,
            BCRYPT_USE_SYSTEM_PREFERRED_RNG,
        )
    };
    if status != 0 {
        return Err(io::Error::other(format!(
            "BCryptGenRandom failed: 0x{status:08x}"
        )));
    }
    Ok(u64::from_le_bytes(buf))
}

fn random_temp_path(path: &Path) -> io::Result<PathBuf> {
    let suffix = random_u64()?;
    Ok(path.with_extension(format!("json.{}.{suffix:016x}.tmp", std::process::id())))
}

/// Read a JSON configuration file after verifying neither the file nor its parent is a reparse point.
pub fn read_config_string(path: &Path) -> io::Result<String> {
    if let Some(parent) = path.parent() {
        reject_reparse_point(parent)?;
    }
    reject_reparse_point(path)?;
    fs::read_to_string(path)
}

fn write_atomic_to(
    path: &Path,
    tmp: &Path,
    data: &[u8],
    protected_sddl: Option<*const u16>,
) -> io::Result<()> {
    reject_reparse_point(path)?;
    // Never truncate a pre-existing file or follow a temporary link.
    let mut file = fs::File::create_new(tmp)?;
    let written = file.write_all(data).and_then(|_| file.sync_all());
    drop(file);
    let result = written.and_then(|_| {
        if let Some(sddl) = protected_sddl {
            apply_protected_sddl(tmp, sddl)?;
        }
        reject_reparse_point(path)?;
        fs::rename(tmp, path)
    });
    if result.is_err() {
        let _ = fs::remove_file(tmp);
    }
    result
}

/// Atomically serialize and replace a JSON configuration file with a random temp suffix
/// and reparse-point checks. When targeting `<ProgramData>\MyDeviceCenter`, this also
/// enforces the protected non-inherited ACL on both the directory and the newly written file.
pub fn write_json_atomic<T: Serialize>(path: &Path, value: &T) -> io::Result<()> {
    let mut is_service_dir = false;
    if let Some(parent) = path.parent() {
        if service_config_dir().is_some_and(|svc| is_same_dir(parent, &svc)) {
            ensure_protected_dir(parent)?;
            is_service_dir = true;
        } else {
            reject_reparse_point(parent)?;
            fs::create_dir_all(parent)?;
            reject_reparse_point(parent)?;
        }
    }
    reject_reparse_point(path)?;
    let data = serde_json::to_vec_pretty(value)?;
    let tmp = random_temp_path(path)?;
    write_atomic_to(path, &tmp, &data, is_service_dir.then_some(FILE_SDDL))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn known_folder_resolves_program_data_config_directory() {
        let dir = service_config_dir().expect("ProgramData known folder should resolve");
        assert!(dir.is_absolute());
        assert_eq!(
            dir.file_name().and_then(|s| s.to_str()),
            Some("MyDeviceCenter")
        );
        assert_eq!(
            service_config_file("fans.json").unwrap(),
            dir.join("fans.json")
        );
    }

    #[test]
    fn random_temp_paths_are_unpredictable_and_occupied_legacy_tmp_does_not_block_save() {
        let dir = std::env::temp_dir().join(format!("mdc-cfg-atomic-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let path = dir.join("fans.json");

        // A predictable legacy temp file must NOT block atomic writes (pre-creation DoS fix).
        fs::create_dir_all(&dir).unwrap();
        let legacy_tmp = path.with_extension(format!("json.{}.tmp", std::process::id()));
        fs::write(&legacy_tmp, b"occupied").unwrap();
        write_json_atomic(&path, &serde_json::json!({ "ok": true })).unwrap();
        assert_eq!(fs::read(&legacy_tmp).unwrap(), b"occupied");
        assert!(read_config_string(&path).unwrap().contains("\"ok\": true"));

        // Direct write_atomic_to still refuses to overwrite a pre-existing temp target.
        let occupied = dir.join("occupied.tmp");
        fs::write(&occupied, b"keep").unwrap();
        assert!(write_atomic_to(&path, &occupied, b"{\"ok\":false}", None).is_err());
        assert_eq!(fs::read(&occupied).unwrap(), b"keep");
        assert!(read_config_string(&path).unwrap().contains("\"ok\": true"));

        // Consecutive random temp names differ.
        assert_ne!(
            random_temp_path(&path).unwrap(),
            random_temp_path(&path).unwrap()
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn reparse_point_junction_is_rejected_for_read_and_write() {
        let base = std::env::temp_dir().join(format!("mdc-cfg-reparse-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let target = base.join("real");
        let link = base.join("junction");
        fs::create_dir_all(&target).unwrap();
        fs::write(target.join("fans.json"), b"{}").unwrap();

        let status = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(&link)
            .arg(&target)
            .status()
            .unwrap();
        assert!(status.success(), "mklink /J failed");

        let link_file = link.join("fans.json");
        assert_eq!(
            reject_reparse_point(&link).unwrap_err().kind(),
            io::ErrorKind::PermissionDenied
        );
        assert_eq!(
            read_config_string(&link_file).unwrap_err().kind(),
            io::ErrorKind::PermissionDenied
        );
        assert_eq!(
            write_json_atomic(&link_file, &serde_json::json!({"a": 1}))
                .unwrap_err()
                .kind(),
            io::ErrorKind::PermissionDenied
        );

        let _ = std::process::Command::new("cmd")
            .args(["/C", "rmdir"])
            .arg(&link)
            .status();
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn audit_checks_protected_dacl_and_consecutive_atomic_writes_preserve_it() {
        use windows_sys::Win32::Security::Authorization::ConvertSidToStringSidW;

        let dir = std::env::temp_dir().join(format!("mdc-cfg-acl-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("fans.json");

        // A normal temp file inherits its parent DACL (protected_dacl == false).
        fs::write(&path, b"{\"v\":0}").unwrap();
        let inherited = audit_path_acl(&path).unwrap();
        assert!(!inherited.protected_dacl);

        // Build a protected non-inherited SDDL granting Full Access to the current owner SID
        // plus SYSTEM/Administrators, and Read-Only to Users (runs without requiring elevation).
        let wide_path = wide_nul(&path);
        let mut owner: PSID = null_mut();
        let mut sd: PSECURITY_DESCRIPTOR = null_mut();
        let owner_sddl: Vec<u16> = unsafe {
            let st = GetNamedSecurityInfoW(
                wide_path.as_ptr(),
                SE_FILE_OBJECT,
                OWNER_SECURITY_INFORMATION,
                &mut owner,
                null_mut(),
                null_mut(),
                null_mut(),
                &mut sd,
            );
            assert_eq!(st, ERROR_SUCCESS);
            let mut sid_str: *mut u16 = null_mut();
            assert_ne!(ConvertSidToStringSidW(owner, &mut sid_str), 0);
            let mut len = 0;
            while *sid_str.add(len) != 0 {
                len += 1;
            }
            let sid = String::from_utf16_lossy(std::slice::from_raw_parts(sid_str, len));
            LocalFree(sid_str.cast());
            LocalFree(sd);
            OsStr::new(&format!(
                "D:P(A;;FA;;;SY)(A;;FA;;;BA)(A;;FA;;;{sid})(A;;0x1200a9;;;BU)"
            ))
            .encode_wide()
            .chain([0])
            .collect()
        };

        // Consecutive atomic saves must keep SE_DACL_PROTECTED intact after each replacement.
        for version in 1..=2 {
            let tmp = random_temp_path(&path).unwrap();
            let payload = format!("{{\"v\":{version}}}");
            write_atomic_to(&path, &tmp, payload.as_bytes(), Some(owner_sddl.as_ptr())).unwrap();
            let audit = audit_path_acl(&path).unwrap();
            assert!(
                audit.protected_dacl,
                "save #{version} lost SE_DACL_PROTECTED"
            );
            assert_eq!(read_config_string(&path).unwrap(), payload);
        }

        let _ = fs::remove_dir_all(&dir);
    }
}
