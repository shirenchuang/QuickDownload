use crate::{batch_media::Progress, history_merge, track_export};
use serde::{Deserialize, Serialize};
use std::{
    collections::HashSet,
    fs::{self, File},
    io::Read,
    path::{Path, PathBuf},
};
use tokio::sync::watch;

const MAX_TIMES: usize = crate::clips::MAX_RANGES;
const PREVIEW_EDGE: u32 = 640;
const PREVIEW_BYTES: u64 = 2 * 1024 * 1024;

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Format {
    Png,
    Jpg,
    Webp,
}

impl Format {
    fn extension(self) -> &'static str {
        match self {
            Self::Png => "png",
            Self::Jpg => "jpg",
            Self::Webp => "webp",
        }
    }

    fn arguments(self) -> &'static [&'static str] {
        match self {
            Self::Png => &["-c:v", "png", "-pix_fmt", "rgba"],
            Self::Jpg => &["-c:v", "mjpeg", "-pix_fmt", "yuvj444p", "-q:v", "2"],
            Self::Webp => &["-c:v", "libwebp", "-pix_fmt", "bgra", "-quality", "90"],
        }
    }
}

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct Options {
    pub(crate) track: usize,
    format: Format,
    max_edge: Option<u32>,
}

impl Options {
    fn preview(track: usize) -> Self {
        Self {
            track,
            format: Format::Png,
            max_edge: Some(PREVIEW_EDGE),
        }
    }

    pub(crate) fn validate(self) -> Result<(), String> {
        if self
            .max_edge
            .is_some_and(|edge| !(2..=8192).contains(&edge))
        {
            return Err("画面长边尺寸无效。".into());
        }
        Ok(())
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct FrameResult {
    time: f64,
    name: Option<String>,
    open_index: Option<usize>,
    error: Option<String>,
}

#[derive(Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Receipt {
    directory: Option<String>,
    results: Vec<FrameResult>,
    cancelled: bool,
    #[serde(skip)]
    pub(crate) paths: Vec<PathBuf>,
}

pub(crate) fn validate_times(times: &[f64]) -> Result<Vec<u64>, String> {
    if !(1..=MAX_TIMES).contains(&times.len()) {
        return Err(format!("请填写 1 到 {MAX_TIMES} 个时间点。"));
    }
    let mut seen = HashSet::new();
    times
        .iter()
        .map(|time| {
            let millis = (*time * 1000.0).round();
            if !time.is_finite()
                || *time < 0.0
                || millis > crate::model::MAX_SAFE_JSON_INTEGER as f64
            {
                return Err("请填写有效的画面时间。".into());
            }
            let millis = millis as u64;
            if !seen.insert(millis) {
                return Err("请去掉重复的时间点。".into());
            }
            Ok(millis)
        })
        .collect()
}

struct Renderer<'a> {
    source: &'a Path,
    ffmpeg: &'a Path,
    options: Options,
    filters: String,
}

impl<'a> Renderer<'a> {
    async fn prepare(
        source: &'a Path,
        options: Options,
        times: &[u64],
        ffmpeg: &'a Path,
        ffprobe: &Path,
        cancel: &mut watch::Receiver<bool>,
    ) -> Result<Self, String> {
        let media = history_merge::inspect_output_cancellable(source, ffprobe, cancel).await?;
        let track = track_export::select(&media.tracks, &[options.track], "video", "视频轨")?[0];
        if times.iter().any(|ms| {
            media
                .duration
                .is_some_and(|duration| *ms as f64 / 1000.0 >= duration)
        }) {
            return Err("请把画面时间设在视频结束前。".into());
        }
        let scale = if let Some(edge) = options.max_edge {
            format!("scale=w='max(1,min({edge},iw*sar))':h='min({edge},ih)':force_original_aspect_ratio=decrease:reset_sar=1:flags=lanczos")
        } else {
            "scale=w=-1:h=ih:reset_sar=1:flags=lanczos".into()
        };
        // Bring tagged PQ/HLG footage into sRGB display range before encoding.
        let hdr = track
            .dynamic_range
            .is_some_and(|range| range.starts_with("HDR"));
        let filters = if hdr {
            format!("{scale},format=yuv444p16le,zscale=t=linear:npl=100,format=gbrpf32le,tonemap=mobius,zscale=p=bt709:t=iec61966-2-1:m=bt709:r=limited,format=yuv444p")
        } else {
            scale
        };
        Ok(Self {
            source,
            ffmpeg,
            options,
            filters,
        })
    }

