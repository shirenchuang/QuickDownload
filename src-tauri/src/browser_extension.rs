use std::io::{Cursor, Write};
use zip::{write::SimpleFileOptions, CompressionMethod, ZipWriter};

pub(crate) const ARCHIVE_NAME: &str = "QuickDownload-Browser-Extension.zip";
const FOLDER: &str = "QuickDownload-Browser-Extension";

const FILES: &[(&str, &[u8])] = &[
    (
        "manifest.json",
        include_bytes!("browser-extension/manifest.json"),
    ),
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
}
