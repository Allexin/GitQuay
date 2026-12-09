//! Cross-platform filesystem primitives for atomic no-clobber moves and restrictive directories.
//!
//! - **Atomic no-clobber rename (`rename_no_replace`):**
//!   - **Windows:** `MoveFileExW(src, dst, 0)` (without `MOVEFILE_REPLACE_EXISTING`).
//!   - **Linux:** `renameat2(AT_FDCWD, src, AT_FDCWD, dst, RENAME_NOREPLACE)`.
//!   - **macOS:** `renamex_np(src, dst, RENAME_EXCL)`.
//! - **Private directory creation (`create_private_dir`):**
//!   - **Unix:** creates the directory atomically with mode `0o700`.
//!   - **Windows:** creates the directory inheriting the parent directory's DACL/ACLs.

use std::fs;
use std::io;
use std::path::Path;

/// Returns `true` when `meta` (obtained from `fs::symlink_metadata`) represents a symbolic
/// link or (on Windows) a name-surrogate directory junction (`IO_REPARSE_TAG_MOUNT_POINT`),
/// without matching non-surrogate reparse points such as ProjFS / VFS for Git or OneDrive
/// cloud placeholders.
pub fn is_symlink_or_junction(meta: &fs::Metadata) -> bool {
    meta.file_type().is_symlink() || is_symlink_dir(meta)
}

/// Returns `true` when `meta` (obtained from `fs::symlink_metadata`) represents a Windows
/// directory symbolic link or NTFS directory junction, which must be removed with
/// `fs::remove_dir` (removing only the link itself without touching its target) rather than
/// `fs::remove_file`.
pub fn is_symlink_dir(meta: &fs::Metadata) -> bool {
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::fs::FileTypeExt;
        meta.file_type().is_symlink_dir()
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = meta;
        false
    }
}

/// Creates a directory at `path` with owner-only permissions (`0o700`) on Unix.
///
/// On Windows, `std::fs::create_dir` inherits the parent directory's access control list
/// (so creating a staging directory inside a restricted destination inherits its ACLs).
pub fn create_private_dir(path: &Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        std::fs::DirBuilder::new().mode(0o700).create(path)
    }

    #[cfg(not(unix))]
    {
        std::fs::create_dir(path)
    }
}

/// Atomically moves `src` to `dst`, failing with [`io::ErrorKind::AlreadyExists`] if `dst`
/// already exists (file, directory, or symbolic link).
///
/// Unlike a separate existence check followed by [`std::fs::rename`], the existence check and
/// move happen atomically in the OS kernel, eliminating TOCTOU clobber races.
pub fn rename_no_replace(src: &Path, dst: &Path) -> io::Result<()> {
    rename_no_replace_impl(src, dst)
}

#[cfg(target_os = "windows")]
fn rename_no_replace_impl(src: &Path, dst: &Path) -> io::Result<()> {
    use std::os::windows::ffi::OsStrExt;

    use windows_sys::Win32::Foundation::{ERROR_ALREADY_EXISTS, ERROR_FILE_EXISTS};
    use windows_sys::Win32::Storage::FileSystem::MoveFileExW;

    fn encode_wide_nul(path: &Path) -> io::Result<Vec<u16>> {
        let mut wide: Vec<u16> = path.as_os_str().encode_wide().collect();
        if wide.contains(&0) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Path contains an interior NUL character",
            ));
        }
        wide.push(0);
        Ok(wide)
    }

    let src_wide = encode_wide_nul(src)?;
    let dst_wide = encode_wide_nul(dst)?;

    // SAFETY: Both `src_wide` and `dst_wide` are valid NUL-terminated UTF-16 buffers.
    // Passing flags = 0 omits `MOVEFILE_REPLACE_EXISTING`, so Windows atomically fails
    // with `ERROR_ALREADY_EXISTS` / `ERROR_FILE_EXISTS` if `dst` already exists.
    let ok = unsafe { MoveFileExW(src_wide.as_ptr(), dst_wide.as_ptr(), 0) };
    if ok != 0 {
        return Ok(());
    }

    let err = io::Error::last_os_error();
    match err.raw_os_error().map(|code| code as u32) {
        Some(code) if code == ERROR_ALREADY_EXISTS || code == ERROR_FILE_EXISTS => {
            Err(io::Error::new(io::ErrorKind::AlreadyExists, err))
        }
        _ => Err(err),
    }
}

