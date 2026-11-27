use crate::{engine::safe_component, history_export::csv_row, model::Chapter};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    fs,
    io::{self, Write},
    path::Path,
};
use tauri::{AppHandle, WebviewWindow};
use tokio::sync::watch;

pub(crate) const LIMIT: usize = 150;
pub(crate) const SOURCE_FIELDS: &str = r#"{"duration":%(duration|null)j,"chapters":%(chapters.:150.{title,start_time,end_time}|null)j}"#;
pub(crate) const REPORT_PREFIX: &str = "QD_CHAPTERS ";
pub(crate) const NO_END: &str = "有章节缺少结束时间。请选择 TXT 或 CSV 格式。";
pub(crate) const NO_SOURCE_CHAPTERS: &str = "来源没有提供可保存的章节时间。";

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Format {
    Txt,
    Csv,
    Srt,
}

impl Format {
    pub(crate) fn extension(self) -> &'static str {
        match self {
            Self::Txt => "txt",
            Self::Csv => "csv",
            Self::Srt => "srt",
        }
    }
}

pub(crate) fn source_chapters(document: &Value) -> Vec<Chapter> {
    document["chapters"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|entry| {
            let start = entry["start_time"].as_f64()?;
            milliseconds(start)?;
            let end = entry["end_time"]
                .as_f64()
                .filter(|value| *value > start && milliseconds(*value).is_some());
            Some(Chapter {
                title: title(entry["title"].as_str().unwrap_or_default()),
                start,
                end,
            })
        })
        .take(LIMIT)
        .collect()
}

pub(crate) fn source_contents(document: &Value, format: Format) -> Result<Vec<u8>, &'static str> {
    let chapters = source_chapters(document);
    if chapters.is_empty() {
        return Err(NO_SOURCE_CHAPTERS);
    }
    render(chapters, document["duration"].as_f64(), format).map_err(|_| NO_END)
}

pub(crate) fn sidecar_name(format: Format, ascii: bool) -> String {
    let stem = if ascii {
        "source-chapters"
    } else {
        "来源章节"
    };
    format!("{stem}.{}", format.extension())
}

pub(crate) fn write_sidecar(
    directory: &Path,
    source: &Value,
    format: Format,
    ascii: bool,
) -> Result<Option<&'static str>, String> {
    let path = directory.join(sidecar_name(format, ascii));
    let contents = source_contents(source, format);
    let existing = match fs::symlink_metadata(&path) {
        Ok(metadata) if metadata.is_file() => true,
        Ok(_) => return Err("来源章节的保存位置已被占用。".into()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => false,
        Err(error) => return Err(format!("无法检查来源章节文件。{error}")),
    };
    match contents {
        Ok(contents) => save(&path, &contents, existing)
            .map(|()| None)
            .map_err(|error| format!("无法保存来源章节。{error}")),
        Err(reason) => {
            if existing {
                fs::remove_file(path).map_err(|error| format!("无法清理旧章节文件。{error}"))?;
            }
            Ok(Some(reason))
        }
    }
}

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Source {
    Online,
    File,
}

fn milliseconds(seconds: f64) -> Option<u64> {
    let value = (seconds * 1000.0).round();
    (seconds >= 0.0 && value.is_finite() && value <= (1_u64 << 53) as f64 - 1.0)
        .then_some(value as u64)
}

fn timestamp(milliseconds: u64, separator: char) -> String {
    let seconds = milliseconds / 1000;
    format!(
        "{:02}:{:02}:{:02}{separator}{:03}",
        seconds / 3600,
        seconds / 60 % 60,
        seconds % 60,
        milliseconds % 1000,
    )
}

pub(crate) fn title(value: &str) -> String {
    let clean: String = value
        .chars()
        .take(200)
        .map(|character| {
            if character.is_control() {
                ' '
            } else {
                character
            }
        })
        .collect();
    let clean = clean.trim();
    if clean.is_empty() {
        "未命名章节".into()
    } else {
        clean.into()
    }
}

