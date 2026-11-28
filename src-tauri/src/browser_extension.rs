use crate::{output_folders, output_inventory};
use std::{
    fs,
    io::{Cursor, ErrorKind, Write},
    path::{Path, PathBuf},
};
use zip::{write::SimpleFileOptions, CompressionMethod, ZipWriter};

pub(crate) const ARCHIVE_NAME: &str = "QuickDownload-Browser-Extension.zip";
const FOLDER: &str = "QuickDownload-Browser-Extension";
const MANIFEST: &[u8] = include_bytes!("browser-extension/manifest.json");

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

pub(crate) fn prepare(data: &Path) -> Result<PathBuf, String> {
    const WRITE_ERROR: &str = "无法准备浏览器扩展文件夹。";
    let manifest: serde_json::Value = serde_json::from_slice(MANIFEST).map_err(|_| WRITE_ERROR)?;
    let version = manifest["version"]
        .as_str()
        .filter(|version| {
            !version.is_empty()
                && version
                    .bytes()
                    .all(|byte| byte.is_ascii_digit() || byte == b'.')
        })
        .ok_or(WRITE_ERROR)?;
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
            let directory = tempfile::Builder::new()
                .prefix(".extension-")
                .tempdir_in(&root)
                .map_err(|_| WRITE_ERROR)?;
            for &(name, bytes) in FILES {
                fs::write(directory.path().join(name), bytes).map_err(|_| WRITE_ERROR)?;
            }
            staging = Some(directory);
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
    use std::io::Read;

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
}