#[cfg(target_os = "linux")]
fn rename_no_replace_impl(src: &Path, dst: &Path) -> io::Result<()> {
    use std::ffi::{c_char, CString};
    use std::os::unix::ffi::OsStrExt;

    const AT_FDCWD: i32 = -100;
    const RENAME_NOREPLACE: u32 = 1 << 0;

    extern "C" {
        fn renameat2(
            olddirfd: i32,
            oldpath: *const c_char,
            newdirfd: i32,
            newpath: *const c_char,
            flags: u32,
        ) -> i32;
    }

    let src_c = CString::new(src.as_os_str().as_bytes()).map_err(|_| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "Source path contains an interior NUL byte",
        )
    })?;
    let dst_c = CString::new(dst.as_os_str().as_bytes()).map_err(|_| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "Destination path contains an interior NUL byte",
        )
    })?;

    // SAFETY: Both `src_c` and `dst_c` are valid NUL-terminated C strings.
    let rc = unsafe {
        renameat2(
            AT_FDCWD,
            src_c.as_ptr(),
            AT_FDCWD,
            dst_c.as_ptr(),
            RENAME_NOREPLACE,
        )
    };
    if rc == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

#[cfg(target_os = "macos")]
fn rename_no_replace_impl(src: &Path, dst: &Path) -> io::Result<()> {
    use std::ffi::{c_char, CString};
    use std::os::unix::ffi::OsStrExt;

    const RENAME_EXCL: u32 = 0x0000_0004;

    extern "C" {
        fn renamex_np(from: *const c_char, to: *const c_char, flags: u32) -> i32;
    }

    let src_c = CString::new(src.as_os_str().as_bytes()).map_err(|_| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "Source path contains an interior NUL byte",
        )
    })?;
    let dst_c = CString::new(dst.as_os_str().as_bytes()).map_err(|_| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "Destination path contains an interior NUL byte",
        )
    })?;

    // SAFETY: Both `src_c` and `dst_c` are valid NUL-terminated C strings.
    let rc = unsafe { renamex_np(src_c.as_ptr(), dst_c.as_ptr(), RENAME_EXCL) };
    if rc == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

