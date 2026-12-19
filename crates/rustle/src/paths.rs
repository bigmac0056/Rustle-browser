//! App-owned runtime locations. Only the source-debug branch knows the checkout.
use crate::{AppResult, storage::check_directory};
use std::{
    fs,
    path::{Component, Path, PathBuf},
};

#[cfg(any(debug_assertions, test))]
pub(crate) fn project_root() -> &'static Path {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .parent()
        .unwrap()
}

pub(crate) fn fixture_path(name: &str) -> AppResult<PathBuf> {
    #[cfg(debug_assertions)]
    {
        Ok(project_root().join("tests").join(name))
    }
    #[cfg(not(debug_assertions))]
    {
        let _ = name;
        Err("Source fixtures are unavailable in packaged Rustle.".into())
    }
}

pub(crate) fn state_dir() -> AppResult<PathBuf> {
    #[cfg(debug_assertions)]
    {
        let key = match std::env::var("RUSTLE_STATE_KEY") {
            Ok(s) => s,
            Err(std::env::VarError::NotPresent) => "default".into(),
            Err(_) => return Err("RUSTLE_STATE_KEY must be ASCII.".into()),
        };
        if key.is_empty()
            || key.len() > 32
            || !key
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
        {
            return Err("RUSTLE_STATE_KEY requires 1–32 ASCII letters, digits, _ or -.".into());
        }
        Ok(project_root().join(".stage3-local").join("state").join(key))
    }
    #[cfg(not(debug_assertions))]
    {
        packaged_state_dir()
    }
}

#[cfg(any(target_os = "macos", not(debug_assertions)))]
pub(crate) fn packaged_state_dir() -> AppResult<PathBuf> {
    let base = platform_support()?;
    if !base.is_absolute()
        || base.parent().is_none()
        || base.components().any(|c| matches!(c, Component::ParentDir))
    {
        return Err("Система не предоставила безопасный каталог данных Rustle.".into());
    }
    Ok(base.join("Rustle"))
}

#[cfg(target_os = "macos")]
fn platform_support() -> AppResult<PathBuf> {
    use objc2_foundation::{NSFileManager, NSSearchPathDirectory, NSSearchPathDomainMask};
    let urls = NSFileManager::defaultManager().URLsForDirectory_inDomains(
        NSSearchPathDirectory::ApplicationSupportDirectory,
        NSSearchPathDomainMask::UserDomainMask,
    );
    let url = urls
        .firstObject()
        .ok_or("Не найден пользовательский Application Support.")?;
    let path = url
        .path()
        .ok_or("Не удалось прочитать путь Application Support.")?;
    Ok(PathBuf::from(path.to_string()))
}

#[cfg(all(not(debug_assertions), target_os = "windows"))]
#[allow(unsafe_code)]
fn platform_support() -> AppResult<PathBuf> {
    use std::os::windows::ffi::OsStringExt;
    use windows::Win32::{
        System::Com::CoTaskMemFree,
        UI::Shell::{FOLDERID_LocalAppData, KF_FLAG_DEFAULT, SHGetKnownFolderPath},
    };
    // SAFETY: The API returns an owned, NUL-terminated buffer allocated with the
    // COM task allocator. Copy it before freeing; no user/environment path is
    // accepted from the working directory or executable location.
    unsafe {
        let p = SHGetKnownFolderPath(&FOLDERID_LocalAppData, KF_FLAG_DEFAULT, None)
            .map_err(|_| "Не найден пользовательский LocalAppData.")?;
        if p.is_null() {
            return Err("Не найден пользовательский LocalAppData.".into());
        }
        let path = std::ffi::OsString::from_wide(p.as_wide());
        CoTaskMemFree(Some(p.0.cast()));
        Ok(PathBuf::from(path))
    }
}

