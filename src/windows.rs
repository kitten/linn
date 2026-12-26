//! Account-private Windows objects shared by the runtime and storage.
//! @ref LLP 0007#windows-delivery-boundary
use crate::error::{Error, Result};
use interprocess::os::windows::security_descriptor::{AsSecurityDescriptor, SecurityDescriptor};
use std::{
    ffi::OsString,
    fs::{File, OpenOptions},
    io,
    os::windows::{
        ffi::OsStringExt,
        fs::{MetadataExt, OpenOptionsExt},
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
    },
    path::{Path, PathBuf},
    ptr::null_mut,
};
use widestring::{U16CStr, U16CString};
use windows_sys::Win32::{
    Foundation::*,
    Security::{Authorization::*, *},
    Storage::FileSystem::*,
    System::{Com::CoTaskMemFree, SystemServices::ACCESS_ALLOWED_ACE_TYPE, Threading::*},
    UI::Shell::{FOLDERID_LocalAppData, SHGetKnownFolderPath},
};

fn check(ok: i32) -> io::Result<()> {
    if ok == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}
pub fn local_data() -> Result<PathBuf> {
    let mut path = null_mut();
    unsafe {
        let hr = SHGetKnownFolderPath(&FOLDERID_LocalAppData, 0, null_mut(), &mut path);
        if hr < 0 {
            return Err(Error::Invalid(format!(
                "cannot locate LocalAppData ({hr:#x})"
            )));
        }
        let dir = OsString::from_wide(U16CStr::from_ptr_str(path).as_slice());
        CoTaskMemFree(path.cast());
        Ok(PathBuf::from(dir).join("Linn"))
    }
}

struct Local(*mut std::ffi::c_void);
impl Drop for Local {
    fn drop(&mut self) {
        unsafe {
            LocalFree(self.0);
        }
    }
}
fn sid_string(sid: PSID) -> Result<String> {
    let mut text = null_mut();
    unsafe {
        check(ConvertSidToStringSidW(sid, &mut text))?;
        let _allocation = Local(text.cast());
        Ok(U16CStr::from_ptr_str(text).to_string_lossy())
    }
}
pub fn account(process: HANDLE) -> Result<String> {
    unsafe {
        let mut raw = null_mut();
        check(OpenProcessToken(process, TOKEN_QUERY, &mut raw))?;
        let token = OwnedHandle::from_raw_handle(raw);
        let mut len = 0;
        GetTokenInformation(token.as_raw_handle(), TokenUser, null_mut(), 0, &mut len);
        if len == 0 {
            return Err(io::Error::last_os_error().into());
        }
        // TOKEN_USER contains a pointer into the same aligned allocation.
        let mut data = vec![0usize; (len as usize).div_ceil(size_of::<usize>())];
        check(GetTokenInformation(
            token.as_raw_handle(),
            TokenUser,
            data.as_mut_ptr().cast(),
            len,
            &mut len,
        ))?;
        sid_string((*data.as_ptr().cast::<TOKEN_USER>()).User.Sid)
    }
}
pub fn current_sid() -> Result<String> {
    account(unsafe { GetCurrentProcess() })
}