#[cfg(not(any(target_os = "windows", target_os = "linux", target_os = "macos")))]
fn rename_no_replace_impl(src: &Path, dst: &Path) -> io::Result<()> {
    // Hard-link + unlink is atomic and no-clobber for regular files on POSIX platforms
    // without `renameat2`/`renamex_np`; refuse directories rather than risking clobbering.
    std::fs::hard_link(src, dst)?;
    if let Err(err) = std::fs::remove_file(src) {
        let _ = std::fs::remove_file(dst);
        return Err(err);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::io::ErrorKind;

    use tempfile::TempDir;

    use super::{create_private_dir, rename_no_replace};

    #[test]
    fn rename_no_replace_moves_files_and_dirs_and_refuses_to_clobber_existing_targets() {
        let tmp = TempDir::new().expect("temp dir");
        let root = tmp.path();

        // 1. Moving a file to a vacant destination succeeds.
        let src_file = root.join("src.txt");
        let dst_file = root.join("dst.txt");
        fs::write(&src_file, "hello").unwrap();
        rename_no_replace(&src_file, &dst_file).expect("vacant file move should succeed");
        assert!(!src_file.exists());
        assert_eq!(fs::read_to_string(&dst_file).unwrap(), "hello");

        // 2. Moving a file onto an existing file fails atomically with AlreadyExists.
        let second_file = root.join("second.txt");
        fs::write(&second_file, "new-content").unwrap();
        let err = rename_no_replace(&second_file, &dst_file)
            .expect_err("must refuse to overwrite existing file");
        assert_eq!(err.kind(), ErrorKind::AlreadyExists);
        assert_eq!(fs::read_to_string(&dst_file).unwrap(), "hello");
        assert_eq!(fs::read_to_string(&second_file).unwrap(), "new-content");

        // 3. Moving a directory to a vacant destination succeeds.
        let src_dir = root.join("src_dir");
        let dst_dir = root.join("dst_dir");
        create_private_dir(&src_dir).unwrap();
        fs::write(src_dir.join("inside.txt"), "data").unwrap();
        rename_no_replace(&src_dir, &dst_dir).expect("vacant dir move should succeed");
        assert!(!src_dir.exists());
        assert_eq!(fs::read_to_string(dst_dir.join("inside.txt")).unwrap(), "data");

        // 4. Moving a directory onto an existing directory fails atomically with AlreadyExists.
        let another_dir = root.join("another_dir");
        create_private_dir(&another_dir).unwrap();
        fs::write(another_dir.join("other.txt"), "other").unwrap();
        let dir_err = rename_no_replace(&another_dir, &dst_dir)
            .expect_err("must refuse to overwrite existing directory");
        assert_eq!(dir_err.kind(), ErrorKind::AlreadyExists);
        assert_eq!(fs::read_to_string(dst_dir.join("inside.txt")).unwrap(), "data");
        assert_eq!(
            fs::read_to_string(another_dir.join("other.txt")).unwrap(),
            "other"
        );

        // 5. Moving a file onto an existing directory also fails atomically without clobbering.
        let cross_err = rename_no_replace(&second_file, &dst_dir)
            .expect_err("must refuse to overwrite existing directory with file");
        assert!(
            matches!(
                cross_err.kind(),
                ErrorKind::AlreadyExists | ErrorKind::PermissionDenied
            ),
            "unexpected error kind: {cross_err:?}"
        );
        assert_eq!(fs::read_to_string(&second_file).unwrap(), "new-content");
        assert_eq!(fs::read_to_string(dst_dir.join("inside.txt")).unwrap(), "data");
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn windows_link_helpers_detect_ntfs_directory_junctions_and_ignore_regular_dirs() {
        use super::{is_symlink_dir, is_symlink_or_junction};
        use std::process::Command;

        let tmp = TempDir::new().expect("temp dir");
        let target_dir = tmp.path().join("target_dir");
        let junction = tmp.path().join("junction_link");
        fs::create_dir_all(&target_dir).unwrap();
        fs::write(target_dir.join("sentinel.txt"), "keep").unwrap();

        let target_meta = fs::symlink_metadata(&target_dir).expect("target dir metadata");
        assert!(!is_symlink_or_junction(&target_meta));
        assert!(!is_symlink_dir(&target_meta));

        let status = Command::new("cmd")
            .args([
                "/C",
                "mklink",
                "/J",
                junction.to_str().unwrap(),
                target_dir.to_str().unwrap(),
            ])
            .status()
            .expect("mklink /J should run");
        assert!(status.success(), "mklink /J must succeed");

        let meta = fs::symlink_metadata(&junction).expect("junction symlink_metadata");
        assert!(is_symlink_or_junction(&meta));
        assert!(is_symlink_dir(&meta));

        // Removing the directory junction with remove_dir deletes only the link, not the target.
        fs::remove_dir(&junction).expect("remove_dir on junction should succeed");
        assert!(!junction.exists());
        assert_eq!(
            fs::read_to_string(target_dir.join("sentinel.txt")).unwrap(),
            "keep"
        );
    }
}
