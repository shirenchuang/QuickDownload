use super::{source_filename_parts, SelectedOutput};
use crate::{
    advanced::{ThumbnailFormat, ThumbnailSelection},
    chapter_export,
    model::{web_url, DownloadOptions, Subtitle},
    subtitle_formats::{source_extension, ORIGINAL},
};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, HashSet},
    fmt::Write,
};

const MAX_SUBTITLE_NAMES: usize = 64;
const MAX_SIDECARS: usize = 96;

#[derive(Default, Deserialize)]
#[serde(default)]
pub(super) struct SidecarMetadata {
    subtitle_names: BTreeMap<String, Option<String>>,
    thumbnails: Vec<Thumbnail>,
    has_description: bool,
    has_source_link: bool,
    chapter_source: serde_json::Value,
    replay_chat_protocol: Option<String>,
}

#[derive(Deserialize)]
struct Thumbnail {
    id: Option<String>,
    url: Option<String>,
    ext: Option<String>,
}

impl Thumbnail {
    fn extension(&self, convert: Option<ThumbnailFormat>) -> Option<String> {
        let source =
            crate::source_cover::extension(self.ext.as_deref(), &web_url(self.url.as_deref()?)?)?;
        Some(match convert {
            Some(format) if !format.accepts(&source) => format.name().into(),
            _ => source,
        })
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
enum SidecarKind {
    Subtitle,
    Cover,
    Description,
    InfoJson,
    Link,
    Chapters,
    ReplayChat,
    SourceFragments,
    SourceTracks,
    ConversionSource,
}

#[derive(Serialize)]
pub(super) struct PlannedSidecar {
    name: String,
    kind: SidecarKind,
    #[serde(skip_serializing_if = "Option::is_none")]
    language: Option<String>,
}

fn safe_field(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 48
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
}

fn wants_cover(options: &DownloadOptions) -> bool {
    options.wants_cover() || options.advanced.thumbnail_selection.is_some()
}

pub(super) fn print_fields(options: &DownloadOptions, subtitles: &[&Subtitle]) -> String {
    let mut fields = String::new();
    if options.mode == crate::model::Mode::Chat {
        fields
            .push_str(r#","replay_chat_protocol":%(requested_subtitles.live_chat.protocol|null)j"#);
    }
    if options.saves_subtitle_sidecars() {
        fields.push_str(r#","subtitle_names":{"#);
        for (index, language) in subtitles
            .iter()
            .map(|track| &track.id)
            .filter(|id| safe_field(id))
            .take(MAX_SUBTITLE_NAMES)
            .enumerate()
        {
            if index > 0 {
                fields.push(',');
            }
            let _ = write!(
                fields,
                r#""{language}":%(requested_subtitles.{language}.ext|null)j"#
            );
        }
        fields.push('}');
    }
    if wants_cover(options) {
        let field = if matches!(
            options.advanced.thumbnail_selection,
            Some(ThumbnailSelection::All)
        ) {
            r#","thumbnails":%(thumbnails.:.{id,url,ext})j"#
        } else {
            r#","thumbnails":%(thumbnails.-1:.{id,url,ext})j"#
        };
        fields.push_str(field);
    }
    if options.wants_description() || options.advanced.write_description {
        fields.push_str(r#","has_description":%(description&true|false)s"#);
    }
    if options.advanced.write_link {
        fields.push_str(r#","has_source_link":%(webpage_url&true|false)s"#);
    }
    if options.advanced.chapter_sidecar.is_some() {
        fields.push_str(r#","chapter_source":"#);
        fields.push_str(r#"{"duration":%(duration|null)j,"chapters":%(chapters.:150.{start_time,end_time}|null)j}"#);
    }
    fields
}

pub(super) fn planned_files(
    options: &DownloadOptions,
    selections: &[SelectedOutput],
    warnings: &mut Vec<&'static str>,
) -> Vec<PlannedSidecar> {
    let cover = wants_cover(options);
    let description = options.wants_description() || options.advanced.write_description;
    let info_json = options.advanced.write_info_json
        || options.advanced.write_comments
        || options.advanced.embed_info_json;
    let link = options.advanced.write_link;
    let subtitle = options.saves_subtitle_sidecars();
    let chapters = options.advanced.chapter_sidecar;
    let replay_chat = options.mode == crate::model::Mode::Chat;
    let retain_fragments = options.transfer.keep_fragments;
    let retain_tracks = options.keep_source_tracks;
    if !(cover
        || description
        || info_json
        || link
        || subtitle
        || chapters.is_some()
        || replay_chat
        || retain_fragments
        || retain_tracks
        || options.keep_audio_source
        || options.keeps_native_video_source())
    {
        return Vec::new();
    }
    let mut files = Vec::new();
    let mut seen = HashSet::new();
    let mut deferred = false;
    let mut add = |name: String, kind, language: Option<String>| {
        if name.len() > 255 {
            return false;
        }
        if seen.contains(&name) {
            return true;
        }
        if files.len() >= MAX_SIDECARS {
            return false;
        }
        seen.insert(name.clone());
        files.push(PlannedSidecar {
            name,
            kind,
            language,
        });
        true
    };
    if retain_fragments {
        let requested = crate::source_fragments::enabled(options);
        let hls = options.transfer.hls_downloader;
        let eligible = requested
            && selections.iter().any(|selection| {
                let tracks = if selection.tracks.is_empty() {
                    std::slice::from_ref(&selection.media.source)
                } else {
                    &selection.tracks
                };
                tracks.iter().any(|track| match track.protocol.as_deref() {
                    Some("m3u8_native") => hls != Some(crate::connection::HlsDownloader::Ffmpeg),
                    Some("m3u8") => hls == Some(crate::connection::HlsDownloader::Native),
                    Some("http_dash_segments" | "http_dash_segments_generator" | "ism" | "f4m") => {
                        true
                    }
                    _ => false,
                })
            });
        if eligible {
            deferred |= !add(
                crate::source_fragments::archive_name(options.advanced.ascii_filenames).into(),
                SidecarKind::SourceFragments,
                None,
            );
            warnings.push("分片 ZIP 保存实际收到的原始文件，大小在下载后核对。");
        } else {
            warnings.push("当前选轨或处理方式未确认可保留的原始分片。");
        }
    }
    if retain_tracks {
        if crate::source_tracks::enabled(options)
            && selections
                .iter()
                .any(|selection| selection.tracks.len() > 1)
        {
            deferred |= !add(
                crate::source_tracks::directory_name(options.advanced.ascii_filenames).into(),
                SidecarKind::SourceTracks,
                None,
            );
            warnings.push("原始分轨会增加成品总大小。");
        } else {
            warnings.push("当前选轨或处理方式未确认可另存的原始分轨。");
        }
    }
    if options.keep_audio_source || options.keeps_native_video_source() {
        deferred |= !add(
            crate::output_inventory::EDITING_SOURCES.into(),
            SidecarKind::ConversionSource,
            None,
        );
        warnings.push("发生提取、换封装或转码时，另存转换前的媒体，计入成品总大小。");
    }
    if let (Some(format), Some(selection)) = (chapters, selections.first()) {
        match chapter_export::source_contents(&selection.sidecar_metadata.chapter_source, format) {
            Ok(_) => {
                deferred |= !add(
                    chapter_export::sidecar_name(format, options.advanced.ascii_filenames),
                    SidecarKind::Chapters,
                    None,
                );
            }
            Err(reason) => warnings.push(reason),
        }
    }
    for selection in selections {
        let Some((stem, _)) = source_filename_parts(&selection.media) else {
            deferred = true;
            continue;
        };
        let metadata = &selection.sidecar_metadata;
        if replay_chat
            && metadata.replay_chat_protocol.as_deref() == Some(crate::replay_chat::PROTOCOL)
        {
            deferred |= !add(
                format!("{stem}{}", crate::replay_chat::SUFFIX),
                SidecarKind::ReplayChat,
                None,
            );
        }
        if subtitle {
            let mut identified = 0;
            for (language, format) in &metadata.subtitle_names {
                let Some(format) = format.as_deref().and_then(source_extension) else {
                    continue;
                };
                if !safe_field(language) {
                    continue;
                }
                identified += 1;
                let extension = if options.subtitle_format == ORIGINAL {
                    &format
                } else {
                    &options.subtitle_format
                };
                deferred |= !add(
                    format!("{stem}.{language}.{extension}"),
                    SidecarKind::Subtitle,
                    Some(language.clone()),
                );
            }
            deferred |= identified < selection.subtitle_formats.len();
        }
        if description && metadata.has_description {
            deferred |= !add(
                format!("{stem}.description"),
                SidecarKind::Description,
                None,
            );
        }
        if info_json {
            deferred |= !add(format!("{stem}.info.json"), SidecarKind::InfoJson, None);
        }
        if link && metadata.has_source_link {
            let extension = if cfg!(target_os = "macos") {
                "webloc"
            } else if cfg!(target_os = "linux") {
                "desktop"
            } else {
                "url"
            };
            deferred |= !add(format!("{stem}.{extension}"), SidecarKind::Link, None);
        }
        if cover {
            let multiple = metadata.thumbnails.len() > 1;
            for thumbnail in &metadata.thumbnails {
                let Some(extension) = thumbnail.extension(options.advanced.thumbnail_format) else {
                    deferred = true;
                    continue;
                };
                let name = if multiple {
                    let Some(id) = thumbnail.id.as_deref().filter(|id| safe_field(id)) else {
                        deferred = true;
                        continue;
                    };
                    format!("{stem}.{id}.{extension}")
                } else {
                    format!("{stem}.{extension}")
                };
                deferred |= !add(name, SidecarKind::Cover, None);
            }
        }
    }
    if subtitle {
        if selections
            .iter()
            .all(|selection| selection.subtitle_formats.is_empty())
        {
            warnings.push(if options.transcribe_fallback {
                "本次未选到来源字幕，下载时可尝试本地转写。"
            } else {
                "本次未选到来源字幕。"
            });
        } else if options.has_clips() {
            warnings.push("片段范围内有字幕时才会保存该片段的字幕文件。");
        }
    }
    if replay_chat
        && selections.iter().all(|selection| {
            selection.sidecar_metadata.replay_chat_protocol.as_deref()
                != Some(crate::replay_chat::PROTOCOL)
        })
    {
        warnings.push(crate::replay_chat::MISSING);
    }
    if cover
        && selections
            .iter()
            .all(|selection| selection.sidecar_metadata.thumbnails.is_empty())
    {
        warnings.push("来源未提供可预览的封面。");
    }
    if description
        && selections
            .iter()
            .all(|selection| !selection.sidecar_metadata.has_description)
    {
        warnings.push("来源未提供简介。");
    }
    if link
        && selections
            .iter()
            .all(|selection| !selection.sidecar_metadata.has_source_link)
    {
        warnings.push("来源网页地址待下载时确认。");
    }
    if deferred {
        warnings.push("部分附属文件名称会在获取后确认。");
    }
    files
}
