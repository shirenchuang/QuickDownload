use serde::{Deserialize, Serialize};
use std::{
    fs,
    io::{self, BufRead, BufReader},
    path::{Path, PathBuf},
    process::Stdio,
    sync::LazyLock,
};
use tokio::{io::AsyncReadExt, process::Command, sync::watch};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Language {
    #[default]
    Auto,
    Zh,
    En,
}

impl Language {
    fn code(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Zh => "zh",
            Self::En => "en",
        }
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct TranscriptionSettings {
    pub executable: Option<String>,
    pub model: Option<String>,
    pub language: Language,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) use_bundled: Option<bool>,
}

impl TranscriptionSettings {
    pub fn is_configured(&self) -> bool {
        self.executable.is_some() && self.model.is_some()
    }

    pub fn validate(&self) -> Result<(), String> {
        let (executable, model) = match (self.executable.as_deref(), self.model.as_deref()) {
            (None, None) => return Ok(()),
            (Some(executable), Some(model)) => (Path::new(executable), Path::new(model)),
            _ => return Err("请同时选择 whisper-cli 程序和模型文件".into()),
        };

        let executable_metadata = checked_file(executable, "whisper-cli 程序")?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            if executable_metadata.permissions().mode() & 0o111 == 0 {
                return Err("选择的 whisper-cli 文件没有执行权限".into());
            }
        }
        #[cfg(windows)]
        {
            let _ = executable_metadata;
            if !executable
                .extension()
                .and_then(|value| value.to_str())
                .is_some_and(|ext| ext.eq_ignore_ascii_case("exe"))
            {
                return Err("请选择 whisper-cli.exe 程序文件".into());
            }
        }
        checked_file(model, "Whisper 模型")?;
        Ok(())
    }
}

