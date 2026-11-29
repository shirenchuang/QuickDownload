use crate::{output_folders, output_inventory};
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::{Cursor, ErrorKind, Read, Write},
    path::{Path, PathBuf},
    sync::Mutex,
};
use tempfile::TempDir;
use zip::{write::SimpleFileOptions, CompressionMethod, ZipWriter};

pub(crate) const ARCHIVE_NAME: &str = "QuickDownload-Browser-Extension.zip";
const FOLDER: &str = "QuickDownload-Browser-Extension";
const MANIFEST: &[u8] = include_bytes!("browser-extension/manifest.json");
const WRITE_ERROR: &str = "无法准备浏览器扩展文件夹。";
const BACKUP_PREFIX: &str = "QuickDownload-扩展备份-";
// Digest of the packaged 1.6.0 files in FILES order, including their names and lengths.
const PREVIOUS_BUNDLE: &str = "347b94f480b90d69ffb59bc7060157f76510e635c85660bea889fb0cbc6ea2a0";
const UNRECOGNIZED: &str =
    "无法确认这份扩展是 QuickDownload 1.6 的原版文件。请选择原扩展文件夹，或准备新版扩展。";
static UPDATE_LOCK: Mutex<()> = Mutex::new(());

const FILES: &[(&str, &[u8])] = &[
    ("manifest.json", MANIFEST),
    (
        "background.js",
        include_bytes!("browser-extension/background.js"),
    ),
    ("links.js", include_bytes!("browser-extension/links.js")),
    (
        "creator-works.js",
        include_bytes!("browser-extension/creator-works.js"),
    ),
    ("douyin.js", include_bytes!("browser-extension/douyin.js")),
    ("media.js", include_bytes!("browser-extension/media.js")),
    ("popup.html", include_bytes!("browser-extension/popup.html")),
    ("popup.js", include_bytes!("browser-extension/popup.js")),
    ("popup.css", include_bytes!("browser-extension/popup.css")),
    (
        "icon-32.png",
        include_bytes!("browser-extension/icon-32.png"),
    ),
    (
        "icon-128.png",
        include_bytes!("browser-extension/icon-128.png"),
    ),
];

pub(crate) fn version() -> Result<String, String> {
    let manifest: serde_json::Value = serde_json::from_slice(MANIFEST).map_err(|_| WRITE_ERROR)?;
    manifest["version"]
        .as_str()
        .filter(|version| {
            !version.is_empty()
                && version
                    .bytes()
                    .all(|byte| byte.is_ascii_digit() || byte == b'.')
        })
        .map(str::to_owned)
        .ok_or_else(|| WRITE_ERROR.into())
}

fn stage_package(parent: &Path) -> Result<TempDir, String> {
    let directory = tempfile::Builder::new()
        .prefix(".extension-")
        .tempdir_in(parent)
        .map_err(|_| WRITE_ERROR)?;
    for &(name, bytes) in FILES {
        fs::write(directory.path().join(name), bytes).map_err(|_| WRITE_ERROR)?;
    }
    Ok(directory)
}

pub(crate) fn prepare(data: &Path) -> Result<PathBuf, String> {
    let version = version()?;
    let root = data.join("browser-extensions");
    fs::create_dir_all(&root).map_err(|_| WRITE_ERROR)?;
    output_inventory::check_directory(&root, true).map_err(|_| WRITE_ERROR)?;
    let mut staging = None;
    for index in 1..=100 {
        let name = if index == 1 {
            format!("{FOLDER}-{version}")
        } else {
            format!("{FOLDER}-{version} ({index})")
        };
        let destination = root.join(name);
        match fs::symlink_metadata(&destination) {
            Ok(metadata) if metadata.is_dir() && is_prepared(&destination) => {
                return Ok(destination)
            }
            Ok(_) => continue,
            Err(error) if error.kind() == ErrorKind::NotFound => {}
            Err(_) => return Err(WRITE_ERROR.into()),
        }
        if staging.is_none() {
            staging = Some(stage_package(&root)?);
        }
        let directory = staging.as_ref().expect("staged extension");
        match output_folders::rename_exclusive(directory.path(), &destination) {
            Ok(()) => return Ok(destination),
            Err(_) if fs::symlink_metadata(&destination).is_ok() => {
                if is_prepared(&destination) {
                    return Ok(destination);
                }
            }
            Err(_) => return Err(WRITE_ERROR.into()),
        }
    }
    Err("扩展文件夹已有太多同名项目，请清理本机扩展目录后再试。".into())
}