    async fn render(
        &self,
        output: &Path,
        millis: u64,
        cancel: &mut watch::Receiver<bool>,
    ) -> Result<(), String> {
        let mut command = history_merge::ffmpeg_command(self.ffmpeg, true);
        let time = format!("{}.{:03}", millis / 1000, millis % 1000);
        command.args(["-ss", &time]);
        history_merge::local_input(&mut command, self.source);
        command
            .args([
                "-map",
                &format!("0:{}", self.options.track),
                "-frames:v",
                "1",
                "-vf",
                &self.filters,
            ])
            .args(self.options.format.arguments())
            .args([
                "-map_metadata",
                "-1",
                "-map_chapters",
                "-1",
                "-update",
                "1",
                "-f",
                "image2",
            ])
            .arg(output);
        let error = if self.filters.contains("tonemap") {
            "无法生成 HDR 画面。请检查当前视频轨道的色彩信息，或选择其他时间。"
        } else {
            "无法生成画面。请核对视频轨道，或选择更早的时间。"
        };
        history_merge::run(command, cancel, error).await?;
        if !fs::metadata(output).is_ok_and(|info| info.is_file() && info.len() > 0) {
            return Err("所选时间没有可保存的画面。请选择更早的时间。".into());
        }
        Ok(())
    }
}

pub(crate) async fn preview(
    source: &Path,
    track: usize,
    time: f64,
    ffmpeg: &Path,
    ffprobe: &Path,
    mut cancel: watch::Receiver<bool>,
) -> Result<Vec<u8>, String> {
    let times = validate_times(&[time])?;
    let renderer = Renderer::prepare(
        source,
        Options::preview(track),
        &times,
        ffmpeg,
        ffprobe,
        &mut cancel,
    )
    .await?;
    let work = tempfile::tempdir().map_err(|_| "无法创建画面预览临时目录。")?;
    let file = work.path().join("frame.png");
    renderer.render(&file, times[0], &mut cancel).await?;
    let mut bytes = Vec::new();
    File::open(file)
        .and_then(|file| file.take(PREVIEW_BYTES + 1).read_to_end(&mut bytes))
        .map_err(|_| "无法读取画面预览。")?;
    if bytes.len() as u64 > PREVIEW_BYTES || !bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        return Err("无法显示此画面的预览。".into());
    }
    history_merge::check_cancel(&cancel)?;
    Ok(bytes)
}

