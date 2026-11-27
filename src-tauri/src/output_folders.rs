use crate::{advanced::TaskFolderStyle, engine::safe_component, model::Task};
use std::{
    collections::{HashMap, HashSet},
    fs,
    io::{self, ErrorKind},
    path::{Path, PathBuf},
};

pub(crate) mod storage;

const OWNER_PREFIX: &str = ".quickdownload-owner-";
pub(crate) const DESTINATION_UNAVAILABLE: &str = "保存位置暂不可用。请重新连接磁盘或恢复文件夹。";

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub(crate) enum DestinationCheck {
    Directory(PathBuf),
    Volume(PathBuf),
}

impl DestinationCheck {
    pub(crate) fn for_task(task: &Task) -> Option<Self> {
        Self::for_path(
            Path::new(&task.destination),
            task.require_existing_destination,
        )
    }

    fn for_path(path: &Path, require_directory: bool) -> Option<Self> {
        if require_directory {
            Some(Self::Directory(path.to_path_buf()))
        } else {
            volume_root(path).map(Self::Volume)
        }
    }

    pub(crate) fn available(&self) -> bool {
        match self {
            Self::Directory(path) => {
                volume_root(path).is_none_or(|root| volume_available(&root))
                    && path.metadata().is_ok_and(|metadata| metadata.is_dir())
            }
            Self::Volume(root) => volume_available(root),
        }
    }
}

#[cfg(target_os = "macos")]
fn volume_root(path: &Path) -> Option<PathBuf> {
    use std::path::Component;
    let volumes = Path::new("/Volumes");
    match path.strip_prefix(volumes).ok()?.components().next()? {
        Component::Normal(name) => Some(volumes.join(name)),
        _ => None,
    }
}

#[cfg(windows)]
fn volume_root(path: &Path) -> Option<PathBuf> {
    path.is_absolute().then(|| {
        path.ancestors()
            .last()
            .expect("an absolute path has a root")
            .to_path_buf()
    })
}

#[cfg(not(any(target_os = "macos", windows)))]
fn volume_root(_: &Path) -> Option<PathBuf> {
    None
}

#[cfg(target_os = "macos")]
fn volume_available(root: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    let Ok(metadata) = root.metadata() else {
        return false;
    };
    metadata.is_dir()
        && (root.parent().and_then(|parent| parent.metadata().ok())
            .is_some_and(|parent| parent.dev() != metadata.dev())
            // macOS exposes the boot volume here as a symlink to /.
            || root.canonicalize().is_ok_and(|path| path == Path::new("/")))
}

#[cfg(not(target_os = "macos"))]
fn volume_available(root: &Path) -> bool {
    root.metadata().is_ok_and(|metadata| metadata.is_dir())
}

pub(crate) fn create_destination(path: &Path) -> io::Result<()> {
    let Some(root) = volume_root(path) else {
        return fs::create_dir_all(path);
    };
    if !volume_available(&root) {
        return Err(io::Error::new(ErrorKind::NotFound, DESTINATION_UNAVAILABLE));
    }
    if !cfg!(target_os = "macos") {
        return fs::create_dir_all(path);
    }
    // Only create descendants. Recursive mkdir can otherwise recreate an unplugged mount point.
    let mut current = root.clone();
    for part in path
        .strip_prefix(root)
        .expect("volume root is an ancestor")
        .components()
    {
        current.push(part);
        match fs::create_dir(&current) {
            Ok(()) => {}
            Err(_) if current.is_dir() => {}
            Err(error) => return Err(error),
        }
    }
    Ok(())
}

#[cfg(all(test, target_os = "macos"))]
#[test]
fn macos_volume_checks_reject_an_unmounted_placeholder() {
    let temp = tempfile::tempdir().unwrap();
    let placeholder = temp.path().join("Unplugged");
    fs::create_dir(&placeholder).unwrap();
    assert!(!volume_available(&placeholder));
    let boot = temp.path().join("Boot Volume");
    std::os::unix::fs::symlink("/", &boot).unwrap();
    assert!(volume_available(&boot));
    assert_eq!(
        volume_root(Path::new("/Volumes/Project/day-1")),
        Some(PathBuf::from("/Volumes/Project"))
    );
    assert_eq!(volume_root(Path::new("/Volumes")), None);
}

pub(crate) fn is_owner_marker(name: &std::ffi::OsStr) -> bool {
    name.to_str()
        .is_some_and(|name| name.starts_with(OWNER_PREFIX))
}

fn owner_marker(task: &Task, directory: &Path) -> PathBuf {
    directory.join(format!("{OWNER_PREFIX}{}", task.id))
}

pub(crate) fn stored_name(task: &Task) -> Option<&str> {
    task.folder_name.as_deref().filter(|name| {
        Path::new(name).file_name().and_then(|value| value.to_str()) == Some(*name)
            && !name.contains(['/', '\\', ':'])
            && !name.starts_with('.')
            && !name.ends_with(['.', ' '])
    })
}

pub(crate) fn resolve_destination(path: &Path) -> PathBuf {
    path.ancestors()
        .find_map(|ancestor| {
            let existing = fs::canonicalize(ancestor).ok()?;
            let suffix = path.strip_prefix(ancestor).ok()?;
            Some(existing.join(suffix))
        })
        .unwrap_or_else(|| path.to_path_buf())
}