// XDG paths are supplied by the launching user. Never resolve a relative path
// against the binary, checkout or working directory. check_directory additionally
// rejects symlinks when the store is opened and creates new components mode 0700.
#[cfg(any(all(target_os = "linux", not(debug_assertions)), all(test, unix)))]
fn linux_data_base(xdg: Option<&Path>, home: Option<&Path>) -> AppResult<PathBuf> {
    let safe = |p: &&Path| {
        p.is_absolute()
            && p.parent().is_some()
            && !p.components().any(|c| matches!(c, Component::ParentDir))
    };
    xdg.filter(safe)
        .map(Path::to_owned)
        .or_else(|| home.filter(safe).map(|p| p.join(".local/share")))
        .ok_or_else(|| {
            "Для данных Rustle нужен безопасный абсолютный XDG_DATA_HOME или HOME.".into()
        })
}

#[cfg(all(target_os = "linux", not(debug_assertions)))]
fn platform_support() -> AppResult<PathBuf> {
    let xdg = std::env::var_os("XDG_DATA_HOME").map(PathBuf::from);
    let home = std::env::var_os("HOME").map(PathBuf::from);
    linux_data_base(xdg.as_deref(), home.as_deref())
}

#[cfg(all(
    not(debug_assertions),
    not(any(target_os = "macos", target_os = "windows", target_os = "linux"))
))]
fn platform_support() -> AppResult<PathBuf> {
    Err("Пакетный режим Rustle недоступен на этой платформе.".into())
}

pub(crate) fn download_base(state: &Path, isolated: bool) -> PathBuf {
    // Linux uses its own state in both build modes: two debug QA keys must
    // not share downloaded files. Preserve existing other-platform debug paths.
    #[cfg(all(debug_assertions, not(target_os = "linux")))]
    if !isolated {
        return project_root().join(".stage2-local");
    }
    #[cfg(any(not(debug_assertions), target_os = "linux"))]
    let _ = isolated;
    state.to_owned()
}

/// Explicit isolated package test root only. Never follow a symlink, use the
/// default user state or reuse an existing directory with unrelated files.
pub(crate) fn release_qa_dir(path: &Path) -> AppResult<PathBuf> {
    let named = path.file_name().and_then(|s| s.to_str()).is_some_and(|s| {
        s.starts_with("qa-release-")
            && s.len() > 11
            && s.len() <= 80
            && s.bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
    });
    if !named || !path.is_absolute() || path.components().any(|c| matches!(c, Component::ParentDir))
    {
        return Err("Release smoke requires an absolute qa-release-* directory.".into());
    }
    let parent = path
        .parent()
        .ok_or("Release smoke requires a parent directory.")?;
    check_directory(parent, false)
        .map_err(|_| "Release smoke parent must already exist and not be a symlink.")?;
    match fs::symlink_metadata(path) {
        Ok(m) => {
            if !m.file_type().is_dir() {
                return Err("Release smoke target is not a directory.".into());
            }
            check_directory(path, false)?;
            if fs::read_dir(path)?.next().is_some() {
                return Err("Release smoke requires an unused empty directory.".into());
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => check_directory(path, true)?,
        Err(_) => return Err("Release smoke directory unavailable.".into()),
    }
    Ok(path.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(unix)]
    #[test]
    fn xdg_data_uses_only_absolute_paths_and_never_cwd() {
        let home = Path::new("/home/fixture");
        let xdg = Path::new("/run/fixture/data");
        assert_eq!(linux_data_base(Some(xdg), None).unwrap(), xdg);
        assert_eq!(linux_data_base(Some(xdg), Some(home)).unwrap(), xdg);
        for invalid in ["", ".", "relative", "/", "/data/../somewhere"] {
            assert_eq!(
                linux_data_base(Some(Path::new(invalid)), Some(home)).unwrap(),
                home.join(".local/share")
            );
            assert!(linux_data_base(None, Some(Path::new(invalid))).is_err());
        }
        assert!(linux_data_base(None, None).is_err());
    }
    #[test]
    fn release_qa_path_fails_closed_for_relative_and_wrong_names() {
        assert!(release_qa_dir(Path::new("qa-release-relative")).is_err());
        assert!(release_qa_dir(&project_root().join("target")).is_err());
        assert!(release_qa_dir(&project_root().join("target/../qa-release-escape")).is_err());
    }
}
