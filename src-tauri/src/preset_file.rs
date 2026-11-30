use crate::{advanced::FilenameStyle, model::DownloadOptions, portable_file};
use serde::{Deserialize, Serialize};
use std::path::Path;

const FORMAT: &str = "quickdownload-download-presets";
const VERSION: u32 = 1;
const MAX_BYTES: u64 = 1024 * 1024;
const MAX_PRESETS: usize = 200;
const MAX_NAME: usize = 80;

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PortablePreset {
    name: String,
    options: DownloadOptions,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Bundle {
    format: String,
    version: u32,
    presets: Vec<PortablePreset>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PresetImport {
    file_name: String,
    presets: Vec<PortablePreset>,
    limit: usize,
}

fn validate(presets: &mut [PortablePreset]) -> Result<(), String> {
    if presets.is_empty() || presets.len() > MAX_PRESETS {
        return Err(format!("预设文件需包含 1 到 {MAX_PRESETS} 项预设"));
    }
    for (index, preset) in presets.iter_mut().enumerate() {
        preset.name = preset.name.trim().to_owned();
        if preset.name.is_empty()
            || preset.name.chars().count() > MAX_NAME
            || preset.name.chars().any(char::is_control)
        {
            return Err(format!(
                "第 {} 项的名称须为 1 到 {MAX_NAME} 个单行字符",
                index + 1
            ));
        }
        if !matches!(
            preset.options.advanced.filename_style,
            Some(FilenameStyle::Custom)
        ) {
            preset.options.advanced.filename_template = None;
        }
        preset.options.hls_sections.clear();
        preset
            .options
            .validate()
            .map_err(|error| format!("第 {} 项的下载设置无效。{error}", index + 1))?;
    }
    Ok(())
}

fn decode(bytes: &[u8]) -> Result<Vec<PortablePreset>, String> {
    let bytes = bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(bytes);
    let mut bundle: Bundle = serde_json::from_slice(bytes)
        .map_err(|_| "无法读取预设文件，请选择 QuickDownload 的预设 JSON 文件")?;
    if bundle.format != FORMAT {
        return Err("请选择 QuickDownload 的预设 JSON 文件".into());
    }
    if bundle.version != VERSION {
        return Err(format!("当前应用不支持版本 {} 的预设文件", bundle.version));
    }
    validate(&mut bundle.presets)?;
    Ok(bundle.presets)
}

pub fn read_import(path: &Path) -> Result<PresetImport, String> {
    let bytes = portable_file::read_json(path, "预设文件", MAX_BYTES)?;
    Ok(PresetImport {
        file_name: path
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned(),
        presets: decode(&bytes)?,
        limit: MAX_PRESETS,
    })
}

pub fn encode(mut presets: Vec<PortablePreset>) -> Result<Vec<u8>, String> {
    validate(&mut presets)?;
    let bundle = Bundle {
        format: FORMAT.into(),
        version: VERSION,
        presets,
    };
    let mut bytes =
        serde_json::to_vec_pretty(&bundle).map_err(|error| format!("无法生成预设文件。{error}"))?;
    bytes.push(b'\n');
    portable_file::check_size(bytes.len() as u64, "预设文件", MAX_BYTES)?;
    Ok(bytes)
}

pub fn write_export(path: &Path, content: &[u8]) -> Result<(), String> {
    portable_file::write_json(path, content, "预设文件")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        model::Mode,
        size_limits::{SizeLimits, SizeScope},
        smoke::options,
    };
    use serde_json::{json, Value};
    use std::fs;

    fn full_options() -> DownloadOptions {
        let mut recipe = options(Mode::Video);
        recipe.container = "mkv".into();
        recipe.include_subtitles = true;
        recipe.subtitle_source_formats = vec!["ass".into(), "vtt".into()];
        recipe.advanced.embed_subtitles = true;
        recipe.advanced.filename_style = Some(FilenameStyle::Custom);
        recipe.advanced.filename_template = Some("{title} [{id}]".into());
        recipe.advanced.filename_replacements = serde_json::from_value(json!([
            {"find":"[课程] ","replacement":"","position":"prefix"},
            {"find":"预览版","replacement":"初稿"}
        ]))
        .unwrap();
        recipe.advanced.filename_stem_limit = Some(64);
        recipe.advanced.ascii_filenames = true;
        recipe.advanced.file_time = Some(crate::file_times::Policy::Published);
        recipe.advanced.embed_metadata = true;
        recipe.advanced.tag_by_collection = true;
        recipe.advanced.media_tags = Some(crate::media_tags::MediaTags {
            album: Some("双语课程".into()),
            date: Some("2024".into()),
            track: Some("17".into()),
            ..Default::default()
        });
        recipe.transfer.fragment_retries = Some(2);
        recipe.transfer.keep_fragments = true;
        recipe.transfer.http_chunk_size_kib = Some(4096);
        recipe.transfer.file_access_retries = Some(4);
        recipe.transfer.file_access_retry_delay =
            Some(crate::connection::RetryDelay::Fixed { seconds: 2 });
        recipe.transfer.extractor_retry = Some(crate::connection::ExtractorRetry {
            count: 4,
            delay: Some(crate::connection::RetryDelay::Linear {
                initial_seconds: 1,
                max_seconds: 20,
                step_seconds: 3,
            }),
        });
        recipe.video_codec_preference = Some(crate::model::VideoCodecPreference {
            codec: crate::model::VideoCodec::Hevc,
            required: true,
        });
        recipe.selection.title_contains = Some("采访".into());
        recipe.selection.title_excludes = Some("预告".into());
        recipe.selection.publisher_contains = Some("声音工作室".into());
        recipe.selection.live_filter = Some(crate::selection::LiveFilter::OnDemand);
        recipe.selection.min_source_resolution = Some(1080);
        recipe.size_limits = SizeLimits {
            scope: SizeScope::Source,
            min_kib: Some(512),
            max_kib: Some(32_768),
        };
        recipe
    }

    fn portable(name: &str) -> PortablePreset {
        PortablePreset {
            name: name.into(),
            options: full_options(),
        }
    }

    #[test]
    fn portable_bundle_round_trips_known_fields_without_machine_settings() {
        let mut value = serde_json::to_value(full_options()).unwrap();
        let mut pack = full_options();
        pack.mode = Mode::Pack;
        pack.pack_video = true;
        pack.pack_audio = true;
        pack.audio_loudness = Some(crate::audio_loudness::Target::Podcast);
        value["destination"] = json!("/Users/private/downloads");
        value["connection"] = json!({"cookiesPath":"C:\\Private\\session.txt"});
        value["advanced"]["proxy"] = json!("https://secret.invalid");
        let bytes = serde_json::to_vec(&json!({
            "format": FORMAT,
            "version": VERSION,
            "presets": [{"name": "课程字幕", "options": value}, {"name": "播客素材包", "options": pack}],
        }))
        .unwrap();
        let decoded = decode(&bytes).unwrap();
        let exported = encode(decoded).unwrap();
        let encoded = String::from_utf8(exported).unwrap();
        assert!(![
            "/Users/private",
            "C:\\Private",
            "secret.invalid",
            "cookiesPath",
            "destination",
            "connection"
        ]
        .iter()
        .any(|secret| encoded.contains(secret)));
        let result = decode(encoded.as_bytes()).unwrap();
        assert_eq!(result[0].name, "课程字幕");
        assert_eq!(
            serde_json::to_value(&result[1].options).unwrap(),
            serde_json::to_value(&pack).unwrap()
        );
        assert_eq!(
            serde_json::to_value(&result[0].options).unwrap(),
            serde_json::to_value(full_options()).unwrap()
        );
    }

    #[test]
    fn invalid_member_rejects_the_whole_file_and_version_is_checked() {
        let mut malformed = serde_json::to_value(full_options()).unwrap();
        malformed["sizeLimits"] = json!({"minKib":4096, "maxKib":1024});
        let mut file = json!({
            "format": FORMAT,
            "version": VERSION,
            "presets": [portable("第一项"), {"name":"第二项", "options":malformed}],
        });
        let error = decode(&serde_json::to_vec(&file).unwrap()).unwrap_err();
        assert!(error.contains("第 2 项"));
        file["version"] = json!(VERSION + 1);
        let error = decode(&serde_json::to_vec(&file).unwrap()).unwrap_err();
        assert!(error.contains("不支持版本"));
        assert!(encode(vec![portable(&"字".repeat(MAX_NAME + 1))]).is_err());
        assert!(encode(
            (0..=MAX_PRESETS)
                .map(|index| portable(&format!("预设 {index}")))
                .collect()
        )
        .is_err());
    }

    #[test]
    fn file_read_is_bounded_and_export_atomically_replaces_selected_file() {
        let directory = tempfile::tempdir().unwrap();
        let selected = directory.path().join("下载预设.JSON");
        let previous = serde_json::to_vec(&json!("existing file")).unwrap();
        fs::write(&selected, &previous).unwrap();
        let options = encode(vec![portable("   高清片段   ")]).unwrap();
        let wrong_extension = directory.path().join("third-party.txt");
        fs::write(&wrong_extension, &previous).unwrap();
        assert!(write_export(&wrong_extension, &options).is_err());
        assert_eq!(fs::read(wrong_extension).unwrap(), previous);
        write_export(&selected, &options).unwrap();
        let verified = read_import(&selected).unwrap();
        assert_eq!(verified.file_name, "下载预设.JSON");
        assert_eq!(verified.limit, MAX_PRESETS);
        assert_eq!(verified.presets[0].name, "高清片段");
        let exported: Value = serde_json::from_slice(&fs::read(&selected).unwrap()).unwrap();
        assert_eq!(exported["version"], VERSION);

        fs::File::create(&selected)
            .unwrap()
            .set_len(MAX_BYTES + 1)
            .unwrap();
        assert!(read_import(&selected).err().unwrap().contains("1 MiB"));
    }
}
