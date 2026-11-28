use super::DestinationCheck;
use crate::model::MAX_SAFE_JSON_INTEGER;
use serde::Serialize;
use std::{
    collections::{HashMap, HashSet},
    fs,
    io::ErrorKind,
    path::{Path, PathBuf},
};

#[derive(Clone, Debug, Serialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub(crate) enum Storage {
    Available {
        free_bytes: u64,
        #[serde(skip_serializing_if = "Option::is_none")]
        volume: Option<String>,
    },
    Disconnected,
    Missing,
    NotDirectory,
    ReadOnly,
    Inaccessible,
    Unknown,
}

#[derive(Serialize)]
pub(crate) struct Location {
    path: PathBuf,
    #[serde(flatten)]
    storage: Storage,
}

#[tauri::command]
pub(crate) async fn check_download_destination(
    destination: String,
    require_existing: bool,
) -> Result<Storage, String> {
    tauri::async_runtime::spawn_blocking(move || {
        inspect_destination(Path::new(&destination), require_existing)
    })
    .await
    .map_err(|_| "保存位置检查中断。".into())
}

pub(crate) fn inspect_destination(path: &Path, require_existing: bool) -> Storage {
    inspect(path, require_existing, &mut HashMap::new())
}

pub(crate) fn inspect_all<'a>(
    paths: impl IntoIterator<Item = &'a Path>,
    require_existing: bool,
) -> Vec<Location> {
    let mut seen = HashSet::new();
    let mut mounts = HashMap::new();
    paths
        .into_iter()
        .filter(|path| seen.insert(*path))
        .map(|path| Location {
            path: path.to_path_buf(),
            storage: inspect(path, require_existing, &mut mounts),
        })
        .collect()
}

fn inspect(path: &Path, require_existing: bool, cache: &mut HashMap<PathBuf, Storage>) -> Storage {
    if !path.is_absolute() {
        return Storage::Inaccessible;
    }
    if DestinationCheck::for_path(path, false).is_some_and(|check| !check.available()) {
        return Storage::Disconnected;
    }
    // Automatically grouped destinations may not be created yet. Check the closest
    // existing directory so an unopened plan never needs to write to the disk.
    for directory in path.ancestors() {
        match fs::metadata(directory) {
            Ok(info) if !info.is_dir() => return Storage::NotDirectory,
            Ok(info) => {
                return cache
                    .entry(directory.to_path_buf())
                    .or_insert_with(|| filesystem(directory, &info))
                    .clone();
            }
            Err(error) if error.kind() == ErrorKind::NotADirectory => return Storage::NotDirectory,
            Err(error) if error.kind() == ErrorKind::NotFound => {
                if require_existing || fs::symlink_metadata(directory).is_ok() {
                    return Storage::Missing;
                }
            }
            Err(_) => return Storage::Inaccessible,
        }
    }
    Storage::Unknown
}

fn available(free_bytes: u64, volume: Option<String>) -> Storage {
    Storage::Available {
        free_bytes: free_bytes.min(MAX_SAFE_JSON_INTEGER),
        volume,
    }
}

#[cfg(target_os = "macos")]
fn filesystem(directory: &Path, info: &fs::Metadata) -> Storage {
    use std::{
        ffi::CString,
        mem::MaybeUninit,
        os::unix::{ffi::OsStrExt, fs::MetadataExt},
    };

    let Ok(path) = CString::new(directory.as_os_str().as_bytes()) else {
        return Storage::Inaccessible;
    };
    let mut stat = MaybeUninit::<libc::statfs>::uninit();
    // statfs initializes the buffer on success and reads the NUL-terminated path.
    if unsafe { libc::statfs(path.as_ptr(), stat.as_mut_ptr()) } != 0 {
        return Storage::Unknown;
    }
    let stat = unsafe { stat.assume_init() };
    if stat.f_flags & libc::MNT_RDONLY as u32 != 0 {
        return Storage::ReadOnly;
    }
    if stat.f_bavail == u64::MAX {
        return Storage::Unknown;
    }
    available(
        stat.f_bavail.saturating_mul(u64::from(stat.f_bsize)),
        Some(info.dev().to_string()),
    )
}

#[cfg(target_os = "linux")]
fn filesystem(directory: &Path, info: &fs::Metadata) -> Storage {
    use std::{
        ffi::CString,
        mem::MaybeUninit,
        os::unix::{ffi::OsStrExt, fs::MetadataExt},
    };

    let Ok(path) = CString::new(directory.as_os_str().as_bytes()) else {
        return Storage::Inaccessible;
    };
    let mut stat = MaybeUninit::<libc::statvfs>::uninit();
    // statvfs initializes the buffer on success and reads the NUL-terminated path.
    if unsafe { libc::statvfs(path.as_ptr(), stat.as_mut_ptr()) } != 0 {
        return Storage::Unknown;
    }
    let stat = unsafe { stat.assume_init() };
    if stat.f_flag & libc::ST_RDONLY != 0 {
        return Storage::ReadOnly;
    }
    available(
        (stat.f_bavail as u64).saturating_mul(stat.f_frsize as u64),
        Some(info.dev().to_string()),
    )
}

