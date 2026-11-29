use std::{
    fs::{self, OpenOptions},
    io::{self, BufRead, BufReader, Read, Take},
    path::Path,
};

pub(crate) fn read_json(path: &Path, label: &str, max_bytes: u64) -> Result<Vec<u8>, String> {
    if !is_json(path) {
        return Err(format!("请选择 .json {label}"));
    }
    read_file_bytes(path, max_bytes, label)
}

pub(crate) fn read_file_bytes(path: &Path, max_bytes: u64, label: &str) -> Result<Vec<u8>, String> {
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NONBLOCK);
    }
    let file = options
        .open(path)
        .map_err(|error| format!("无法读取{label}。{error}"))?;
    let metadata = file
        .metadata()
        .map_err(|error| format!("无法读取{label}。{error}"))?;
    if !metadata.is_file() {
        return Err(format!("请选择普通{label}"));
    }
    check_size(metadata.len(), label, max_bytes)?;
    let mut bytes = Vec::new();
    file.take(max_bytes + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| format!("无法读取{label}。{error}"))?;
    check_size(bytes.len() as u64, label, max_bytes)?;
    Ok(bytes)
}

pub(crate) fn bounded_json_reader(
    path: &Path,
    max_bytes: u64,
    label: &str,
    read_error: &str,
) -> Result<BufReader<Take<fs::File>>, String> {
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NONBLOCK | libc::O_NOFOLLOW);
    }
    let file = options.open(path).map_err(|_| read_error)?;
    let metadata = file.metadata().map_err(|_| read_error)?;
    if !metadata.is_file() {
        return Err(read_error.into());
    }
    check_size(metadata.len(), label, max_bytes)?;
    let mut reader = BufReader::new(file.take(max_bytes + 1));
    if reader
        .fill_buf()
        .map_err(|_| read_error)?
        .starts_with(b"\xef\xbb\xbf")
    {
        reader.consume(3);
    }
    Ok(reader)
}

pub(crate) fn write_json(path: &Path, content: &[u8], label: &str) -> Result<(), String> {
    if !path.is_absolute() || !is_json(path) {
        return Err("请选择使用 .json 扩展名的导出文件".into());
    }
    write_export(path, content, label)
}

pub(crate) fn copy_json(source: &Path, destination: &Path, label: &str) -> Result<(), String> {
    if !destination.is_absolute() || !is_json(destination) {
        return Err("请选择使用 .json 扩展名的导出文件".into());
    }
    let input = fs::File::open(source).map_err(|error| format!("无法读取{label}。{error}"))?;
    write_export(destination, input, label)
}

pub(crate) fn write_zip(path: &Path, content: &[u8], label: &str) -> Result<(), String> {
    write_with_extension(path, content, label, "zip")
}

pub(crate) fn write_csv(path: &Path, content: &[u8], label: &str) -> Result<(), String> {
    write_with_extension(path, content, label, "csv")
}

pub(crate) fn write_webloc(path: &Path, content: &[u8]) -> Result<(), String> {
    write_with_extension(path, content, "macOS 来源快捷方式", "webloc")
}

fn write_with_extension(
    path: &Path,
    content: &[u8],
    label: &str,
    extension: &str,
) -> Result<(), String> {
    if !path.is_absolute()
        || !path
            .extension()
            .is_some_and(|value| value.eq_ignore_ascii_case(extension))
    {
        return Err(format!("请选择使用 .{extension} 扩展名的导出文件"));
    }
    write_export(path, content, label)
}

fn write_export(path: &Path, mut content: impl Read, label: &str) -> Result<(), String> {
    let parent = path.parent().ok_or("无法确定导出文件夹")?;
    let replace = match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.is_file() => true,
        Ok(_) => return Err("请选择普通文件作为导出位置".into()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => false,
        Err(error) => return Err(format!("无法访问导出位置。{error}")),
    };
    let mut file = tempfile::NamedTempFile::new_in(parent)
        .map_err(|error| format!("无法创建{label}。{error}"))?;
    io::copy(&mut content, file.as_file_mut())
        .and_then(|_| file.as_file().sync_all())
        .map_err(|error| format!("无法写入{label}。{error}"))?;
    if replace {
        file.persist(path)
    } else {
        file.persist_noclobber(path)
    }
    .map_err(|error| format!("无法保存{label}。{}", error.error))?;
    Ok(())
}

pub(crate) fn check_size(bytes: u64, label: &str, max_bytes: u64) -> Result<(), String> {
    if bytes > max_bytes {
        return Err(format!(
            "{label}需小于或等于 {} MiB",
            max_bytes / (1024 * 1024)
        ));
    }
    Ok(())
}

fn is_json(path: &Path) -> bool {
    path.extension()
        .is_some_and(|extension| extension.eq_ignore_ascii_case("json"))
}