fn render(
    chapters: Vec<Chapter>,
    duration: Option<f64>,
    format: Format,
) -> Result<Vec<u8>, String> {
    if chapters.is_empty() || chapters.len() > LIMIT {
        return Err(format!("可导出 1 到 {LIMIT} 个章节。"));
    }
    let mut entries: Vec<_> = chapters
        .iter()
        .filter_map(|chapter| {
            let start = milliseconds(chapter.start)?;
            Some((
                start,
                chapter.end.and_then(milliseconds),
                title(&chapter.title),
            ))
        })
        .collect();
    if entries.len() != chapters.len() {
        return Err("章节开始时间无效，请重新读取媒体。".into());
    }
    entries.sort_by_key(|entry| entry.0);
    let mut output = Vec::new();
    if matches!(format, Format::Csv) {
        output.extend_from_slice(b"\xef\xbb\xbf");
        csv_row(
            &mut output,
            &[
                "序号",
                "标题",
                "开始时间",
                "结束时间",
                "开始毫秒",
                "结束毫秒",
            ],
        )
        .map_err(|error| error.to_string())?;
    }
    for (index, (start, end, title)) in entries.iter().enumerate() {
        let end = end
            .filter(|end| end > start)
            .or_else(|| {
                entries
                    .get(index + 1)
                    .map(|entry| entry.0)
                    .filter(|next| next > start)
            })
            .or_else(|| {
                duration
                    .and_then(milliseconds)
                    .filter(|duration| duration > start)
            });
        let row = index + 1;
        let written = match format {
            Format::Txt => writeln!(output, "{} {title}", timestamp(*start, '.')),
            Format::Csv => csv_row(
                &mut output,
                &[
                    &row.to_string(),
                    title,
                    &timestamp(*start, '.'),
                    &end.map(|end| timestamp(end, '.')).unwrap_or_default(),
                    &start.to_string(),
                    &end.map(|end| end.to_string()).unwrap_or_default(),
                ],
            ),
            Format::Srt => {
                let end = end.ok_or(NO_END)?;
                let title = title
                    .replace('&', "&amp;")
                    .replace('<', "&lt;")
                    .replace('>', "&gt;");
                writeln!(
                    output,
                    "{row}\n{} --> {}\n{title}\n",
                    timestamp(*start, ','),
                    timestamp(end, ',')
                )
            }
        };
        written.map_err(|error| error.to_string())?;
    }
    Ok(output)
}

fn save(path: &Path, contents: &[u8], replace: bool) -> io::Result<()> {
    let directory = path
        .parent()
        .ok_or_else(|| io::Error::other("无法确定导出文件夹"))?;
    let mut temp = tempfile::NamedTempFile::new_in(directory)?;
    temp.write_all(contents)?;
    temp.as_file().sync_all()?;
    if replace {
        temp.persist(path)
    } else {
        temp.persist_noclobber(path)
    }
    .map_err(|error| error.error)?;
    Ok(())
}