pub(crate) async fn export(
    source: &Path,
    destination: &Path,
    times: Vec<u64>,
    options: Options,
    tools: (&Path, &Path),
    mut cancel: watch::Receiver<bool>,
    progress: impl Fn(Progress),
) -> Result<Receipt, String> {
    options.validate()?;
    crate::model::validate_selected_directory(destination)?;
    let renderer =
        Renderer::prepare(source, options, &times, tools.0, tools.1, &mut cancel).await?;
    let work = track_export::work_directory(source, destination, "画面")?;
    let mut receipt = Receipt::default();
    let total = times.len();
    for (index, millis) in times.into_iter().enumerate() {
        if *cancel.borrow() {
            break;
        }
        let label = format!("画面 {:03}", index + 1);
        progress(Progress {
            finished: index,
            total,
            current: label.clone(),
        });
        let name = format!(
            "{label} - {}s{:03}.{}",
            millis / 1000,
            millis % 1000,
            options.format.extension()
        );
        let path = work.path().join(&name);
        let saved = async {
            let stage =
                tempfile::NamedTempFile::new_in(work.path()).map_err(|_| "无法准备画面文件。")?;
            renderer.render(stage.path(), millis, &mut cancel).await?;
            history_merge::check_cancel(&cancel)?;
            stage
                .persist_noclobber(&path)
                .map_err(|error| format!("无法保存画面。{}", error.error))?;
            Ok::<_, String>(())
        }
        .await;
        let time = millis as f64 / 1000.0;
        match saved {
            Ok(()) => {
                let open_index = receipt.paths.len();
                receipt.paths.push(path);
                receipt.results.push(FrameResult {
                    time,
                    name: Some(name),
                    open_index: Some(open_index),
                    error: None,
                });
            }
            Err(_) if *cancel.borrow() => break,
            Err(error) => receipt.results.push(FrameResult {
                time,
                name: None,
                open_index: None,
                error: Some(error),
            }),
        }
    }
    receipt.cancelled = *cancel.borrow() && receipt.results.len() < total;
    if !receipt.paths.is_empty() {
        receipt.directory = Some(work.keep().to_string_lossy().into_owned());
    }
    Ok(receipt)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::Tools;
    use std::process::Command;

    #[test]
    fn rejects_nonfinite_duplicate_and_negative_frame_times() {
        assert!(validate_times(&[]).is_err());
        assert!(validate_times(&[f64::INFINITY]).is_err());
        assert!(validate_times(&[-0.001]).is_err());
        assert!(validate_times(&[1.2501, 1.2502]).is_err());
        assert_eq!(
            validate_times(&[2.250, 0.0, 1.345]).unwrap(),
            [2250, 0, 1345]
        );
    }

    fn fixture(command: &mut Command) {
        let output = command.output().unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
    }

    fn pixel(ffmpeg: &Path, path: &Path) -> Vec<u8> {
        let result = Command::new(ffmpeg)
            .args(["-v", "error", "-i"])
            .arg(path)
            .args([
                "-vf",
                "scale=1:1",
                "-frames:v",
                "1",
                "-pix_fmt",
                "rgb24",
                "-f",
                "rawvideo",
                "pipe:1",
            ])
            .output()
            .unwrap();
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        result.stdout
    }

    #[test]
    #[ignore = "requires bundled FFmpeg and FFprobe"]
    fn captures_accurate_times_and_the_selected_video_track_and_keeps_completed_images_on_cancel() {
        tauri::async_runtime::block_on(async {
            let root = tempfile::tempdir().unwrap();
            let tools = Tools::discover(
                &PathBuf::from(std::env::var_os("QD_TEST_RESOURCES").unwrap()),
                root.path().join("cache"),
            );
            let (ffmpeg, ffprobe) = tools.ffmpeg_tools().unwrap();
            let source = root.path().join("双轨素材.mp4");
            fixture(
                Command::new(ffmpeg)
                    .args([
                        "-v",
                        "error",
                        "-y",
                        "-f",
                        "lavfi",
                        "-i",
                        "color=red:s=96x64:r=10:d=1",
                        "-f",
                        "lavfi",
                        "-i",
                        "color=blue:s=96x64:r=10:d=1",
                        "-f",
                        "lavfi",
                        "-i",
                        "color=lime:s=96x64:r=10:d=2",
                        "-filter_complex",
                        "[0:v][1:v]concat=n=2:v=1:a=0[v]",
                        "-map",
                        "[v]",
                        "-map",
                        "2:v",
                        "-c:v",
                        "libx264",
                        "-g",
                        "100",
                        "-sc_threshold",
                        "0",
                        "-preset",
                        "ultrafast",
                        "-disposition:v:0",
                        "0",
                        "-disposition:v:1",
                        "default",
                    ])
                    .arg(&source),
            );
            let original = fs::read(&source).unwrap();
            let (_keep, signal) = watch::channel(false);
            let bytes = preview(&source, 1, 0.2, ffmpeg, ffprobe, signal.clone())
                .await
                .unwrap();
            assert_eq!(&bytes[16..24], &[0, 0, 0, 96, 0, 0, 0, 64]);
            let preview_path = root.path().join("preview.png");
            fs::write(&preview_path, &bytes).unwrap();
            let green = pixel(ffmpeg, &preview_path);
            assert!(
                green[1] > 200 && green[0] < 40 && green[2] < 40,
                "{green:?}"
            );
            assert!(preview(&source, 99, 0.0, ffmpeg, ffprobe, signal.clone())
                .await
                .is_err());
            assert!(preview(&source, 0, 2.0, ffmpeg, ffprobe, signal.clone())
                .await
                .is_err());

            let options = Options {
                track: 0,
                format: Format::Png,
                max_edge: Some(48),
            };
            let output = export(
                &source,
                root.path(),
                vec![1250, 250],
                options,
                (ffmpeg, ffprobe),
                signal,
                |_| {},
            )
            .await
            .unwrap();
            assert_eq!(output.paths.len(), 2);
            assert_eq!(output.results[0].time, 1.250);
            assert_eq!(output.results[1].time, 0.250);
            let blue = pixel(ffmpeg, &output.paths[0]);
            let red = pixel(ffmpeg, &output.paths[1]);
            assert!(blue[2] > 200 && blue[0] < 40 && blue[1] < 40, "{blue:?}");
            assert!(red[0] > 200 && red[1] < 40 && red[2] < 40, "{red:?}");
            let resized = fs::read(&output.paths[0]).unwrap();
            assert_eq!(&resized[16..24], &[0, 0, 0, 48, 0, 0, 0, 32]);

            let (stop, signal) = watch::channel(false);
            let jpeg = Options {
                track: 0,
                format: Format::Jpg,
                max_edge: None,
            };
            let partial = export(
                &source,
                root.path(),
                vec![0, 250],
                jpeg,
                (ffmpeg, ffprobe),
                signal,
                |progress| {
                    if progress.finished == 1 {
                        stop.send_replace(true);
                    }
                },
            )
            .await
            .unwrap();
            assert!(partial.cancelled);
            assert_eq!(partial.paths.len(), 1);
            assert!(fs::read(&partial.paths[0])
                .unwrap()
                .starts_with(&[0xff, 0xd8, 0xff]));
            assert_eq!(fs::read_dir(partial.directory.unwrap()).unwrap().count(), 1);
            assert_eq!(fs::read(&source).unwrap(), original);
        });
    }

    #[test]
    #[ignore = "requires bundled FFmpeg with x265, zscale and WebP"]
    fn previews_pq_and_hlg_and_exports_webp() {
        tauri::async_runtime::block_on(async {
            let root = tempfile::tempdir().unwrap();
            let tools = Tools::discover(
                &PathBuf::from(std::env::var_os("QD_TEST_RESOURCES").unwrap()),
                root.path().join("cache"),
            );
            let (ffmpeg, ffprobe) = tools.ffmpeg_tools().unwrap();
            for (transfer, code, expected) in [
                ("smpte2084", 16, "HDR · PQ"),
                ("arib-std-b67", 18, "HDR · HLG"),
            ] {
                let source = root.path().join(format!("{transfer}.mp4"));
                fixture(Command::new(ffmpeg)
                    .args(["-v", "error", "-y", "-f", "lavfi", "-i", "testsrc2=s=1280x538:r=5:d=0.4",
                        "-vf", &format!("format=yuv420p10le,setparams=range=limited:color_primaries=bt2020:color_trc={transfer}:colorspace=bt2020nc"),
                        "-c:v", "libx265", "-preset", "ultrafast", "-x265-params",
                        &format!("log-level=error:pools=1:transfer={code}:colorprim=9:colormatrix=9")])
                    .arg(&source));
                let media = history_merge::inspect_output(&source, ffprobe)
                    .await
                    .unwrap();
                assert_eq!(media.tracks[0].dynamic_range, Some(expected));
                let (_keep, signal) = watch::channel(false);
                let png = preview(&source, 0, 0.2, ffmpeg, ffprobe, signal.clone())
                    .await
                    .unwrap();
                assert!(png.starts_with(b"\x89PNG\r\n\x1a\n"));
                assert_eq!(&png[16..24], &[0, 0, 2, 128, 0, 0, 1, 13]);
                let options = Options {
                    track: 0,
                    format: Format::Webp,
                    max_edge: None,
                };
                let output = export(
                    &source,
                    root.path(),
                    vec![200],
                    options,
                    (ffmpeg, ffprobe),
                    signal,
                    |_| {},
                )
                .await
                .unwrap();
                assert_eq!(output.paths.len(), 1);
                assert_eq!(&fs::read(&output.paths[0]).unwrap()[8..12], b"WEBP");
            }
        });
    }
}