pub(super) fn checked_file(path: &Path, label: &str) -> Result<fs::Metadata, String> {
    if !path.is_absolute() {
        return Err(format!("请为{label}选择绝对路径"));
    }
    let metadata = fs::metadata(path).map_err(|error| format!("无法读取{label}。{error}"))?;
    if !metadata.is_file() || metadata.len() == 0 {
        return Err(format!("请选择有效的{label}文件"));
    }
    Ok(metadata)
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Format {
    Srt,
    Vtt,
    Ass,
    Lrc,
    Txt,
}

impl Format {
    fn parse(value: &str) -> Result<Self, String> {
        match value {
            "srt" => Ok(Self::Srt),
            "vtt" => Ok(Self::Vtt),
            "ass" => Ok(Self::Ass),
            "lrc" => Ok(Self::Lrc),
            "txt" => Ok(Self::Txt),
            _ => Err("本地转写支持 SRT、VTT、ASS、LRC 和 TXT".into()),
        }
    }

    pub(crate) fn extension(self) -> &'static str {
        match self {
            Self::Srt => "srt",
            Self::Vtt => "vtt",
            Self::Ass => "ass",
            Self::Lrc => "lrc",
            Self::Txt => "txt",
        }
    }

    fn conversion_codec(self) -> Option<&'static str> {
        match self {
            Self::Ass => Some("ass"),
            Self::Lrc => Some("subrip"),
            Self::Vtt => Some("webvtt"),
            Self::Srt | Self::Txt => None,
        }
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct OutputOptions {
    pub(crate) format: Format,
    #[serde(default)]
    pub(crate) include_transcript: bool,
}

#[derive(Debug)]
pub(crate) struct OutputFiles {
    pub(crate) primary: PathBuf,
    pub(crate) transcript: Option<PathBuf>,
}

pub async fn transcribe(
    settings: &TranscriptionSettings,
    ffmpeg: &Path,
    audio: &Path,
    output_base: &Path,
    format: &str,
    cancel: watch::Receiver<bool>,
) -> Result<PathBuf, String> {
    transcribe_selected(
        settings,
        ffmpeg,
        audio,
        output_base,
        OutputOptions {
            format: Format::parse(format)?,
            include_transcript: false,
        },
        None,
        cancel,
    )
    .await
    .map(|files| files.primary)
}

pub(crate) async fn transcribe_selected(
    settings: &TranscriptionSettings,
    ffmpeg: &Path,
    audio: &Path,
    output_base: &Path,
    options: OutputOptions,
    index: Option<usize>,
    cancel: watch::Receiver<bool>,
) -> Result<OutputFiles, String> {
    transcribe_with_progress(
        settings,
        ffmpeg,
        audio,
        output_base,
        options,
        index,
        cancel,
        None,
    )
    .await
}

pub(crate) enum Step {
    Extract,
    Recognize(Option<u8>),
    Save,
}

pub(crate) async fn transcribe_with_progress(
    settings: &TranscriptionSettings,
    ffmpeg: &Path,
    audio: &Path,
    output_base: &Path,
    options: OutputOptions,
    index: Option<usize>,
    mut cancel: watch::Receiver<bool>,
    progress: Option<&(dyn Fn(Step) + Sync)>,
) -> Result<OutputFiles, String> {
    if *cancel.borrow() {
        return Err("本地转写已取消".into());
    }
    settings.validate()?;
    let executable = settings
        .executable
        .as_deref()
        .ok_or("请先在设置中配置本地转写")?;
    let model = settings
        .model
        .as_deref()
        .ok_or("请先在设置中配置本地转写")?;
    let format = options.format;
    let include_transcript = options.include_transcript && !matches!(format, Format::Txt);
    let (whisper_format, output_option) = match format {
        Format::Txt => (Format::Txt, "--output-txt"),
        Format::Vtt => (Format::Vtt, "--output-vtt"),
        Format::Srt | Format::Ass | Format::Lrc => (Format::Srt, "--output-srt"),
    };
    if !audio.is_file() {
        return Err("找不到待转写的音频文件".into());
    }
    let parent = output_base
        .parent()
        .filter(|path| path.is_dir())
        .ok_or("找不到转写输出目录")?;
    let scratch = tempfile::Builder::new()
        .prefix(".quickdownload-whisper-")
        .tempdir_in(parent)
        .map_err(|error| format!("无法创建转写临时目录。{error}"))?;
    let wav = scratch.path().join("audio.wav");
    let draft_base = scratch.path().join("transcription");
    let stream = index.map_or_else(|| "0:a:0".into(), |index| format!("0:{index}"));

    let mut convert = Command::new(ffmpeg);
    convert.args(["-nostdin", "-hide_banner", "-loglevel", "error", "-y"]);
    if index.is_some() {
        use crate::history_merge::{local_input_with_formats, output_demuxers};
        local_input_with_formats(&mut convert, audio, &output_demuxers());
    } else {
        convert
            .args(["-protocol_whitelist", "file,pipe", "-i"])
            .arg(audio);
    }
    convert
        .args([
            "-map",
            &stream,
            "-vn",
            "-ar",
            "16000",
            "-ac",
            "1",
            "-c:a",
            "pcm_s16le",
        ])
        .arg(&wav);
    if let Some(report) = progress {
        report(Step::Extract);
    }
    run(&mut convert, "音频转换", &mut cancel).await?;

    let cli = Path::new(executable);
    let mut whisper = Command::new(cli);
    if let Some(bin_directory) = cli.parent() {
        // Keep local Windows DLLs and model side data resolvable in portable distributions.
        whisper.current_dir(bin_directory);
    }
    whisper.arg("--model").arg(model).args([
        "--language",
        settings.language.code(),
        "--no-prints",
        output_option,
    ]);
    if include_transcript {
        whisper.arg("--output-txt");
    }
    if progress.is_some() {
        whisper.arg("--print-progress");
    }
    whisper
        .arg("--output-file")
        .arg(&draft_base)
        .arg("--file")
        .arg(&wav);
    let on_percent = |percent| {
        if let Some(report) = progress {
            report(Step::Recognize(Some(percent)));
        }
    };
    if let Some(report) = progress {
        report(Step::Recognize(None));
    }
    let observer = progress.map(|_| &on_percent as &(dyn Fn(u8) + Sync));
    run_with_progress(&mut whisper, "Whisper 本地转写", &mut cancel, observer).await?;
    check_cancel(&cancel)?;
    if let Some(report) = progress {
        report(Step::Save);
    }

    let draft = append_suffix(&draft_base, whisper_format.extension());
    if !has_content(&draft, whisper_format)
        .map_err(|error| format!("本地转写未生成文件。{error}"))?
    {
        return Err("音频中没有识别到可转写的语音。可以检查音轨或切换转写语言".into());
    }
    let text_draft = append_suffix(&draft_base, "txt");
    if include_transcript
        && !has_content(&text_draft, Format::Txt)
            .map_err(|error| format!("本地转写未生成纯文字稿。{error}"))?
    {
        return Err("本地转写生成的纯文字稿为空。".into());
    }
    let draft = if matches!(format, Format::Ass | Format::Lrc) {
        convert_srt(&draft, format, ffmpeg, &mut cancel).await?
    } else {
        draft
    };
    check_cancel(&cancel)?;
    let primary = append_suffix(output_base, format.extension());
    fs::rename(&draft, &primary).map_err(|error| format!("无法保存转写文件。{error}"))?;
    let transcript = if include_transcript {
        let output = append_suffix(output_base, "txt");
        if let Err(error) = fs::rename(&text_draft, &output) {
            let _ = fs::remove_file(&primary);
            return Err(format!("无法保存纯文字稿。{error}"));
        }
        Some(output)
    } else {
        None
    };
    Ok(OutputFiles {
        primary,
        transcript,
    })
}

pub(crate) async fn convert_srt(
    draft: &Path,
    format: Format,
    ffmpeg: &Path,
    cancel: &mut watch::Receiver<bool>,
) -> Result<PathBuf, String> {
    check_cancel(cancel)?;
    if matches!(format, Format::Srt) {
        return Ok(draft.to_owned());
    }
    let converted = draft.with_extension(format.extension());
    if let Some(codec) = format.conversion_codec() {
        let muxer = if matches!(format, Format::Vtt) {
            "webvtt"
        } else {
            format.extension()
        };
        let mut convert_subtitles = Command::new(ffmpeg);
        convert_subtitles
            .args([
                "-nostdin",
                "-hide_banner",
                "-loglevel",
                "error",
                "-y",
                "-protocol_whitelist",
                "file,pipe",
                "-f",
                "srt",
                "-i",
            ])
            .arg(draft)
            .args(["-map", "0:s:0", "-c:s", codec, "-f", muxer])
            .arg(&converted);
        run(&mut convert_subtitles, "转写字幕格式转换", cancel).await?;
    } else {
        let text = crate::subtitle_translation::plain_text(draft).await?;
        tokio::fs::write(&converted, text)
            .await
            .map_err(|_| "无法保存纯文字稿。")?;
    }
    if !has_content(&converted, format).map_err(|error| format!("无法读取转换后的字幕。{error}"))?
    {
        return Err("转写字幕转换后未找到带时间的文本".into());
    }
    Ok(converted)
}

pub(crate) struct TrackOutput {
    name: String,
    index: usize,
    options: OutputOptions,
    settings: TranscriptionSettings,
}

impl TrackOutput {
    pub(crate) fn plan(
        media: &crate::history_merge::OutputMedia,
        selected: &[usize],
        options: OutputOptions,
        settings: TranscriptionSettings,
    ) -> Result<Self, String> {
        let &[index] = selected else {
            return Err("请选择一条要转写的音轨。".into());
        };
        let track = media
            .tracks
            .iter()
            .find(|track| track.index == index && track.kind == "audio")
            .ok_or("选中的音轨已变更，请重新核对成品。")?;
        if !settings.is_configured() {
            return Err("请先启用语音转写。".into());
        }
        settings.validate()?;
        let label = if matches!(options.format, Format::Txt) {
            "纯文字稿"
        } else {
            "转写字幕"
        };
        Ok(Self {
            name: crate::track_export::file_name(track, label, options.format.extension()),
            index,
            options,
            settings,
        })
    }

    pub(crate) async fn export(
        &self,
        source: &Path,
        destination: &Path,
        ffmpeg: &Path,
        cancel: watch::Receiver<bool>,
    ) -> Result<(PathBuf, Vec<String>), String> {
        use crate::track_export;

        check_cancel(&cancel)?;
        let work = track_export::work_directory(source, destination, "转写结果")?;
        let base = work.path().join(&self.name).with_extension("");
        let outputs = transcribe_selected(
            &self.settings,
            ffmpeg,
            source,
            &base,
            self.options,
            Some(self.index),
            cancel.clone(),
        )
        .await?;
        let files: Vec<_> = std::iter::once(outputs.primary)
            .chain(outputs.transcript)
            .map(|output| output_name(&output))
            .collect();
        let directory = track_export::publish(
            work,
            files.iter().map(String::as_str),
            *cancel.borrow(),
            "转写结果",
        )?;
        Ok((directory, files))
    }
}

pub(crate) fn output_name(output: &Path) -> String {
    output
        .file_name()
        .expect("transcription output has a filename")
        .to_string_lossy()
        .into_owned()
}

fn append_suffix(base: &Path, format: &str) -> PathBuf {
    let mut filename = base.as_os_str().to_os_string();
    filename.push(".");
    filename.push(format);
    PathBuf::from(filename)
}

static CUE_TIME: LazyLock<regex::Regex> = LazyLock::new(|| {
    regex::Regex::new(r"^(?:[0-9]+:)?[0-9]+:[0-5][0-9][.,][0-9]{1,3}$")
        .expect("subtitle timestamp pattern")
});

fn has_content(path: &Path, format: Format) -> io::Result<bool> {
    let file = fs::File::open(path)?;
    let mut awaiting_text = false;
    let mut in_ass_events = false;
    for line in BufReader::new(file).lines() {
        let line = line?;
        let line = line.trim();
        let has_cue = match format {
            Format::Txt => !line.is_empty(),
            Format::Srt | Format::Vtt => {
                let is_timing = line.split_once(" --> ").is_some_and(|(start, end)| {
                    CUE_TIME.is_match(start)
                        && end
                            .split_ascii_whitespace()
                            .next()
                            .is_some_and(|end| CUE_TIME.is_match(end))
                });
                let has_text = awaiting_text && !is_timing && !line.is_empty();
                awaiting_text = is_timing;
                has_text
            }
            Format::Ass => {
                if line.starts_with('[') {
                    in_ass_events = line == "[Events]";
                }
                in_ass_events && line.strip_prefix("Dialogue:").is_some_and(|event| {
                    let fields: Vec<_> = event.splitn(10, ',').collect();
                    matches!(fields.as_slice(), [_, start, end, _, _, _, _, _, _, text]
                        if CUE_TIME.is_match(start) && CUE_TIME.is_match(end) && !text.trim().is_empty())
                })
            }
            Format::Lrc => line
                .strip_prefix('[')
                .and_then(|line| line.split_once(']'))
                .is_some_and(|(time, text)| CUE_TIME.is_match(time) && !text.trim().is_empty()),
        };
        if has_cue {
            return Ok(true);
        }
    }
    Ok(false)
}

fn check_cancel(cancel: &watch::Receiver<bool>) -> Result<(), String> {
    if *cancel.borrow() || cancel.has_changed().is_err() {
        return Err("本地转写已取消".into());
    }
    Ok(())
}

async fn cancellation(cancel: &mut watch::Receiver<bool>) {
    while !*cancel.borrow_and_update() {
        if cancel.changed().await.is_err() {
            return;
        }
    }
}

async fn run(
    command: &mut Command,
    step: &str,
    cancel: &mut watch::Receiver<bool>,
) -> Result<(), String> {
    run_with_progress(command, step, cancel, None).await
}

fn whisper_percent(line: &str) -> Option<u8> {
    let value = line
        .strip_prefix("whisper_print_progress_callback: progress = ")?
        .trim()
        .strip_suffix('%')?
        .trim()
        .parse::<u8>()
        .ok()?;
    (value <= 100).then_some(value)
}

async fn run_with_progress(
    command: &mut Command,
    step: &str,
    cancel: &mut watch::Receiver<bool>,
    progress: Option<&(dyn Fn(u8) + Sync)>,
) -> Result<(), String> {
    check_cancel(cancel)?;
    command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    #[cfg(windows)]
    command.creation_flags(0x08000000); // CREATE_NO_WINDOW

    let mut child = command
        .spawn()
        .map_err(|error| format!("无法启动{step}。{error}"))?;
    let mut stderr = child.stderr.take().expect("configured stderr");
    let collect = async move {
        let mut buffer = [0u8; 2048];
        let mut tail = Vec::new();
        let mut last = 0;
        while let Ok(read @ 1..) = stderr.read(&mut buffer).await {
            tail.extend_from_slice(&buffer[..read]);
            if let Some(report) = progress {
                for line in String::from_utf8_lossy(&tail).lines() {
                    if let Some(percent) = whisper_percent(line).filter(|percent| *percent > last) {
                        last = percent;
                        report(percent);
                    }
                }
            }
            let excess = tail.len().saturating_sub(8192);
            tail.drain(..excess);
        }
        tail
    };

    let (status, tail) = tokio::select! {
        biased;
        _ = cancellation(cancel) => {
            let _ = child.kill().await;
            return Err("本地转写已取消".into());
        }
        result = async { tokio::join!(child.wait(), collect) } => result,
    };
    let status = status.map_err(|error| format!("无法读取{step}结果。{error}"))?;
    check_cancel(cancel)?;
    if status.success() {
        return Ok(());
    }

    let tail = String::from_utf8_lossy(&tail);
    let detail = tail
        .lines()
        .rev()
        .find(|line| !line.trim().is_empty())
        .unwrap_or("");
    let detail: String = detail.trim().chars().take(350).collect();
    if detail.is_empty() {
        Err(format!("{step}失败。{status}"))
    } else {
        Err(format!("{step}失败。{detail}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_do_not_read_external_paths() {
        let settings: TranscriptionSettings = serde_json::from_str("{}").unwrap();
        assert!(!settings.is_configured());
        assert_eq!(settings.language, Language::Auto);
        assert!(settings.validate().is_ok());
        let incomplete = TranscriptionSettings {
            executable: Some("whisper-cli".into()),
            ..settings
        };
        assert!(incomplete.validate().is_err());
    }

    #[test]
    fn suffixes_preserve_source_names_and_empty_cues_are_not_a_transcript() {
        assert_eq!(
            append_suffix(Path::new("review.v2"), "srt"),
            PathBuf::from("review.v2.srt")
        );
        assert_eq!(
            append_suffix(Path::new("复核.片段"), "ass"),
            PathBuf::from("复核.片段.ass")
        );
        let dir = tempfile::tempdir().unwrap();
        for (format, empty) in [
            (Format::Srt, "1\n00:00:01,000 --> 00:00:02,000\n"),
            (Format::Vtt, "WEBVTT\n\n00:00:01.000 --> 00:00:02.000\n"),
            (
                Format::Ass,
                "[Events]\nDialogue: 0,0:00:01.00,0:00:02.00,Default,,0,0,0,,",
            ),
            (Format::Lrc, "[re:Lavf]\n[00:01.00]"),
            (Format::Txt, " \n\t\n"),
        ] {
            let file = append_suffix(&dir.path().join("sample"), format.extension());
            fs::write(&file, empty).unwrap();
            assert!(!has_content(&file, format).unwrap());
            fs::write(&file, format!("{empty}字幕测试, example\n")).unwrap();
            assert!(has_content(&file, format).unwrap());
        }
    }

    #[tokio::test]
    #[cfg(unix)]
    async fn cancellation_reaps_child_before_returning() {
        let (send, receive) = watch::channel(false);
        let mut receive = receive;
        let mut sleep = Command::new("/bin/sleep");
        sleep.arg("30");
        tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
            send.send_replace(true);
        });
        let result = tokio::time::timeout(
            std::time::Duration::from_secs(3),
            run(&mut sleep, "取消测试", &mut receive),
        )
        .await
        .unwrap();
        assert!(result.unwrap_err().contains("取消"));
    }

    #[tokio::test]
    #[cfg(unix)]
    async fn invalid_conversion_preserves_published_subtitle_and_removes_scratch() {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir().unwrap();
        let ffmpeg = dir.path().join("ffmpeg");
        let whisper = dir.path().join("whisper-cli");
        for (path, script) in [
            (
                &ffmpeg,
                r#"#!/bin/sh
for output do :; done
case "$output" in
    *.wav) printf 'audio' > "$output" ;;
    *.ass) printf '[Events]\n' > "$output" ;;
    *) exit 1 ;;
esac
"#,
            ),
            (
                &whisper,
                r#"#!/bin/sh
while [ "$#" -gt 0 ]; do
    case "$1" in
        --output-file) shift; output="$1" ;;
    esac
    shift
done
printf '1\n00:00:00,100 --> 00:00:01,200\n字幕测试\n' > "$output.srt"
"#,
            ),
        ] {
            fs::write(path, script).unwrap();
            fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
        }
        let model = dir.path().join("model");
        let audio = dir.path().join("audio");
        let base = dir.path().join("原本字幕.v2");
        let published = append_suffix(&base, "ass");
        for path in [&model, &audio, &published] {
            fs::write(path, "existing").unwrap();
        }
        let settings = TranscriptionSettings {
            executable: Some(whisper.to_string_lossy().into()),
            model: Some(model.to_string_lossy().into()),
            language: Language::Auto,
            ..Default::default()
        };
        let (_send, receive) = watch::channel(false);
        let error = transcribe(&settings, &ffmpeg, &audio, &base, "ass", receive)
            .await
            .unwrap_err();
        assert!(error.contains("未找到带时间的文本"));
        assert_eq!(fs::read_to_string(published).unwrap(), "existing");
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 5);
    }

    #[tokio::test]
    #[ignore = "requires the bundled FFmpeg"]
    async fn converts_recognized_subtitle_to_webvtt() {
        let dir = tempfile::tempdir().unwrap();
        let resources = PathBuf::from(std::env::var("QD_TEST_RESOURCES").unwrap());
        let tools = crate::engine::Tools::discover(&resources, dir.path().join("cache"));
        let (ffmpeg, _) = tools.ffmpeg_tools().unwrap();
        let recognized = dir.path().join("识别.srt");
        fs::write(&recognized, "1\n00:00:01,250 --> 00:00:02,500\n字幕测试\n").unwrap();
        let (_sender, mut cancel) = watch::channel(false);
        let path = convert_srt(&recognized, Format::Vtt, ffmpeg, &mut cancel)
            .await
            .unwrap();
        assert_eq!(path.extension().unwrap(), "vtt");
        let output = fs::read_to_string(path).unwrap();
        assert!(output.starts_with("WEBVTT"));
        assert!(output.contains("00:01.250 --> 00:02.500"));
        assert!(output.contains("字幕测试"));
    }

    #[tokio::test]
    #[ignore = "requires explicit whisper, ffmpeg, model, and synthetic speech paths"]
    async fn whisper_transcribes_local_audio_to_supported_formats() {
        let required = |name| std::env::var(name).expect(name);
        let settings = TranscriptionSettings {
            executable: Some(required("QD_WHISPER_TEST_CLI")),
            model: Some(required("QD_WHISPER_TEST_MODEL")),
            language: Language::En,
            ..Default::default()
        };
        assert!(settings.is_configured());
        settings.validate().unwrap();
        let ffmpeg = PathBuf::from(required("QD_WHISPER_TEST_FFMPEG"));
        let audio = PathBuf::from(required("QD_WHISPER_TEST_AUDIO"));
        let dir = tempfile::tempdir().unwrap();
        let output = dir.path().join("Test 字幕.v2");
        for format in ["srt", "vtt", "ass", "lrc", "txt"] {
            let (_send, receive) = watch::channel(false);
            let result = transcribe(&settings, &ffmpeg, &audio, &output, format, receive)
                .await
                .unwrap();
            assert_eq!(result, append_suffix(&output, format));
            assert!(has_content(&result, Format::parse(format).unwrap()).unwrap());
            let transcript = fs::read_to_string(result)
                .unwrap()
                .to_lowercase()
                .replace('-', "");
            assert!(
                transcript.contains("subtitle") && transcript.contains("test"),
                "{transcript}"
            );
            if format == "txt" {
                assert!(!transcript.contains(" --> "), "{transcript}");
            }
        }
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 5);
    }

    #[tokio::test]
    #[ignore = "requires bundled FFmpeg and whisper, a downloaded model, and a synthetic speech fixture"]
    async fn generates_history_subtitles_from_a_nondefault_audio_stream() {
        let required = |name| std::env::var(name).expect(name);
        let root = tempfile::tempdir().unwrap();
        let resources = PathBuf::from(required("QD_TEST_RESOURCES"));
        let tools = crate::engine::Tools::discover(&resources, root.path().join("cache"));
        let (ffmpeg, ffprobe) = tools.ffmpeg_tools().unwrap();
        let settings = TranscriptionSettings {
            executable: Some(required("QD_WHISPER_TEST_CLI")),
            model: Some(required("QD_WHISPER_TEST_MODEL")),
            language: Language::En,
            ..Default::default()
        };
        let source = root.path().join("课程.v2.mkv");
        let output = Command::new(ffmpeg)
            .args([
                "-v",
                "error",
                "-f",
                "lavfi",
                "-i",
                "color=c=black:s=96x64:r=10:d=5",
                "-f",
                "lavfi",
                "-i",
                "anullsrc=r=48000:cl=mono:d=5",
                "-i",
            ])
            .arg(required("QD_WHISPER_TEST_AUDIO"))
            .args([
                "-map",
                "0:v:0",
                "-map",
                "1:a:0",
                "-map",
                "2:a:0",
                "-c:v",
                "ffv1",
                "-c:a",
                "flac",
                "-disposition:a:0",
                "default",
                "-disposition:a:1",
                "0",
                "-metadata:s:a:1",
                "language=eng",
            ])
            .arg(&source)
            .output()
            .await
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let media = crate::history_merge::inspect_output(&source, ffprobe)
            .await
            .unwrap();
        let options = OutputOptions {
            format: Format::Srt,
            include_transcript: true,
        };
        assert!(TrackOutput::plan(&media, &[0], options, settings.clone()).is_err());
        assert!(TrackOutput::plan(&media, &[1, 2], options, settings.clone()).is_err());
        assert!(
            TrackOutput::plan(&media, &[2], options, TranscriptionSettings::default()).is_err()
        );
        let plan = TrackOutput::plan(&media, &[2], options, settings).unwrap();
        assert_eq!(plan.name, "转写字幕 03 - eng.srt");
        let source_bytes = fs::read(&source).unwrap();
        let destination = root.path().join("captions");
        fs::create_dir(&destination).unwrap();
        let (_send, cancel) = watch::channel(true);
        assert!(plan
            .export(&source, &destination, ffmpeg, cancel)
            .await
            .is_err());
        assert_eq!(fs::read_dir(&destination).unwrap().count(), 0);

        let (_send, signal) = watch::channel(false);
        let (folder, files) = plan
            .export(&source, &destination, ffmpeg, signal)
            .await
            .unwrap();
        assert_eq!(files, ["转写字幕 03 - eng.srt", "转写字幕 03 - eng.txt"]);
        let subtitle = folder.join(&files[0]);
        assert!(has_content(&subtitle, Format::Srt).unwrap());
        let text = fs::read_to_string(subtitle)
            .unwrap()
            .to_lowercase()
            .replace('-', "");
        assert!(text.contains("subtitle") && text.contains("test"), "{text}");
        let transcript = fs::read_to_string(folder.join(&files[1])).unwrap();
        assert!(!transcript.contains(" --> "), "{transcript}");
        assert!(transcript
            .to_lowercase()
            .replace('-', "")
            .contains("subtitle"));
        assert_eq!(fs::read_dir(folder).unwrap().count(), 2);
        assert_eq!(fs::read(&source).unwrap(), source_bytes);
    }
}