#[derive(Default)]
pub(crate) struct Reservations {
    parents: HashMap<PathBuf, PathBuf>,
    used: HashSet<PathBuf>,
    next_by_stem: HashMap<PathBuf, usize>,
}

impl Reservations {
    fn key(&mut self, path: &Path) -> PathBuf {
        let parent = path.parent().expect("task output has a parent path");
        let folder = path.file_name().expect("task output has a folder name");
        let parent = self.parents.entry(parent.to_owned()).or_insert_with(|| {
            let resolved = resolve_destination(parent);
            if cfg!(any(target_os = "macos", windows)) {
                PathBuf::from(resolved.to_string_lossy().to_lowercase())
            } else {
                resolved
            }
        });
        parent.join(folder.to_string_lossy().to_lowercase())
    }

    pub(crate) fn remember(&mut self, path: &Path) {
        let key = self.key(path);
        self.used.insert(key);
    }

    pub(crate) fn reserve(&mut self, path: &Path) -> Result<bool, String> {
        let key = self.key(path);
        if self.used.contains(&key) {
            return Ok(false);
        }
        match fs::symlink_metadata(path) {
            Ok(_) => Ok(false),
            Err(error) if error.kind() == ErrorKind::NotFound => Ok(self.used.insert(key)),
            Err(error) => Err(format!("无法检查任务文件夹。{error}")),
        }
    }

    pub(crate) fn name(
        &mut self,
        destination: &Path,
        title: &str,
        index: Option<u32>,
        style: TaskFolderStyle,
    ) -> Result<String, String> {
        let title = safe_component(title);
        let stem = match (style, index) {
            (TaskFolderStyle::IndexTitle, Some(index)) => format!("{index:03} - {title}"),
            _ => title,
        };
        let stem_key = self.key(&destination.join(&stem));
        let start = self.next_by_stem.get(&stem_key).copied().unwrap_or(1);
        for number in start..=10_000 {
            let name = if number == 1 {
                stem.clone()
            } else {
                format!("{stem} ({number})")
            };
            if self.reserve(&destination.join(&name))? {
                self.next_by_stem.insert(stem_key, number + 1);
                return Ok(name);
            }
        }
        Err("存在太多同名任务文件夹。请选择其他保存位置。".into())
    }
}

pub(crate) fn owns(task: &Task, directory: &Path) -> bool {
    if !fs::symlink_metadata(directory).is_ok_and(|metadata| metadata.is_dir()) {
        return false;
    }
    if task.folder_name.is_none() {
        return true;
    }
    fs::symlink_metadata(owner_marker(task, directory))
        .is_ok_and(|metadata| metadata.is_file() && metadata.len() == 0)
}

pub(crate) fn mark_owned(task: &Task, staging: &Path) -> Result<(), String> {
    if owns(task, staging) {
        return Ok(());
    }
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        const FILE_ATTRIBUTE_HIDDEN: u32 = 0x2;
        options.attributes(FILE_ATTRIBUTE_HIDDEN);
    }
    options
        .open(owner_marker(task, staging))
        .and_then(|file| file.sync_all())
        .map_err(|error| format!("无法记录成品文件夹归属。{error}"))
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
pub(crate) fn rename_exclusive(source: &Path, destination: &Path) -> io::Result<()> {
    use std::{ffi::CString, os::unix::ffi::OsStrExt};
    let source = CString::new(source.as_os_str().as_bytes())?;
    let destination = CString::new(destination.as_os_str().as_bytes())?;
    // Both paths remain alive and nul-terminated for the synchronous call.
    #[cfg(target_os = "macos")]
    let result =
        unsafe { libc::renamex_np(source.as_ptr(), destination.as_ptr(), libc::RENAME_EXCL) };
    #[cfg(target_os = "linux")]
    let result = unsafe {
        libc::renameat2(
            libc::AT_FDCWD,
            source.as_ptr(),
            libc::AT_FDCWD,
            destination.as_ptr(),
            libc::RENAME_NOREPLACE,
        )
    };
    if result == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

#[cfg(windows)]
pub(crate) fn rename_exclusive(source: &Path, destination: &Path) -> io::Result<()> {
    use std::{iter::once, os::windows::ffi::OsStrExt};

    #[link(name = "kernel32")]
    extern "system" {
        fn MoveFileW(source: *const u16, destination: *const u16) -> i32;
    }

    let source = source.canonicalize()?;
    let destination = destination
        .parent()
        .expect("task output parent")
        .canonicalize()?
        .join(destination.file_name().expect("task output folder name"));
    let wide = |path: &Path| {
        path.as_os_str()
            .encode_wide()
            .chain(once(0))
            .collect::<Vec<_>>()
    };
    let source = wide(&source);
    let destination = wide(&destination);
    // MoveFileW leaves any existing destination in place.
    if unsafe { MoveFileW(source.as_ptr(), destination.as_ptr()) } != 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

#[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
pub(crate) fn rename_exclusive(_: &Path, _: &Path) -> io::Result<()> {
    Err(io::Error::new(
        ErrorKind::Unsupported,
        "该系统不支持独占改名",
    ))
}
