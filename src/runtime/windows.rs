//! Native Windows routing, pipe peer checks and detached process creation.
//! @ref LLP 0007#windows-delivery-boundary
pub use crate::windows::private_file;
use crate::{
    error::{Error, Result},
    windows::*,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    fs::File,
    io,
    os::windows::{
        ffi::OsStrExt,
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
    },
    path::{Path, PathBuf},
    ptr::null,
};
use windows_sys::Win32::{
    Foundation::*,
    Storage::FileSystem::*,
    System::{Console::*, Threading::*},
};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Identity {
    pub account: String,
    #[serde(with = "crate::native_path")]
    pub path: PathBuf,
}

pub fn resolve_store(path: &Path) -> Result<PathBuf> {
    let absolute = std::path::absolute(path)?;
    let mut ancestor = absolute.as_path();
    let mut suffix = Vec::new();
    loop {
        match ancestor.canonicalize() {
            Ok(mut path) => {
                path.extend(suffix.into_iter().rev());
                use std::path::{Component, Prefix};
                let Some(Component::Prefix(prefix)) = path.components().next() else {
                    return Err(Error::Invalid("missing drive prefix".into()));
                };
                let drive = match prefix.kind() {
                    Prefix::VerbatimDisk(letter) | Prefix::Disk(letter) => letter,
                    _ => return Err(Error::Invalid("store requires a local drive".into())),
                };
                use windows_sys::Win32::System::WindowsProgramming::{
                    DRIVE_FIXED, DRIVE_RAMDISK, DRIVE_REMOVABLE,
                };
                let root = [u16::from(drive), u16::from(b':'), u16::from(b'\\'), 0];
                let drive_type = unsafe { GetDriveTypeW(root.as_ptr()) };
                if !matches!(drive_type, DRIVE_REMOVABLE | DRIVE_FIXED | DRIVE_RAMDISK) || path.file_name().is_none()
                    || path.components().any(|part|matches!(part,Component::Normal(name) if name.encode_wide().any(|unit|unit==u16::from(b':')))) {
                    return Err(Error::Invalid(
                        "store must name a local database file".into(),
                    ));
                }
                return Ok(path);
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                // A dangling reparse point must not become an independent owner.
                if ancestor.symlink_metadata().is_ok() {
                    return Err(e.into());
                }
                suffix.push(ancestor.file_name().ok_or(e)?.to_owned());
                ancestor = ancestor.parent().unwrap();
            }
            Err(e) => return Err(e.into()),
        }
    }
}
pub fn identity(path: &Path) -> Result<Identity> {
    Ok(Identity {
        account: current_sid()?,
        path: resolve_store(path)?,
    })
}
pub type FileKey = (u64, [u8; 16]);
pub fn handle_key(file: &File) -> Result<FileKey> {
    let mut id = FILE_ID_INFO::default();
    if unsafe {
        GetFileInformationByHandleEx(
            file.as_raw_handle(),
            FileIdInfo,
            (&raw mut id).cast(),
            size_of::<FILE_ID_INFO>() as u32,
        )
    } == 0
    {
        return Err(io::Error::last_os_error().into());
    }
    Ok((id.VolumeSerialNumber, id.FileId.Identifier))
}
pub fn file_identity(path: &Path) -> Result<Option<FileKey>> {
    match inspect(path, false) {
        Ok(file) => Ok(Some(handle_key(&file)?)),
        Err(Error::Io(e)) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}
fn digest(bytes: impl AsRef<[u8]>) -> String {
    format!("{:x}", Sha256::digest(bytes))[..32].to_owned()
}
pub fn key(id: &Identity) -> Result<String> {
    Ok(digest(serde_json::to_vec(id)?))
}
pub fn owner_root(store: &Path) -> Result<PathBuf> {
    let parent = store
        .parent()
        .ok_or_else(|| Error::Invalid("missing store parent".into()))?;
    private_dir(parent)?;
    let root = parent.join(format!(".linn-runtime-{}", digest(current_sid()?)));
    private_dir(&root)?;
    Ok(root)
}
pub fn pipe(name: &str) -> Result<PathBuf> {
    Ok(format!(r"\\.\pipe\linn-{}-{name}", digest(current_sid()?)).into())
}
pub fn peer(pid: u32) -> Result<()> {
    unsafe {
        let raw = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if raw.is_null() {
            return Err(io::Error::last_os_error().into());
        }
        let process = OwnedHandle::from_raw_handle(raw);
        if account(process.as_raw_handle())? != current_sid()? {
            return Err(Error::Invalid(
                "local peer belongs to another account".into(),
            ));
        }
    }
    Ok(())
}
pub fn spawn(config: &str) -> Result<OwnedHandle> {
    let exe = std::env::current_exe()?;
    // Base64 carries the entire bootstrap. Neither argument can contain quotes.
    let path: Vec<_> = exe.as_os_str().encode_wide().chain([0]).collect();
    let mut args: Vec<_> = "linn --__linn-bootstrap "
        .encode_utf16()
        .chain(config.encode_utf16())
        .chain([0])
        .collect();
    let startup = STARTUPINFOW {
        cb: size_of::<STARTUPINFOW>() as u32,
        ..Default::default()
    };
    let mut info = PROCESS_INFORMATION::default();
    unsafe {
        if CreateProcessW(
            path.as_ptr(),
            args.as_mut_ptr(),
            null(),
            null(),
            0,
            DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP,
            null(),
            null(),
            &startup,
            &mut info,
        ) == 0
        {
            return Err(io::Error::last_os_error().into());
        }
        CloseHandle(info.hThread);
        Ok(OwnedHandle::from_raw_handle(info.hProcess))
    }
}
pub async fn exited(process: &OwnedHandle) -> Result<interprocess::local_socket::tokio::Stream> {
    loop {
        match unsafe { WaitForSingleObject(process.as_raw_handle(), 0) } {
            WAIT_TIMEOUT => tokio::time::sleep(std::time::Duration::from_millis(25)).await,
            WAIT_OBJECT_0 => return Err(Error::Invalid("daemon exited before readiness".into())),
            _ => return Err(io::Error::last_os_error().into()),
        }
    }
}
pub fn detach() -> Result<()> {
    use std::os::windows::io::IntoRawHandle;
    for kind in [STD_INPUT_HANDLE, STD_OUTPUT_HANDLE, STD_ERROR_HANDLE] {
        let file = File::options().read(true).write(true).open("NUL")?;
        if unsafe { SetStdHandle(kind, file.as_raw_handle()) } == 0 {
            return Err(io::Error::last_os_error().into());
        }
        let _ = file.into_raw_handle();
    }
    Ok(())
}