#[cfg(target_os = "windows")]
fn filesystem(directory: &Path, _: &fs::Metadata) -> Storage {
    use std::{os::windows::ffi::OsStrExt, ptr::null_mut};
    use windows_sys::Win32::{
        Storage::FileSystem::{GetDiskFreeSpaceExW, GetVolumeInformationW, GetVolumePathNameW},
        System::SystemServices::FILE_READ_ONLY_VOLUME,
    };

    let Ok(path) = directory.canonicalize() else {
        return Storage::Inaccessible;
    };
    // A trailing separator also supports UNC share roots.
    let mut path: Vec<u16> = path.as_os_str().encode_wide().collect();
    if !path.ends_with(&[u16::from(b'\\')]) {
        path.push(u16::from(b'\\'));
    }
    path.push(0);
    let mut bytes = 0;
    let mut root = vec![0u16; path.len() + 1];
    // The pointers remain valid for the calls and Win32 receives the buffer capacity.
    let volume = if unsafe {
        GetVolumePathNameW(path.as_ptr(), root.as_mut_ptr(), root.len() as u32)
    } != 0
    {
        let mut flags = 0;
        if unsafe {
            GetVolumeInformationW(
                root.as_ptr(),
                null_mut(),
                0,
                null_mut(),
                null_mut(),
                &mut flags,
                null_mut(),
                0,
            )
        } != 0
            && flags & FILE_READ_ONLY_VOLUME != 0
        {
            return Storage::ReadOnly;
        }
        root.iter()
            .position(|&unit| unit == 0)
            .map(|end| String::from_utf16_lossy(&root[..end]).to_lowercase())
    } else {
        None
    };
    if unsafe { GetDiskFreeSpaceExW(path.as_ptr(), &mut bytes, null_mut(), null_mut()) } == 0 {
        return Storage::Unknown;
    }
    available(bytes, volume)
}

#[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
fn filesystem(_: &Path, _: &fs::Metadata) -> Storage {
    Storage::Unknown
}

#[cfg(all(
    test,
    any(target_os = "macos", target_os = "linux", target_os = "windows")
))]
mod tests {
    use super::*;

    #[test]
    fn checking_grouped_paths_reads_disk_space_without_creating_directories() {
        let root = tempfile::tempdir().unwrap();
        let alpha = root.path().join("作者甲");
        let beta = root.path().join("作者乙").join("专辑");
        let result = inspect_all([alpha.as_path(), beta.as_path(), alpha.as_path()], false);
        assert_eq!(result.len(), 2);
        let [alpha_result, beta_result] = result.as_slice() else {
            unreachable!()
        };
        let Storage::Available {
            free_bytes,
            volume: Some(ref volume),
        } = alpha_result.storage
        else {
            panic!(
                "expected local disk statistics, got {:?}",
                alpha_result.storage
            );
        };
        assert!(free_bytes <= MAX_SAFE_JSON_INTEGER);
        assert!(
            matches!(beta_result.storage, Storage::Available { volume: Some(ref other), .. } if volume == other)
        );
        assert_eq!(alpha_result.path, alpha);
        assert!(!alpha.exists() && !beta.exists());
        assert!(matches!(
            inspect(&alpha, true, &mut HashMap::new()),
            Storage::Missing
        ));
    }

    #[test]
    fn existing_files_cannot_be_used_as_folders_or_ancestors() {
        let root = tempfile::tempdir().unwrap();
        let file = root.path().join("占用");
        fs::write(&file, b"file data").unwrap();
        for blocked in [file.clone(), file.join("new")] {
            assert!(matches!(
                inspect(&blocked, false, &mut HashMap::new()),
                Storage::NotDirectory
            ));
        }
        assert_eq!(fs::read(file).unwrap(), b"file data");
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn missing_external_volume_is_not_confused_with_space_on_the_boot_disk() {
        let external = Path::new("/Volumes")
            .join(uuid::Uuid::new_v4().to_string())
            .join("Media");
        assert!(matches!(
            inspect(&external, false, &mut HashMap::new()),
            Storage::Disconnected
        ));
    }

    #[cfg(target_os = "macos")]
    #[test]
    #[ignore = "requires a mounted read-only volume"]
    fn detects_mounted_read_only_volume() {
        let path =
            std::env::var_os("QD_TEST_READ_ONLY_VOLUME").expect("path to a read-only disk image");
        assert!(matches!(
            inspect(Path::new(&path), true, &mut HashMap::new()),
            Storage::ReadOnly
        ));
    }
}