pub fn descriptor(directory: bool) -> Result<SecurityDescriptor> {
    let sid = current_sid()?;
    let flags = if directory { "OICI" } else { "" };
    let sddl = U16CString::from_str(format!("O:{sid}D:P(A;{flags};FA;;;{sid})")).unwrap();
    Ok(SecurityDescriptor::deserialize(&sddl)?)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Object {
    Directory,
    File,
    SqliteSidecar,
}
fn validate(file: &File, object: Object, path: &Path) -> Result<()> {
    let dir = object == Object::Directory;
    let m = file.metadata()?;
    let unsafe_acl = |reason: &str| {
        Error::Invalid(format!(
            "Windows store and runtime objects must be private to the current account ({reason}): {}",
            path.display()
        ))
    };
    if m.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
        || (if dir { !m.is_dir() } else { !m.is_file() })
    {
        return Err(unsafe_acl("wrong object type or reparse point"));
    }
    unsafe {
        let mut info = BY_HANDLE_FILE_INFORMATION::default();
        check(GetFileInformationByHandle(file.as_raw_handle(), &mut info))?;
        if !dir && info.nNumberOfLinks != 1 {
            return Err(Error::Invalid(
                "hard-linked store or coordination file".into(),
            ));
        }
        let (mut owner, mut acl, mut sd) = (null_mut(), null_mut(), null_mut());
        let err = GetSecurityInfo(
            file.as_raw_handle(),
            SE_FILE_OBJECT,
            OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
            &mut owner,
            null_mut(),
            &mut acl,
            null_mut(),
            &mut sd,
        );
        if err != 0 {
            return Err(io::Error::from_raw_os_error(err as i32).into());
        }
        let _allocation = Local(sd);
        if owner.is_null() || acl.is_null() || (*acl).AceCount == 0 {
            return Err(unsafe_acl("missing owner or ACL"));
        }
        let user = current_sid()?;
        // SQLite uses the creator token's default owner. On elevated Windows
        // this may be BUILTIN\Administrators. Only SQLite sidecars may have
        // this owner, with a single full-access grant to the user alone.
        let admin_sidecar = object == Object::SqliteSidecar
            && IsWellKnownSid(owner, WinBuiltinAdministratorsSid) != 0;
        if !admin_sidecar && sid_string(owner)? != user {
            return Err(unsafe_acl("different owner"));
        }
        let mut inherited = false;
        for index in 0..(*acl).AceCount {
            let mut ptr = null_mut();
            check(GetAce(acl, index.into(), &mut ptr))?;
            let ace = ptr.cast::<ACCESS_ALLOWED_ACE>();
            if u32::from((*ace).Header.AceType) != ACCESS_ALLOWED_ACE_TYPE
                || sid_string((&raw mut (*ace).SidStart).cast())? != user
            {
                return Err(unsafe_acl("unexpected access rule"));
            }
            let flags = u32::from((*ace).Header.AceFlags);
            if admin_sidecar
                && ((*acl).AceCount != 1
                    || (*ace).Mask != FILE_ALL_ACCESS
                    || flags & INHERIT_ONLY_ACE != 0)
            {
                return Err(unsafe_acl("expected private SQLite access"));
            }
            inherited |= flags & OBJECT_INHERIT_ACE != 0 && flags & NO_PROPAGATE_INHERIT_ACE == 0;
        }
        if dir && !inherited {
            return Err(unsafe_acl("missing file inheritance"));
        }
    }
    Ok(())
}

fn open(path: &Path, object: Object, disposition: u32) -> Result<File> {
    let dir = object == Object::Directory;
    let sd = descriptor(dir)?;
    let attrs = SECURITY_ATTRIBUTES {
        nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: sd.as_sd().cast_mut(),
        bInheritHandle: 0,
    };
    let name =
        U16CString::from_os_str(path).map_err(|_| Error::Invalid("invalid Windows path".into()))?;
    if dir && unsafe { CreateDirectoryW(name.as_ptr(), &attrs) } == 0 {
        let e = io::Error::last_os_error();
        if e.kind() != io::ErrorKind::AlreadyExists {
            return Err(e.into());
        }
    }
    let file = if !dir {
        let raw = unsafe {
            CreateFileW(
                name.as_ptr(),
                GENERIC_READ | GENERIC_WRITE,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                &attrs,
                disposition,
                FILE_FLAG_OPEN_REPARSE_POINT,
                null_mut(),
            )
        };
        if raw == INVALID_HANDLE_VALUE {
            return Err(io::Error::last_os_error().into());
        }
        unsafe { File::from_raw_handle(raw) }
    } else {
        return inspect_object(path, object);
    };
    validate(&file, object, path)?;
    Ok(file)
}
pub fn private_dir(path: &Path) -> Result<File> {
    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty())
        && !parent.try_exists()?
    {
        private_dir(parent)?;
    }
    open(path, Object::Directory, OPEN_ALWAYS)
}
pub fn private_file(path: &Path) -> Result<File> {
    open(path, Object::File, OPEN_ALWAYS)
}
pub fn inspect(path: &Path, dir: bool) -> Result<File> {
    inspect_object(path, if dir { Object::Directory } else { Object::File })
}
fn inspect_object(path: &Path, object: Object) -> Result<File> {
    let file = OpenOptions::new()
        .access_mode(READ_CONTROL | FILE_READ_ATTRIBUTES)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)?;
    validate(&file, object, path)?;
    Ok(file)
}
pub fn publish_endpoint(path: &Path, bytes: &[u8]) -> Result<()> {
    use std::io::Write;
    // In an elevated process the default owner of a temporary file can be
    // Administrators. Create with an explicit user SID before atomic rename.
    let mut nonce = [0u8; 16];
    getrandom::fill(&mut nonce).map_err(io::Error::other)?;
    let stage = path.with_extension(format!("{:032x}.tmp", u128::from_le_bytes(nonce)));
    let mut file = open(&stage, Object::File, CREATE_NEW)?;
    let result = file.write_all(bytes);
    drop(file);
    if let Err(e) = result.and_then(|_| std::fs::rename(&stage, path)) {
        let _ = std::fs::remove_file(&stage);
        return Err(e.into());
    }
    Ok(())
}
pub fn prepare_store(path: &Path) -> Result<()> {
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let _dir = private_dir(parent)?;
    for suffix in ["-wal", "-shm", "-journal"] {
        let mut name = path.as_os_str().to_owned();
        name.push(suffix);
        match inspect_object(Path::new(&name), Object::SqliteSidecar) {
            Err(Error::Io(e)) if e.kind() == io::ErrorKind::NotFound => (),
            result => {
                result?;
            }
        }
    }
    private_file(path)?;
    Ok(())
}
