//! Task-folder sharing primitives used by both desktop and worker-owned worktrees.
use std::{
    fs::{self, OpenOptions},
    io,
    path::Path,
};

/// Creates an NTFS directory junction on Windows (works without Admin / Developer Mode) and a
/// regular symlink on POSIX (matching Node's `fs.symlink(src, dst, 'junction')`).
pub fn create_directory_junction(src: &str, dst: &str) -> io::Result<()> {
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(src, dst)
    }
    #[cfg(windows)]
    {
        create_windows_ntfs_junction(src, dst)
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = (src, dst);
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "junctions unsupported",
        ))
    }
}

#[cfg(windows)]
fn create_windows_ntfs_junction(src: &str, dst: &str) -> io::Result<()> {
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    use std::ptr::{null, null_mut};
    use windows_sys::Win32::Foundation::{CloseHandle, GENERIC_WRITE, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::Storage::FileSystem::{
        CreateFileW, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_DELETE,
        FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
    };
    use windows_sys::Win32::System::IO::DeviceIoControl;

    const FSCTL_SET_REPARSE_POINT: u32 = 0x0009_00A4;
    const IO_REPARSE_TAG_MOUNT_POINT: u32 = 0xA000_0003;

    if !Path::new(src).is_absolute() || src.contains('\0') || dst.contains('\0') {
        return Err(io::Error::from(io::ErrorKind::InvalidInput));
    }
    let clean_src = src.strip_prefix(r"\\?\").unwrap_or(src);
    let substitute = format!("\\??\\{clean_src}");
    let print_name = clean_src;

    let sub_u16: Vec<u16> = OsStr::new(&substitute).encode_wide().collect();
    let print_u16: Vec<u16> = OsStr::new(&print_name).encode_wide().collect();

    let sub_bytes = sub_u16
        .len()
        .checked_mul(2)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "junction target too long"))?;
    let print_bytes = print_u16
        .len()
        .checked_mul(2)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "junction target too long"))?;
    let path_buf_bytes = sub_bytes + 2 + print_bytes + 2;
    let reparse_data_len = 8 + path_buf_bytes;
    let total_len = 8 + reparse_data_len;
    if reparse_data_len > u16::MAX as usize || total_len > 16 * 1024 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "junction target too long",
        ));
    }

    let mut buffer = Vec::with_capacity(total_len);
    buffer.extend_from_slice(&IO_REPARSE_TAG_MOUNT_POINT.to_le_bytes());
    buffer.extend_from_slice(&(reparse_data_len as u16).to_le_bytes());
    buffer.extend_from_slice(&0u16.to_le_bytes()); // Reserved
    buffer.extend_from_slice(&0u16.to_le_bytes()); // SubstituteNameOffset
    buffer.extend_from_slice(&(sub_bytes as u16).to_le_bytes()); // SubstituteNameLength
    buffer.extend_from_slice(&((sub_bytes + 2) as u16).to_le_bytes()); // PrintNameOffset
    buffer.extend_from_slice(&(print_bytes as u16).to_le_bytes()); // PrintNameLength
    for code_unit in &sub_u16 {
        buffer.extend_from_slice(&code_unit.to_le_bytes());
    }
    buffer.extend_from_slice(&0u16.to_le_bytes());
    for code_unit in &print_u16 {
        buffer.extend_from_slice(&code_unit.to_le_bytes());
    }
    buffer.extend_from_slice(&0u16.to_le_bytes());

    fs::create_dir(dst)?;

    let mut dst_wide: Vec<u16> = OsStr::new(dst).encode_wide().collect();
    dst_wide.push(0);

    let handle = unsafe {
        CreateFileW(
            dst_wide.as_ptr(),
            GENERIC_WRITE,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            null(),
            OPEN_EXISTING,
            FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS,
            null_mut(),
        )
    };
    if handle == INVALID_HANDLE_VALUE {
        let err = io::Error::last_os_error();
        let _ = fs::remove_dir(dst);
        return Err(err);
    }

    let mut bytes_returned: u32 = 0;
    let ok = unsafe {
        DeviceIoControl(
            handle,
            FSCTL_SET_REPARSE_POINT,
            buffer.as_ptr().cast(),
            buffer.len() as u32,
            null_mut(),
            0,
            &mut bytes_returned,
            null_mut(),
        )
    };
    let last_err = if ok == 0 {
        Some(io::Error::last_os_error())
    } else {
        None
    };
    unsafe {
        CloseHandle(handle);
    }
    if let Some(err) = last_err {
        let _ = fs::remove_dir(dst);
        return Err(err);
    }
    Ok(())
}
/// Atomically creates `target` with `create_new(true)` (`O_EXCL` / `CREATE_NEW`) so existing files
/// or symlinks at `target` are never overwritten or followed.
pub fn copy_file_excl(source: &Path, target: &Path) -> io::Result<()> {
    let mut src = fs::File::open(source)?;
    let src_meta = src.metadata()?;
    let mut dst = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(target)?;
    if let Err(err) = io::copy(&mut src, &mut dst) {
        drop(dst);
        let _ = fs::remove_file(target);
        return Err(err);
    }
    #[cfg(unix)]
    {
        let _ = dst.set_permissions(src_meta.permissions());
    }
    #[cfg(not(unix))]
    {
        let _ = src_meta;
    }
    Ok(())
}
