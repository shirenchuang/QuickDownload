use crate::{
    engine::Update,
    model::{DownloadOptions, MediaItem, Mode},
    queue::MAX_SCHEDULED_AT,
};
use std::{
    ffi::OsString,
    fs,
    io::{BufRead, BufReader, Write},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant},
};
use tempfile::TempDir;

const FFMPEG: &str = "QD_RECORD_FFMPEG";
const FFPROBE: &str = "QD_RECORD_FFPROBE";
const CONTROL_DIR: &str = "QD_RECORD_CONTROL";
const MARKER: &str = "quickdownload_live_recording=1";
const ACTIVE_SOURCE: &str = "live_status~='^(is_live|is_upcoming)$'";
pub const MAX_LIMIT_SECONDS: u32 = 7 * 24 * 60 * 60;

pub fn is_live_candidate(item: &MediaItem) -> bool {
    matches!(item.live_status.as_deref(), Some("is_live" | "is_upcoming"))
}

pub fn can_record(options: &DownloadOptions, item: &MediaItem) -> bool {
    (options.wants_video() || options.mode == Mode::Audio)
        && !options.has_clips()
        && (options.record_live
            || is_live_candidate(item)
            || (options.advanced.wait_for_video.is_some()
                && !matches!(
                    item.live_status.as_deref(),
                    Some("not_live" | "was_live" | "post_live")
                )))
}

pub fn validate_source(options: &DownloadOptions, item: &MediaItem) -> Result<(), String> {
    if options.has_clips() && is_live_candidate(item) {
        return Err(format!("请等待「{}」直播结束后再截取片段。", item.title));
    }
    if options.live_limit_seconds.is_some() && !can_record(options, item) {
        return Err(format!(
            "「{}」需要选择正在直播的内容，或确认链接是直播流，才能设置录制时长。",
            item.title
        ));
    }
    Ok(())
}

pub fn apply_limit(
    command: &mut tokio::process::Command,
    options: &DownloadOptions,
    item: &MediaItem,
) {
    if let Some(seconds) = options.live_limit_seconds {
        // A bounded section makes yt-dlp reject downloaders that cannot enforce an end time.
        command
            .arg("--download-sections")
            .arg(format!("*0-{seconds}"));
        if !options.record_live || is_live_candidate(item) {
            command.arg(format!("--break-match-filters={ACTIVE_SOURCE}"));
        }
    }
}

pub fn source_no_longer_live(line: &str) -> bool {
    line.starts_with("[download] ")
        && line
            .strip_suffix("), skipping ..")
            .is_some_and(|line| line.ends_with(ACTIVE_SOURCE))
}

pub(crate) fn check_progress(line: &str, now: u64) -> Option<Update> {
    if matches!(
        line,
        "[wait] Wait period ended; Re-extracting data"
            | "[wait] Interrupted by user; Re-extracting data"
    ) {
        return Some(Update::LiveCheckAt(None));
    }
    let duration = line
        .strip_prefix("[wait] Waiting for ")?
        .strip_suffix(" - Press Ctrl+C to try now")?;
    let mut parts = duration.split(':');
    let hours: u64 = parts.next()?.parse().ok()?;
    let minutes: u64 = parts.next()?.parse().ok()?;
    let seconds: u64 = parts.next()?.parse().ok()?;
    if parts.next().is_some() || minutes >= 60 || seconds >= 60 {
        return None;
    }
    let wait = hours.checked_mul(3600)?.checked_add(minutes * 60 + seconds)?;
    let at = now.checked_add(wait)?;
    (wait > 0 && at <= MAX_SCHEDULED_AT).then_some(Update::LiveCheckAt(Some(at)))
}

pub struct LiveRecording(TempDir);

