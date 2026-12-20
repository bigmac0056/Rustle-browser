//! Shared profile file checks and atomic settings writes.
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

static TEMP_SEQUENCE: AtomicU64 = AtomicU64::new(0);

pub(crate) fn save_private(project_local_dir: &Path, name: &str, bytes: &[u8]) -> io::Result<()> {
    check_directory(project_local_dir, true)?;
    let path = project_local_dir.join(name);
    check_file(&path)?;
    let seq = TEMP_SEQUENCE.fetch_add(1, Ordering::Relaxed);
    let temp_path = project_local_dir.join(format!(".{name}-{}-{seq}.tmp", std::process::id()));
    let mut temp = create_private_file(&temp_path)?;
    let write = (|| -> io::Result<()> {
        temp.write_all(bytes)?;
        temp.sync_all()?;
        drop(temp);
        fs::rename(&temp_path, &path)
    })();
    if write.is_err() {
        let _ = fs::remove_file(temp_path);
    }
    write
}

/// Refuse symlinked directories and explicit parent traversal. The profile is app-owned;
/// this intentionally does not claim protection against a concurrent process with write access.
pub(crate) fn check_directory(path: &Path, create: bool) -> io::Result<()> {
    if path.as_os_str().is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "empty profile directory",
        ));
    }
    let mut built = PathBuf::new();
    for component in path.components() {
        match component {
            Component::ParentDir => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "parent traversal in profile directory",
                ));
            }
            Component::CurDir => continue,
            _ => built.push(component),
        }
        if !matches!(component, Component::Normal(_)) {
            continue;
        }
        match fs::symlink_metadata(&built) {
            Ok(metadata) if metadata.file_type().is_dir() => (),
            Ok(_) => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "profile path contains a symlink or non-directory",
                ));
            }
            Err(error) if create && error.kind() == io::ErrorKind::NotFound => {
                let builder = fs::DirBuilder::new();
                #[cfg(unix)]
                let builder = {
                    use std::os::unix::fs::DirBuilderExt;
                    let mut builder = builder;
                    builder.mode(0o700);
                    builder
                };
                match builder.create(&built) {
                    Ok(()) => (),
                    Err(error)
                        if error.kind() == io::ErrorKind::AlreadyExists
                            && fs::symlink_metadata(&built)?.file_type().is_dir() => {}
                    Err(error) => return Err(error),
                }
            }
            Err(error) => return Err(error),
        }
    }
    Ok(())
}

pub(crate) fn check_file(path: &Path) -> io::Result<()> {
    match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.file_type().is_file() => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Ok(_) => Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "profile file is a symlink or not a regular file",
        )),
        Err(error) => Err(error),
    }
}

pub(crate) fn create_private_file(path: &Path) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options.open(path)
}

/// Allocate each WebKit namespace once, rejecting malformed existing identifiers.
#[cfg(target_os = "macos")]
pub(crate) fn profile_uuid(
    dir: &Path,
    name: &str,
) -> io::Result<objc2::rc::Retained<objc2_foundation::NSUUID>> {
    use objc2_foundation::NSUUID;
    use std::io::Read;
    let path = dir.join(name);
    check_directory(dir, false)?;
    check_file(&path)?;
    match create_private_file(&path) {
        Ok(mut file) => {
            let id = NSUUID::new();
            file.write_all(&id.as_bytes())?;
            file.sync_all()?;
            Ok(id)
        }
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
            let mut file = std::fs::File::open(path)?;
            let mut bytes = [0; 16];
            file.read_exact(&mut bytes)?;
            if bytes == [0; 16] || file.metadata()?.len() != 16 {
                return Err(std::io::ErrorKind::InvalidData.into());
            }
            Ok(NSUUID::from_bytes(bytes))
        }
        Err(e) => Err(e),
    }
}