fn bundle_digest(directory: &Path) -> Option<String> {
    const FILE_LIMIT: u64 = 64 * 1024;
    output_inventory::check_directory(directory, true).ok()?;
    for entry in fs::read_dir(directory).ok()? {
        let entry = entry.ok()?;
        let name = entry.file_name();
        let name = name.to_str()?;
        if !FILES.iter().any(|(expected, _)| *expected == name)
            && !matches!(name, ".DS_Store" | "Thumbs.db" | "desktop.ini")
        {
            return None;
        }
    }
    let mut hash = Sha256::new();
    for &(name, _) in FILES {
        let path = directory.join(name);
        let info = fs::symlink_metadata(&path).ok()?;
        if !info.is_file() || info.len() > FILE_LIMIT {
            return None;
        }
        let mut content = Vec::new();
        fs::File::open(path)
            .ok()?
            .take(FILE_LIMIT + 1)
            .read_to_end(&mut content)
            .ok()?;
        if content.len() as u64 != info.len() {
            return None;
        }
        hash.update(name.as_bytes());
        hash.update(info.len().to_be_bytes());
        hash.update(&content);
    }
    Some(hex::encode(hash.finalize()))
}

pub(crate) struct Update {
    pub(crate) folder: PathBuf,
    pub(crate) backup: Option<PathBuf>,
}

pub(crate) fn update(folder: &Path) -> Result<Update, String> {
    update_verified(folder, PREVIOUS_BUNDLE)
}

fn update_verified(folder: &Path, previous: &str) -> Result<Update, String> {
    let _guard = UPDATE_LOCK.lock().map_err(|_| "扩展更新中断，请重试。")?;
    let mut folder = folder.to_owned();
    if !folder.is_absolute() || folder.file_name().is_none() {
        return Err("请选择浏览器已加载的扩展文件夹。".into());
    }
    if is_prepared(&folder) {
        return Ok(Update {
            folder,
            backup: None,
        });
    }
    if bundle_digest(&folder).as_deref() != Some(previous) {
        return Err(UNRECOGNIZED.into());
    }
    let name = folder.file_name().unwrap().to_owned();
    let parent = folder.parent().unwrap();
    if parent
        .file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| name.starts_with(BACKUP_PREFIX))
    {
        let restored = parent.parent().ok_or(UNRECOGNIZED)?.join(&name);
        output_folders::rename_exclusive(&folder, &restored)
            .map_err(|_| "原扩展文件夹已存在或无法恢复。请选择浏览器已加载的文件夹。")?;
        folder = restored;
    }
    let parent = folder.parent().unwrap();
    let staged = stage_package(parent)?;
    let backup_root = tempfile::Builder::new()
        .prefix(BACKUP_PREFIX)
        .tempdir_in(parent)
        .map_err(|_| "无法创建旧版扩展备份。")?
        .keep();
    let backup = backup_root.join(name);
    if output_folders::rename_exclusive(&folder, &backup).is_err() {
        let _ = fs::remove_dir(&backup_root);
        return Err("无法移动原扩展文件夹。请关闭扩展弹窗后重试。".into());
    }
    if bundle_digest(&backup).as_deref() == Some(previous)
        && output_folders::rename_exclusive(staged.path(), &folder).is_ok()
    {
        return Ok(Update {
            folder,
            backup: Some(backup),
        });
    }
    if output_folders::rename_exclusive(&backup, &folder).is_ok() {
        let _ = fs::remove_dir(&backup_root);
        return Err("无法更新扩展。旧版已恢复到原文件夹。".into());
    }
    Err(format!(
        "无法更新扩展。旧版已保存在 {}。可以重新选择此备份。",
        backup.display()
    ))
}

fn is_prepared(directory: &Path) -> bool {
    if output_inventory::check_directory(directory, true).is_err() {
        return false;
    }
    FILES.iter().all(|(name, content)| {
        let file = directory.join(name);
        fs::symlink_metadata(&file)
            .is_ok_and(|metadata| metadata.is_file() && metadata.len() == content.len() as u64)
            && fs::read(file).is_ok_and(|bytes| bytes == *content)
    })
}