impl LiveRecording {
    pub fn prepare(
        command: &mut tokio::process::Command,
        ffmpeg: &Path,
        ffprobe: &Path,
    ) -> Result<Self, String> {
        let directory = tempfile::Builder::new()
            .prefix("quickdownload-live-")
            .tempdir()
            .map_err(|error| format!("无法准备直播录制。{error}"))?;
        #[cfg(test)]
        let executable = std::env::var_os("QD_LIVE_TEST_EXECUTABLE")
            .map(PathBuf::from)
            .ok_or("测试直播录制需要已构建的 QuickDownload 程序")?;
        #[cfg(not(test))]
        let executable =
            std::env::current_exe().map_err(|error| format!("无法找到录制程序。{error}"))?;
        for name in ["ffmpeg", "ffprobe"] {
            let target = directory
                .path()
                .join(format!("{name}{}", std::env::consts::EXE_SUFFIX));
            fs::hard_link(&executable, &target)
                .or_else(|_| fs::copy(&executable, &target).map(|_| ()))
                .map_err(|error| format!("无法启动录制程序。{error}"))?;
        }
        command
            .env(FFMPEG, ffmpeg)
            .env(FFPROBE, ffprobe)
            .env(CONTROL_DIR, directory.path())
            .arg("--ffmpeg-location")
            .arg(directory.path())
            .args([
                "--downloader",
                "m3u8,dash,rtmp,rtmpF:ffmpeg",
                "--no-hls-use-mpegts",
                "--downloader-args",
                &format!("ffmpeg_o:-metadata {MARKER}"),
            ]);
        Ok(Self(directory))
    }

    pub fn seconds(&self) -> Option<f64> {
        let micros = fs::read_to_string(self.0.path().join("elapsed")).ok()?;
        let micros = micros.parse::<u64>().ok()?;
        (micros > 0).then_some(micros as f64 / 1_000_000.0)
    }

    pub fn finish(&self) -> Result<(), String> {
        fs::write(self.0.path().join("finish"), [])
            .map_err(|error| format!("无法发送录制结束指令。{error}"))
    }
}

pub fn run_proxy() -> Option<i32> {
    let directory = PathBuf::from(std::env::var_os(CONTROL_DIR)?);
    let mut arguments = std::env::args_os();
    let invoked = PathBuf::from(arguments.next()?);
    let program = match invoked.file_stem()?.to_str()? {
        "ffmpeg" => FFMPEG,
        "ffprobe" => FFPROBE,
        _ => return None,
    };
    let tool = PathBuf::from(std::env::var_os(program)?);
    if !directory.is_absolute() || !tool.is_absolute() || invoked == tool {
        return Some(1);
    }
    let mut arguments: Vec<OsString> = arguments.collect();
    let marker = arguments
        .windows(2)
        .position(|args| args[0] == "-metadata" && args[1] == MARKER);
    let mut command = Command::new(tool);
    command
        .env_remove(FFMPEG)
        .env_remove(FFPROBE)
        .env_remove(CONTROL_DIR);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x08000000);
    }
    let result = if let Some(marker) = marker {
        arguments.drain(marker..marker + 2);
        command.args(["-stdin", "-nostats", "-progress", "pipe:1"]);
        command.args(arguments);
        run_recording(command, directory)
    } else {
        command.args(arguments).status()
    };
    Some(match result {
        Ok(status) => status.code().unwrap_or(1),
        Err(error) => {
            eprintln!("录制组件无法运行。{error}");
            1
        }
    })
}

fn run_recording(
    mut command: Command,
    directory: PathBuf,
) -> std::io::Result<std::process::ExitStatus> {
    let mut child = command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()?;
    let mut input = child.stdin.take().expect("configured FFmpeg stdin");
    let output = child.stdout.take().expect("configured FFmpeg stdout");
    let elapsed = directory.join("elapsed");
    let progress = thread::spawn(move || {
        for line in BufReader::new(output).lines().map_while(Result::ok) {
            if let Some(micros) = line.strip_prefix("out_time_us=") {
                if micros.parse::<u64>().is_ok_and(|value| value > 0) {
                    let _ = fs::write(&elapsed, micros);
                }
            }
        }
    });
    let finish = directory.join("finish");
    let mut finishing = None;
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        if let Some(start) = finishing {
            if Instant::now().duration_since(start) >= Duration::from_secs(25) {
                let _ = child.kill();
                break child.wait()?;
            }
        } else if finish.exists() {
            let _ = input.write_all(b"q\n");
            finishing = Some(Instant::now());
        }
        thread::sleep(Duration::from_millis(150));
    };
    let _ = progress.join();
    Ok(status)
}