#[tauri::command]
pub(crate) async fn export_chapter_timeline(
    app: AppHandle,
    window: WebviewWindow,
    chapters: Vec<Chapter>,
    duration: Option<f64>,
    name: String,
    source: Source,
    format: Format,
) -> Result<bool, String> {
    let contents = render(chapters, duration, format)?;
    let extension = format.extension();
    let suffix = match source {
        Source::Online => "来源章节",
        Source::File => "成品章节",
    };
    let file_name = format!("{} - {suffix}.{extension}", safe_component(&name));
    let (_active, mut cancel) = watch::channel(false);
    let Some(path) = crate::merge_history_command::select_new_output(
        &app,
        &window,
        None,
        "保存章节时间表",
        file_name,
        extension,
        &mut cancel,
    )
    .await?
    else {
        return Ok(false);
    };
    tauri::async_runtime::spawn_blocking(move || save(&path, &contents, false))
        .await
        .map_err(|error| format!("无法导出章节时间表。{error}"))?
        .map_err(|error| format!("无法保存章节时间表。{error}"))?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, path::PathBuf, process::Command};

    fn chapter(title: &str, start: f64, end: Option<f64>) -> Chapter {
        Chapter {
            title: title.into(),
            start,
            end,
        }
    }

    #[test]
    fn chapter_exports_sort_times_escape_cells_and_handle_an_unknown_end() {
        let chapters = vec![
            chapter("后记", 3600.024, None),
            chapter("=SUM(1,2)\"\n开场", 1.267, None),
        ];
        let text = String::from_utf8(render(chapters.clone(), None, Format::Txt).unwrap()).unwrap();
        assert_eq!(text, "00:00:01.267 =SUM(1,2)\" 开场\n01:00:00.024 后记\n");
        let csv = render(chapters.clone(), None, Format::Csv).unwrap();
        assert!(csv.starts_with(b"\xef\xbb\xbf"));
        let mut csv = csv::Reader::from_reader(&csv[3..]);
        let rows = csv.records().collect::<Result<Vec<_>, _>>().unwrap();
        assert_eq!(&rows[0][1], "'=SUM(1,2)\" 开场");
        assert_eq!(&rows[0][4], "1267");
        assert_eq!(&rows[0][5], "3600024");
        assert_eq!(&rows[1][5], "");
        assert!(render(chapters.clone(), None, Format::Srt)
            .unwrap_err()
            .contains("缺少结束时间"));
        let srt = String::from_utf8(render(chapters, Some(3601.0), Format::Srt).unwrap()).unwrap();
        assert!(srt.contains("00:00:01,267 --> 01:00:00,024"));
        assert!(srt.contains("01:00:00,024 --> 01:00:01,000"));
        assert!(render(vec![chapter("无效", -1.0, None)], None, Format::Txt).is_err());

        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("已存在.srt");
        fs::write(&path, b"existing file").unwrap();
        assert!(save(&path, srt.as_bytes(), false).is_err());
        assert_eq!(fs::read(&path).unwrap(), b"existing file");
        assert_eq!(fs::read_dir(folder.path()).unwrap().count(), 1);
    }

    #[tokio::test]
    #[ignore = "requires bundled FFmpeg and ffprobe"]
    async fn detects_chapters_in_mkv_and_mp4_and_generates_readable_srt() {
        let root = tempfile::tempdir().unwrap();
        let resources = PathBuf::from(std::env::var_os("QD_TEST_RESOURCES").unwrap());
        let tools = crate::engine::Tools::discover(&resources, root.path().join("cache"));
        let (ffmpeg, ffprobe) = tools.ffmpeg_tools().unwrap();
        let metadata = root.path().join("源章节.ffmetadata");
        fs::write(
            &metadata,
            concat!(
                ";FFMETADATA1\n",
                "[CHAPTER]\nTIMEBASE=1/1000\nSTART=0\nEND=1267\ntitle=开场\n",
                "[CHAPTER]\nTIMEBASE=1/1000\nSTART=1267\nEND=2500\ntitle=实战例子\n",
            ),
        )
        .unwrap();

        for extension in ["mkv", "mp4"] {
            let video = root.path().join(format!("已保存的课程.{extension}"));
            let output = Command::new(ffmpeg)
                .args([
                    "-v",
                    "error",
                    "-nostdin",
                    "-f",
                    "lavfi",
                    "-i",
                    "color=black:size=96x64:rate=12:duration=2.5",
                    "-f",
                    "ffmetadata",
                    "-i",
                ])
                .arg(&metadata)
                .args([
                    "-map",
                    "0:v",
                    "-map_chapters",
                    "1",
                    "-c:v",
                    "libx264",
                    "-pix_fmt",
                    "yuv420p",
                ])
                .arg(&video)
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
            let original = fs::read(&video).unwrap();
            let media = crate::history_merge::inspect_output(&video, ffprobe)
                .await
                .unwrap();
            assert_eq!(media.chapters.len(), 2, "{extension}");
            assert_eq!(media.chapters[0].title, "开场");
            assert_eq!(media.chapters[0].end, Some(1.267));
            assert_eq!(media.chapters[1].title, "实战例子");
            let subtitles = root.path().join(format!("章节-{extension}.srt"));
            save(
                &subtitles,
                &render(media.chapters, media.duration, Format::Srt).unwrap(),
                false,
            )
            .unwrap();
            let output = Command::new(ffprobe)
                .args([
                    "-v",
                    "error",
                    "-f",
                    "srt",
                    "-show_entries",
                    "packet=pts_time,duration_time",
                    "-of",
                    "json",
                ])
                .arg(&subtitles)
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
            let probe: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
            assert_eq!(probe["packets"].as_array().unwrap().len(), 2);
            assert_eq!(probe["packets"][0]["pts_time"], "0.000000");
            assert_eq!(probe["packets"][1]["pts_time"], "1.267000");
            assert_eq!(fs::read(&video).unwrap(), original);
        }
    }
}