pub(crate) fn archive() -> Result<Vec<u8>, String> {
    let mut archive = ZipWriter::new(Cursor::new(Vec::new()));
    let options = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
    let error = |detail| format!("无法创建浏览器扩展。{detail}");
    for &(name, bytes) in FILES {
        archive
            .start_file(format!("{FOLDER}/{name}"), options)
            .map_err(|err| error(err.to_string()))?;
        archive
            .write_all(bytes)
            .map_err(|err| error(err.to_string()))?;
    }
    archive
        .finish()
        .map(Cursor::into_inner)
        .map_err(|err| error(err.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn export_contains_the_installable_extension_files() {
        let bytes = archive().unwrap();
        let mut zip = zip::ZipArchive::new(Cursor::new(bytes)).unwrap();
        assert_eq!(zip.len(), FILES.len());
        for &(name, expected) in FILES {
            let mut content = Vec::new();
            zip.by_name(&format!("{FOLDER}/{name}"))
                .unwrap()
                .read_to_end(&mut content)
                .unwrap();
            assert_eq!(content, expected);
        }
    }

    #[test]
    fn prepares_the_same_installable_files_and_keeps_conflicting_contents() {
        let data = tempfile::tempdir().unwrap();
        let first = prepare(data.path()).unwrap();
        assert_eq!(prepare(data.path()).unwrap(), first);
        for &(name, expected) in FILES {
            assert_eq!(fs::read(first.join(name)).unwrap(), expected);
        }
        fs::write(first.join("manifest.json"), b"existing contents").unwrap();
        let ready = prepare(data.path()).unwrap();
        assert_ne!(ready, first);
        assert_eq!(prepare(data.path()).unwrap(), ready);
        assert_eq!(
            fs::read(first.join("manifest.json")).unwrap(),
            b"existing contents"
        );
        assert_eq!(fs::read(ready.join("manifest.json")).unwrap(), MANIFEST);
    }

    fn previous_fixture(parent: &Path) -> (PathBuf, String) {
        let folder = stage_package(parent).unwrap().keep();
        fs::write(folder.join("popup.js"), b"// prior popup bundle").unwrap();
        fs::write(folder.join(".DS_Store"), b"local Finder metadata").unwrap();
        let digest = bundle_digest(&folder).unwrap();
        (folder, digest)
    }

    #[test]
    fn replaces_an_exact_previous_bundle_in_place_and_keeps_a_backup() {
        let parent = tempfile::tempdir().unwrap();
        let (folder, digest) = previous_fixture(parent.path());
        assert!(update(&folder).is_err());
        assert!(!is_prepared(&folder));
        fs::write(folder.join("unexpected.txt"), b"user data").unwrap();
        assert!(update_verified(&folder, &digest).is_err());
        assert_eq!(
            fs::read(folder.join("unexpected.txt")).unwrap(),
            b"user data"
        );
        fs::remove_file(folder.join("unexpected.txt")).unwrap();
        let result = update_verified(&folder, &digest).unwrap();
        assert_eq!(result.folder, folder);
        assert!(is_prepared(&folder));
        let backup = result.backup.unwrap();
        assert_eq!(bundle_digest(&backup).unwrap(), digest);
        assert_eq!(
            fs::read(backup.join(".DS_Store")).unwrap(),
            b"local Finder metadata"
        );
        assert!(update(&folder).unwrap().backup.is_none());
        assert!(update_verified(&backup, &digest).is_err());
        assert!(is_prepared(&folder));
    }

    #[test]
    fn restores_an_interrupted_update_when_selecting_its_preserved_bundle() {
        let parent = tempfile::tempdir().unwrap();
        let (original, digest) = previous_fixture(parent.path());
        let backup_root = parent.path().join(format!("{BACKUP_PREFIX}interrupted"));
        fs::create_dir(&backup_root).unwrap();
        let moved = backup_root.join(original.file_name().unwrap());
        output_folders::rename_exclusive(&original, &moved).unwrap();
        let result = update_verified(&moved, &digest).unwrap();
        assert_eq!(result.folder, original);
        assert!(is_prepared(&original));
        assert_eq!(bundle_digest(&result.backup.unwrap()).unwrap(), digest);
    }

    #[test]
    #[ignore = "requires the distributed 1.6.0 extension fixture"]
    fn upgrades_the_distributed_previous_version() {
        let source = PathBuf::from(std::env::var_os("QD_TEST_LEGACY_EXTENSION").unwrap());
        let root = tempfile::tempdir().unwrap();
        let original = root.path().join("浏览器已加载的扩展");
        fs::create_dir(&original).unwrap();
        for &(name, _) in FILES {
            fs::copy(source.join(name), original.join(name)).unwrap();
        }
        let result = update(&original).unwrap();
        assert_eq!(result.folder, original);
        assert!(is_prepared(&original));
        let backup = result.backup.unwrap();
        for &(name, _) in FILES {
            assert_eq!(
                fs::read(backup.join(name)).unwrap(),
                fs::read(source.join(name)).unwrap()
            );
        }
    }
}
