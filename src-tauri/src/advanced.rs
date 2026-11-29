use serde::{Deserialize, Serialize};
use std::{collections::BTreeSet, fs, path::Path, process::Stdio};
use tokio::{process::Command, sync::watch};

mod filename_template;
pub use filename_template::FilenameReplacement;

#[derive(Clone, Copy, Debug)]
pub enum Target<'a> {
    Video {
        container: &'a str,
        clipping: bool,
        subtitle_format: &'a str,
    },
    Audio {
        format: &'a str,
        clipping: bool,
    },
    Sidecars,
}

impl Target<'_> {
    fn is_video(self) -> bool {
        matches!(self, Self::Video { .. })
    }

    fn is_media(self) -> bool {
        !matches!(self, Self::Sidecars)
    }

    fn is_clipping(self) -> bool {
        matches!(
            self,
            Self::Video { clipping: true, .. } | Self::Audio { clipping: true, .. }
        )
    }

    fn supports_cover(self) -> bool {
        match self {
            Self::Video { container, .. } => matches!(container, "mp4" | "mkv"),
            Self::Audio { format, .. } => {
                crate::model::audio_formats::Format::find(format).is_some_and(|format| format.cover)
            }
            Self::Sidecars => false,
        }
    }

    fn supports_subtitles(self) -> bool {
        match self {
            Self::Video {
                container,
                clipping: false,
                subtitle_format,
            } => crate::subtitle_formats::can_embed(container, subtitle_format),
            _ => false,
        }
    }

    fn supports_attachment(self) -> bool {
        matches!(
            self,
            Self::Video {
                container: "mkv",
                ..
            }
        )
    }
}

#[derive(Clone, Copy, Debug, Ord, PartialOrd, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SponsorCategory {
    Sponsor,
    Intro,
    Outro,
    Selfpromo,
    Preview,
    Filler,
    Interaction,
    MusicOfftopic,
    Hook,
    PoiHighlight,
    Chapter,
}

impl SponsorCategory {
    fn name(self) -> &'static str {
        match self {
            Self::Sponsor => "sponsor",
            Self::Intro => "intro",
            Self::Outro => "outro",
            Self::Selfpromo => "selfpromo",
            Self::Preview => "preview",
            Self::Filler => "filler",
            Self::Interaction => "interaction",
            Self::MusicOfftopic => "music_offtopic",
            Self::Hook => "hook",
            Self::PoiHighlight => "poi_highlight",
            Self::Chapter => "chapter",
        }
    }

    fn removable(self) -> bool {
        !matches!(self, Self::PoiHighlight | Self::Chapter)
    }
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum FilenameStyle {
    TitleId,
    MediaId,
    DateTitle,
    AuthorTitle,
    IndexTitle,
    Custom,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum TaskFolderStyle {
    Title,
    IndexTitle,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ThumbnailSelection {
    Best,
    All,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ThumbnailFormat {
    Jpg,
    Png,
    Webp,
}

impl ThumbnailFormat {
    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Jpg => "jpg",
            Self::Png => "png",
            Self::Webp => "webp",
        }
    }

    fn codec(self) -> &'static str {
        match self {
            Self::Jpg => "mjpeg",
            Self::Png => "png",
            Self::Webp => "libwebp",
        }
    }

    pub(crate) fn accepts(self, extension: &str) -> bool {
        extension == self.name() || (matches!(self, Self::Jpg) && extension == "jpeg")
    }
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum FormatCheck {
    Selected,
    All,
    Disabled,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct AdvancedOptions {
    pub format_selector: Option<String>,
    pub format_sort: Option<String>,
    pub format_sort_force: bool,
    pub prefer_free_formats: bool,
    pub check_formats: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub format_check: Option<FormatCheck>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub media_fixup: Option<crate::media_fixup::Policy>,
    pub audio_multistreams: bool,
    pub video_multistreams: bool,
    pub chapter_filter: Option<String>,
    pub remove_chapters: Option<String>,
    pub split_chapters: bool,
    pub embed_chapters: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub chapter_sidecar: Option<crate::chapter_export::Format>,
    pub embed_metadata: bool,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub tag_by_collection: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub media_tags: Option<crate::media_tags::MediaTags>,
    pub embed_cover: bool,
    pub embed_subtitles: bool,
    pub embed_info_json: bool,
    pub write_info_json: bool,
    pub write_comments: bool,
    pub write_description: bool,
    pub write_link: bool,
    #[serde(skip_serializing_if = "BTreeSet::is_empty")]
    pub link_formats: BTreeSet<SourceLinkFormat>,
    pub filename_style: Option<FilenameStyle>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub task_folder_style: Option<TaskFolderStyle>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub filename_template: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub filename_stem_limit: Option<u16>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub filename_replacements: Vec<FilenameReplacement>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub ascii_filenames: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub file_time: Option<crate::file_times::Policy>,
    pub thumbnail_selection: Option<ThumbnailSelection>,
    pub thumbnail_format: Option<ThumbnailFormat>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub thumbnail_choice: Option<crate::source_cover::Choice>,
    pub sponsor_mark: Vec<SponsorCategory>,
    pub sponsor_remove: Vec<SponsorCategory>,
    pub live_from_start: bool,
    pub wait_for_video: Option<u16>,
}

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SourceLinkFormat {
    Url,
    Webloc,
    Desktop,
}

impl SourceLinkFormat {
    const ALL: [Self; 3] = [Self::Url, Self::Webloc, Self::Desktop];

    const SYSTEM: Self = if cfg!(target_os = "macos") {
        Self::Webloc
    } else if cfg!(target_os = "linux") {
        Self::Desktop
    } else {
        Self::Url
    };

    pub(crate) fn extension(self) -> &'static str {
        match self {
            Self::Url => "url",
            Self::Webloc => "webloc",
            Self::Desktop => "desktop",
        }
    }

    fn argument(self) -> &'static str {
        match self {
            Self::Url => "--write-url-link",
            Self::Webloc => "--write-webloc-link",
            Self::Desktop => "--write-desktop-link",
        }
    }
}

fn trimmed(value: &Option<String>) -> Option<&str> {
    value
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
}

pub(crate) fn is_thumbnail_extension(extension: &str) -> bool {
    matches!(
        extension,
        "jpg" | "jpeg" | "png" | "webp" | "avif" | "gif" | "bmp" | "tif" | "tiff" | "heic" | "jxl"
    )
}

impl AdvancedOptions {
    pub fn format_selector(&self) -> Option<&str> {
        trimmed(&self.format_selector)
    }

    pub fn chapter_filter(&self) -> Option<&str> {
        trimmed(&self.chapter_filter)
    }

    pub fn writes_standalone_sidecars(&self) -> bool {
        self.writes_noncover_sidecars() || self.thumbnail_selection.is_some()
    }

    pub(crate) fn writes_noncover_sidecars(&self) -> bool {
        self.write_info_json
            || self.write_comments
            || self.write_description
            || self.write_link
            || self.chapter_sidecar.is_some()
    }

    pub fn converts_thumbnails(&self) -> bool {
        self.thumbnail_selection.is_some() && self.thumbnail_format.is_some()
    }

    pub(crate) fn source_link_formats(&self) -> impl Iterator<Item = SourceLinkFormat> + '_ {
        SourceLinkFormat::ALL.into_iter().filter(|format| {
            self.write_link
                && if self.link_formats.is_empty() {
                    *format == SourceLinkFormat::SYSTEM
                } else {
                    self.link_formats.contains(format)
                }
        })
    }

    pub fn matches_sidecar(&self, filename: &str) -> bool {
        let filename = filename.to_ascii_lowercase();
        ((self.write_info_json || self.write_comments || self.embed_info_json)
            && filename.ends_with(".info.json"))
            || (self.write_description && filename.ends_with(".description"))
            || (self.write_link
                && filename.rsplit_once('.').is_some_and(|(_, extension)| {
                    SourceLinkFormat::ALL.into_iter().any(|format| {
                        format.extension() == extension
                            && (self.link_formats.is_empty() || self.link_formats.contains(&format))
                    })
                }))
            || (self.thumbnail_selection.is_some() && self.matches_thumbnail(&filename))
            || self.is_chapter_sidecar(&filename)
    }

    pub(crate) fn is_chapter_sidecar(&self, filename: &str) -> bool {
        self.chapter_sidecar.is_some_and(|format| {
            filename.eq_ignore_ascii_case(&crate::chapter_export::sidecar_name(
                format,
                self.ascii_filenames,
            ))
        })
    }

    pub(crate) fn matches_thumbnail(&self, filename: &str) -> bool {
        let Some((_, extension)) = filename.rsplit_once('.') else {
            return false;
        };
        match self.thumbnail_format {
            Some(format) => format.accepts(extension),
            None => is_thumbnail_extension(extension),
        }
    }

    pub async fn convert_archived_thumbnails(
        &self,
        directory: &Path,
        ffmpeg: &Path,
        cancelled: &mut watch::Receiver<bool>,
    ) -> Result<(), String> {
        let Some(format) = self.thumbnail_format else {
            return Ok(());
        };
        let files = fs::read_dir(directory)
            .and_then(Iterator::collect::<Result<Vec<_>, _>>)
            .map_err(|error| format!("无法读取待归档的封面。{error}"))?;
        for entry in files {
            if *cancelled.borrow() {
                return Err("任务已暂停".into());
            }
            let thumbnail = entry.path();
            let Some(extension) = thumbnail.extension().and_then(|value| value.to_str()) else {
                continue;
            };
            let extension = extension.to_ascii_lowercase();
            if !is_thumbnail_extension(&extension)
                || format.accepts(&extension)
                || !entry.file_type().is_ok_and(|kind| kind.is_file())
            {
                continue;
            }

            let temporary = tempfile::Builder::new()
                .prefix(".qd-cover-")
                .suffix(".part")
                .tempfile_in(directory)
                .map_err(|error| format!("无法创建封面转换临时文件。{error}"))?;
            let mut command = Command::new(ffmpeg);
            #[cfg(windows)]
            command.creation_flags(0x08000000); // CREATE_NO_WINDOW
                                                // Restrict inputs to local files and known image demuxers. AVIF and HEIC use the MOV family.
            command
                .args(["-nostdin", "-hide_banner", "-loglevel", "error", "-y"])
                .args(["-protocol_whitelist", "file", "-format_whitelist"])
                .arg("image2,image2pipe,png_pipe,jpeg_pipe,webp_pipe,bmp_pipe,tiff_pipe,jpegxl_pipe,avif,mov,gif,gif_pipe")
                .arg("-i")
                .arg(&thumbnail)
                .args(["-map", "0:v:0", "-frames:v", "1", "-c:v", format.codec()])
                .args(["-f", "image2", "-update", "1"])
                .arg(temporary.path())
                .stdin(Stdio::null())
                .kill_on_drop(true);
            let output = tokio::select! {
                _ = cancelled.changed() => return Err("任务已暂停".into()),
                result = command.output() => result,
            }
            .map_err(|error| format!("无法启动封面转换。{error}"))?;
            let size = temporary
                .as_file()
                .metadata()
                .map_err(|error| format!("无法读取转换后的封面。{error}"))?
                .len();
            if !output.status.success() || size == 0 {
                let stderr = String::from_utf8_lossy(&output.stderr);
                return Err(format!(
                    "无法转换封面「{}」。{}",
                    entry.file_name().to_string_lossy(),
                    stderr.trim().lines().last().unwrap_or("没有有效的图像输出"),
                ));
            }

            let mut destination = thumbnail.with_extension(format.name());
            if destination.exists() {
                destination = thumbnail.with_extension(format!("{extension}.{}", format.name()));
            }
            if destination.exists() {
                return Err(format!(
                    "封面转换后存在同名文件「{}」。",
                    destination
                        .file_name()
                        .unwrap_or_default()
                        .to_string_lossy(),
                ));
            }
            temporary
                .persist(destination)
                .map_err(|error| format!("无法保存转换后的封面。{}", error.error))?;
            fs::remove_file(thumbnail).map_err(|error| format!("无法清理转换前的封面。{error}"))?;
        }
        Ok(())
    }

    pub fn output_template(&self) -> Option<String> {
        let chapters = self.chapter_filter().is_some();
        let track = self.format_selector().is_some();
        if self.filename_style.is_none()
            && self.filename_stem_limit.is_none()
            && self.filename_replacements.is_empty()
            && !chapters
            && !track
        {
            return None;
        }
        let budget = self.main_stem_budget();
        let mut basename = if self.filename_stem_limit.is_some()
            || !self.filename_replacements.is_empty()
            || matches!(self.filename_style, Some(FilenameStyle::Custom))
        {
            format!("%({}|素材).{budget}B", filename_template::BASENAME)
        } else {
            self.base_template(budget, false)
        };
        if chapters {
            let limit = if track { 36 } else { 48 };
            basename.push_str(&format!(
                " - %(section_number)03d %(section_title).{limit}B"
            ));
        }
        if track {
            basename.push_str(" [%(format_id).30B]");
        }
        basename.push_str(".%(ext)s");
        Some(basename)
    }

    fn base_template(&self, budget: u16, unbounded: bool) -> String {
        let field = |name: &str, limit: u16| {
            if unbounded {
                format!("%({name})s")
            } else {
                format!("%({name}).{limit}B")
            }
        };
        match self.filename_style {
            None => field("title", budget),
            Some(FilenameStyle::TitleId) => {
                format!("{} [{}]", field("title", budget - 23), field("id|素材", 20))
            }
            Some(FilenameStyle::MediaId) => field("id,title|素材", budget),
            Some(FilenameStyle::DateTitle) => {
                format!(
                    "{} - {}",
                    field("upload_date,release_date|未知日期", 12),
                    field("title", budget - 15)
                )
            }
            Some(FilenameStyle::AuthorTitle) => {
                let author = if budget >= 60 {
                    36
                } else {
                    (budget / 3).max(12)
                };
                format!(
                    "{} - {}",
                    field("creator,uploader,channel|未知作者", author),
                    field("title", budget - author - 3)
                )
            }
            Some(FilenameStyle::IndexTitle) => format!(
                "{} - {}",
                filename_template::INDEX_FIELD,
                field("title,id|素材", budget - 13),
            ),
            Some(FilenameStyle::Custom) => unreachable!("custom template has its own renderer"),
        }
    }

    fn main_stem_budget(&self) -> u16 {
        self.filename_stem_budget(
            match (
                self.chapter_filter().is_some(),
                self.format_selector().is_some(),
            ) {
                (true, true) => 80,
                (true, false) => 104,
                (false, true) => 125,
                (false, false) => 160,
            },
        )
    }

    fn filename_stem_budget(&self, maximum: u16) -> u16 {
        self.filename_stem_limit
            .map_or(maximum, |limit| limit.clamp(32, maximum))
    }

    pub fn filename_context_arguments(&self, item: &crate::model::MediaItem) -> Vec<String> {
        use filename_template::{INDEX_FIELD, PLAYLIST_FIELD, SOURCE_FIELD, SOURCE_INDEX};
        let mut args = Vec::new();
        let custom = matches!(self.filename_style, Some(FilenameStyle::Custom))
            .then(|| filename_template::compile(self.filename_template.as_deref()).ok())
            .flatten();
        let contains = |field: &str| custom.as_deref().is_some_and(|text| text.contains(field));
        if matches!(self.filename_style, Some(FilenameStyle::IndexTitle)) || contains(INDEX_FIELD) {
            if let Some(index) = item.source_index.or(item.playlist_index) {
                args.push(format!("--parse-metadata=video:{index}:%({SOURCE_INDEX})s"));
            }
        }
        if contains(SOURCE_FIELD) && !item.source.trim().is_empty() {
            args.push(filename_template::literal_metadata(
                SOURCE_FIELD,
                &item.source,
            ));
        }
        if contains(PLAYLIST_FIELD) {
            if let Some(title) = item
                .playlist_title
                .as_deref()
                .filter(|title| !title.trim().is_empty())
            {
                args.push(filename_template::literal_metadata(PLAYLIST_FIELD, title));
            }
        }
        args
    }

    pub fn validate(&self, target: Target<'_>) -> Result<(), String> {
        filename_template::validate_replacements(&self.filename_replacements)?;
        if let Some(tags) = &self.media_tags {
            tags.validate(target, self.embed_metadata)?;
        }
        if self.tag_by_collection
            && (!self.embed_metadata || !crate::media_tags::MediaTags::supports_collection(target))
        {
            return Err("合集标签需要启用元数据写入并使用支持专辑和曲目编号的导出格式。".into());
        }
        if matches!(self.filename_style, Some(FilenameStyle::Custom)) {
            filename_template::compile(self.filename_template.as_deref())?;
        }
        if self
            .filename_stem_limit
            .is_some_and(|limit| !(32..=160).contains(&limit))
        {
            return Err("文件名主体长度应为 32 至 160 字节".into());
        }
        for (value, label) in [
            (&self.format_selector, "yt-dlp 格式选择"),
            (&self.format_sort, "格式排序"),
            (&self.chapter_filter, "章节筛选"),
            (&self.remove_chapters, "章节移除"),
        ] {
            if value.as_deref().is_some_and(|value| {
                value.chars().count() > 240 || value.chars().any(char::is_control)
            }) {
                return Err(format!("{label}须为 240 字符以内的单行文本"));
            }
        }
        if self.format_sort_force && trimmed(&self.format_sort).is_none() {
            return Err("优先使用自定义排序需要先填写格式排序".into());
        }

        let chapter_filter = self.chapter_filter();
        let remove_chapters = trimmed(&self.remove_chapters);
        if chapter_filter.is_some_and(|value| value.starts_with('*')) {
            return Err("按时间截取请使用起止时间。这里填写章节标题匹配规则".into());
        }
        if (chapter_filter.is_some() || remove_chapters.is_some()) && !target.is_video() {
            return Err("章节筛选和移除需要导出视频".into());
        }
        if (target.is_clipping() || chapter_filter.is_some())
            && (remove_chapters.is_some() || self.split_chapters || !self.sponsor_remove.is_empty())
        {
            return Err("截取片段或筛选章节时，请关闭章节拆分和片段移除".into());
        }
        if target.is_clipping() && chapter_filter.is_some() {
            return Err("时间截取和按标题筛选章节只能选一项".into());
        }
        if self.embed_subtitles && (!target.supports_subtitles() || chapter_filter.is_some()) {
            return Err("嵌入字幕需要完整视频和带时间轴的字幕，WebM 需选择 VTT".into());
        }
        if self.embed_cover && !target.supports_cover() {
            return Err("所选导出格式无法嵌入封面".into());
        }
        if self.embed_info_json && !target.supports_attachment() {
            return Err("信息 JSON 只能作为附件嵌入 MKV".into());
        }
        if (self.audio_multistreams || self.video_multistreams)
            && (!target.is_video() || self.format_selector().is_none())
        {
            return Err("多轨合并需要在视频模式填写含有多个轨道的格式选择式".into());
        }
        if !target.is_media()
            && (self.format_selector().is_some()
                || trimmed(&self.format_sort).is_some()
                || self.prefer_free_formats
                || self.check_formats
                || self.format_check.is_some()
                || self.media_fixup.is_some()
                || self.embed_metadata
                || self.embed_chapters
                || self.split_chapters
                || !self.sponsor_mark.is_empty()
                || !self.sponsor_remove.is_empty()
                || self.live_from_start
                || self.wait_for_video.is_some())
        {
            return Err("当前高级选项需要导出视频或音频".into());
        }
        if self
            .sponsor_remove
            .iter()
            .any(|category| !category.removable())
        {
            return Err("精彩时刻和章节只支持 SponsorBlock 标记".into());
        }
        if self
            .sponsor_mark
            .iter()
            .any(|category| self.sponsor_remove.contains(category))
        {
            return Err("同一类片段只能标记或移除".into());
        }
        if self
            .wait_for_video
            .is_some_and(|seconds| !(5..=3600).contains(&seconds))
        {
            return Err("开播检查间隔应为 5 到 3600 秒".into());
        }
        if self.thumbnail_format.is_some() && self.thumbnail_selection.is_none() {
            return Err("请先选择保存哪些封面，再选择转换格式".into());
        }
        if let Some(choice) = &self.thumbnail_choice {
            choice.validate()?;
            if !matches!(self.thumbnail_selection, Some(ThumbnailSelection::Best)) {
                return Err("请选择保存单张来源封面。".into());
            }
        }
        Ok(())
    }

    pub fn filename_arguments(&self) -> Result<Vec<String>, String> {
        let mut args = Vec::new();
        if self.ascii_filenames {
            args.push("--restrict-filenames".into());
        }
        if matches!(self.filename_style, Some(FilenameStyle::Custom)) {
            args.extend(filename_template::arguments(
                self.filename_template.as_deref(),
                &self.filename_replacements,
            )?);
        } else if self.filename_stem_limit.is_some() || !self.filename_replacements.is_empty() {
            args.extend(filename_template::basename_arguments(
                &self.base_template(
                    self.main_stem_budget(),
                    !self.filename_replacements.is_empty(),
                ),
                &self.filename_replacements,
            )?);
        }
        Ok(args)
    }

    pub(crate) fn format_check(&self) -> Option<FormatCheck> {
        self.format_check
            .or(self.check_formats.then_some(FormatCheck::Selected))
    }

    pub fn format_arguments(&self) -> Vec<String> {
        let mut args = Vec::new();
        if let Some(check) = self.format_check() {
            args.push(
                match check {
                    FormatCheck::Selected => "--check-formats",
                    FormatCheck::All => "--check-all-formats",
                    FormatCheck::Disabled => "--no-check-formats",
                }
                .into(),
            );
        }
        for (enabled, flag) in [
            (self.prefer_free_formats, "--prefer-free-formats"),
            (self.audio_multistreams, "--audio-multistreams"),
            (self.video_multistreams, "--video-multistreams"),
        ] {
            if enabled {
                args.push(flag.into());
            }
        }
        if let Some(sort) = trimmed(&self.format_sort) {
            // Keep the value with its flag so even an expression beginning with '-' is data.
            args.push(format!("--format-sort={sort}"));
            if self.format_sort_force {
                args.push("--format-sort-force".into());
            }
        }
        args
    }

    pub fn arguments(&self, target: Target<'_>) -> Result<Vec<String>, String> {
        self.validate(target)?;
        let mut args = self.filename_arguments()?;
        args.extend(self.format_arguments());
        if let Some(policy) = self.media_fixup {
            args.push(policy.argument().into());
        }
        if let Some(tags) = &self.media_tags {
            args.extend(tags.arguments());
        }
        for (enabled, flag) in [
            (self.embed_metadata, "--embed-metadata"),
            (self.embed_cover, "--embed-thumbnail"),
            (self.embed_subtitles, "--embed-subs"),
            (self.embed_info_json, "--embed-info-json"),
            (
                self.write_info_json || self.write_comments || self.embed_info_json,
                "--write-info-json",
            ),
            (self.write_comments, "--write-comments"),
            (self.write_description, "--write-description"),
            (
                self.write_link && self.link_formats.is_empty(),
                "--write-link",
            ),
            (self.live_from_start, "--live-from-start"),
        ] {
            if enabled {
                args.push(flag.to_owned());
            }
        }
        if self.write_link {
            args.extend(
                self.link_formats
                    .iter()
                    .map(|format| format.argument().to_owned()),
            );
        }

        if self.embed_chapters || !self.sponsor_mark.is_empty() {
            args.push("--embed-chapters".into());
        } else if self.embed_metadata {
            args.push("--no-embed-chapters".into());
        }
        if self.embed_metadata && !self.embed_info_json {
            args.push("--no-embed-info-json".into());
        }
        if let Some(pattern) = self.chapter_filter() {
            args.push(format!("--download-sections={pattern}"));
            args.push("--force-keyframes-at-cuts".into());
        }
        if let Some(pattern) = trimmed(&self.remove_chapters) {
            args.push(format!("--remove-chapters={pattern}"));
        }
        if self.split_chapters {
            let custom = matches!(self.filename_style, Some(FilenameStyle::Custom))
                || !self.filename_replacements.is_empty();
            let has_track = self.format_selector().is_some();
            let template = if custom && has_track {
                let limit = self.filename_stem_budget(65);
                format!("chapter:章节/%(__qd_filename|素材).{limit}B - %(section_number)03d %(section_title).45B [%(format_id).30B].%(ext)s")
            } else if custom {
                let limit = self.filename_stem_budget(80);
                format!("chapter:章节/%(__qd_filename|素材).{limit}B - %(section_number)03d %(section_title).55B.%(ext)s")
            } else if has_track {
                let limit = self.filename_stem_budget(95);
                format!("chapter:章节/%(section_number)03d - %(section_title).{limit}B [%(format_id).30B].%(ext)s")
            } else {
                let limit = self.filename_stem_budget(125);
                format!("chapter:章节/%(section_number)03d - %(section_title).{limit}B.%(ext)s")
            };
            args.extend(["--split-chapters".into(), "--output".into(), template]);
        }
        if let Some(selection) = self.thumbnail_selection {
            args.push(match selection {
                ThumbnailSelection::Best => "--write-thumbnail".into(),
                ThumbnailSelection::All => "--write-all-thumbnails".into(),
            });
        }
        for (flag, categories) in [
            ("--sponsorblock-mark", &self.sponsor_mark),
            ("--sponsorblock-remove", &self.sponsor_remove),
        ] {
            if !categories.is_empty() {
                let mut names: Vec<_> = categories.iter().map(|category| category.name()).collect();
                names.sort_unstable();
                names.dedup();
                args.push(format!("{flag}={}", names.join(",")));
            }
        }
        if let Some(seconds) = self.wait_for_video {
            args.push(format!("--wait-for-video={seconds}"));
        }
        Ok(args)
    }

    pub(crate) fn resolved_media_tags(
        &self,
        item: &crate::model::MediaItem,
    ) -> Option<crate::media_tags::MediaTags> {
        crate::media_tags::MediaTags::resolve(
            self.media_tags.as_ref(),
            self.tag_by_collection,
            item,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn video(container: &str) -> Target<'_> {
        Target::Video {
            container,
            clipping: false,
            subtitle_format: "srt",
        }
    }

    #[test]
    fn missing_fields_default_and_default_is_inert() {
        let options: AdvancedOptions = serde_json::from_str("{}").unwrap();
        assert_eq!(options.format_selector(), None);
        assert_eq!(options.output_template(), None);
        assert!(options.arguments(Target::Sidecars).unwrap().is_empty());
    }

    #[test]
    fn format_checks_keep_legacy_recipes_and_apply_one_flag() {
        let legacy: AdvancedOptions = serde_json::from_str(r#"{"checkFormats":true}"#).unwrap();
        let selected: AdvancedOptions =
            serde_json::from_str(r#"{"formatCheck":"selected"}"#).unwrap();
        assert_eq!(legacy.arguments(video("mp4")).unwrap(), ["--check-formats"]);
        assert_eq!(
            legacy.arguments(video("mp4")).unwrap(),
            selected.arguments(video("mp4")).unwrap()
        );

        let all: AdvancedOptions =
            serde_json::from_str(r#"{"checkFormats":true,"formatCheck":"all"}"#).unwrap();
        let disabled: AdvancedOptions =
            serde_json::from_str(r#"{"checkFormats":true,"formatCheck":"disabled"}"#).unwrap();
        assert_eq!(
            all.arguments(video("mp4")).unwrap(),
            ["--check-all-formats"]
        );
        assert_eq!(
            disabled.arguments(video("mp4")).unwrap(),
            ["--no-check-formats"]
        );
        assert!(disabled.arguments(Target::Sidecars).is_err());
    }

    #[test]
    fn media_fixup_passes_a_single_typed_policy_and_requires_media() {
        for (stored, arg) in [
            ("warn", "--fixup=warn"),
            ("never", "--fixup=never"),
            ("force", "--fixup=force"),
        ] {
            let options: AdvancedOptions =
                serde_json::from_value(serde_json::json!({"mediaFixup": stored})).unwrap();
            assert_eq!(options.arguments(video("mp4")).unwrap(), [arg]);
            assert_eq!(
                options
                    .arguments(Target::Audio {
                        format: "original",
                        clipping: false
                    })
                    .unwrap(),
                [arg]
            );
            assert!(options.arguments(Target::Sidecars).is_err());
            assert_eq!(
                serde_json::to_value(&options).unwrap()["mediaFixup"],
                stored
            );
        }
        assert!(serde_json::from_str::<AdvancedOptions>(r#"{"mediaFixup":"other"}"#).is_err());
        assert!(AdvancedOptions::default()
            .arguments(video("mp4"))
            .unwrap()
            .is_empty());
    }

    #[test]
    fn forced_format_sort_requires_an_expression() {
        let mut options = AdvancedOptions {
            format_sort_force: true,
            format_sort: Some("   ".into()),
            ..AdvancedOptions::default()
        };
        assert!(options.arguments(video("mp4")).is_err());
        options.format_sort = Some(" -res,+size ".into());
        assert_eq!(
            options.arguments(video("mp4")).unwrap(),
            ["--format-sort=-res,+size", "--format-sort-force"]
        );
        assert!(options.arguments(Target::Sidecars).is_err());
    }

    #[test]
    fn flags_preserve_expressions_and_select_metadata_independently() {
        let options: AdvancedOptions = serde_json::from_str(
            r#"{
            "formatSelector":"bv+140+251", "formatSort":"-res,+size", "audioMultistreams":true,
            "embedMetadata":true, "embedInfoJson":true, "writeComments":true,
            "sponsorMark":["sponsor","chapter","sponsor"],
            "sponsorRemove":["intro"], "splitChapters":true,
            "waitForVideo":45, "liveFromStart":true
        }"#,
        )
        .unwrap();
        let args = options.arguments(video("mkv")).unwrap();
        for flag in [
            "--format-sort=-res,+size",
            "--audio-multistreams",
            "--embed-metadata",
            "--embed-info-json",
            "--write-info-json",
            "--write-comments",
            "--embed-chapters",
            "--sponsorblock-mark=chapter,sponsor",
            "--sponsorblock-remove=intro",
            "--split-chapters",
            "--wait-for-video=45",
            "--live-from-start",
        ] {
            assert!(args.iter().any(|arg| arg == flag), "missing {flag}");
        }
        assert_eq!(options.format_selector(), Some("bv+140+251"));
        assert!(options.output_template().unwrap().contains("%(format_id)"));
        assert!(args.iter().any(|arg| arg.starts_with("chapter:章节/")));
    }

    #[test]
    fn sidecars_can_save_info_and_comments() {
        let options = AdvancedOptions {
            write_comments: true,
            write_link: true,
            ..Default::default()
        };
        assert!(options.writes_standalone_sidecars());
        assert!(options.matches_sidecar("样本.info.json"));
        assert!(options.matches_sidecar("来源.webloc"));
        assert!(!options.matches_sidecar("样本.en.json"));
        assert_eq!(
            options.arguments(Target::Sidecars).unwrap(),
            ["--write-info-json", "--write-comments", "--write-link",]
        );
    }

    #[test]
    fn link_formats_select_exact_flags_and_keep_legacy_system_defaults() {
        use SourceLinkFormat::{Desktop, Url, Webloc};
        let legacy: AdvancedOptions = serde_json::from_str(r#"{"writeLink":true}"#).unwrap();
        assert_eq!(
            legacy.arguments(Target::Sidecars).unwrap(),
            ["--write-link"]
        );
        assert_eq!(
            legacy.source_link_formats().collect::<Vec<_>>(),
            [SourceLinkFormat::SYSTEM]
        );

        let mut options: AdvancedOptions =
            serde_json::from_str(r#"{"writeLink":true,"linkFormats":["desktop","url","desktop"]}"#)
                .unwrap();
        assert_eq!(
            options.arguments(Target::Sidecars).unwrap(),
            ["--write-url-link", "--write-desktop-link"]
        );
        assert_eq!(
            options.source_link_formats().collect::<Vec<_>>(),
            [Url, Desktop]
        );
        assert!(options.matches_sidecar("来源.URL"));
        assert!(!options.matches_sidecar("来源.webloc"));

        options.link_formats = BTreeSet::from([Webloc]);
        assert_eq!(
            options.arguments(Target::Sidecars).unwrap(),
            ["--write-webloc-link"]
        );
        options.write_link = false;
        assert!(options.arguments(Target::Sidecars).unwrap().is_empty());
        assert_eq!(options.source_link_formats().count(), 0);
        assert!(!options.matches_sidecar("来源.webloc"));
    }

    #[test]
    fn archived_covers_count_as_pack_outputs_and_check_requested_format() {
        let options: AdvancedOptions =
            serde_json::from_str(r#"{"thumbnailSelection":"all","thumbnailFormat":"png"}"#)
                .unwrap();
        assert!(options.writes_standalone_sidecars());
        assert!(options.converts_thumbnails());
        assert!(options.matches_sidecar("标题_1.PNG"));
        assert!(!options.matches_sidecar("标题_1.webp"));
        assert!(!options.matches_sidecar("标题.en.txt"));
        assert_eq!(
            options.arguments(Target::Sidecars).unwrap(),
            ["--write-all-thumbnails"],
        );

        let original = AdvancedOptions {
            thumbnail_selection: Some(ThumbnailSelection::Best),
            ..Default::default()
        };
        assert!(!original.converts_thumbnails());
        assert!(original.matches_sidecar("标题.avif"));
        assert!(!original.matches_sidecar("标题.mp4"));
        assert_eq!(
            original.arguments(Target::Sidecars).unwrap(),
            ["--write-thumbnail"]
        );

        let orphan_format = AdvancedOptions {
            thumbnail_format: Some(ThumbnailFormat::Jpg),
            ..Default::default()
        };
        assert!(orphan_format.validate(Target::Sidecars).is_err());
    }

    #[tokio::test]
    #[ignore = "requires bundled FFmpeg with AVIF encoder"]
    async fn converts_an_avif_cover_without_replacing_its_jpeg_neighbor() {
        let directory = tempfile::tempdir().unwrap();
        let ffmpeg = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("bundled")
            .join(format!("ffmpeg{}", std::env::consts::EXE_SUFFIX));
        for filename in ["cover.jpg", "cover.avif"] {
            let output = Command::new(&ffmpeg)
                .args([
                    "-hide_banner",
                    "-loglevel",
                    "error",
                    "-f",
                    "lavfi",
                    "-i",
                    "color=c=green:s=48x32",
                    "-frames:v",
                    "1",
                ])
                .arg(directory.path().join(filename))
                .output()
                .await
                .unwrap();
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
        }
        let original = fs::read(directory.path().join("cover.jpg")).unwrap();
        let options = AdvancedOptions {
            thumbnail_selection: Some(ThumbnailSelection::All),
            thumbnail_format: Some(ThumbnailFormat::Jpg),
            ..Default::default()
        };
        let (_sender, mut receiver) = watch::channel(false);
        options
            .convert_archived_thumbnails(directory.path(), &ffmpeg, &mut receiver)
            .await
            .unwrap();
        assert_eq!(
            fs::read(directory.path().join("cover.jpg")).unwrap(),
            original
        );
        assert!(fs::read(directory.path().join("cover.avif.jpg"))
            .unwrap()
            .starts_with(&[0xff, 0xd8]));
        assert!(!directory.path().join("cover.avif").exists());
    }

    #[test]
    fn naming_recipe_combines_bounded_fields_with_chapter_and_format_suffixes() {
        let options: AdvancedOptions = serde_json::from_str(
            r#"{"filenameStyle":"author-title","chapterFilter":"第.*章","formatSelector":"18,22"}"#,
        )
        .unwrap();
        let template = options.output_template().unwrap();
        assert_eq!(
            template,
            "%(creator,uploader,channel|未知作者).36B - %(title).41B - %(section_number)03d %(section_title).36B [%(format_id).30B].%(ext)s",
        );
        assert!(!template.contains('/') && !template.contains('\\'));
        assert!(options.validate(video("mp4")).is_ok());

        let date = AdvancedOptions {
            filename_style: Some(FilenameStyle::DateTitle),
            ..Default::default()
        };
        assert_eq!(
            date.output_template().as_deref(),
            Some("%(upload_date,release_date|未知日期).12B - %(title).145B.%(ext)s"),
        );
        assert!(date.arguments(Target::Sidecars).unwrap().is_empty());
    }

    #[test]
    fn invalid_media_combinations_are_rejected() {
        let subtitles = AdvancedOptions {
            embed_subtitles: true,
            ..Default::default()
        };
        assert!(subtitles.validate(video("webm")).is_err());
        assert!(subtitles
            .validate(Target::Video {
                container: "webm",
                clipping: false,
                subtitle_format: "vtt"
            })
            .is_ok());
        assert!(subtitles
            .validate(Target::Video {
                container: "mp4",
                clipping: true,
                subtitle_format: "srt"
            })
            .is_err());
        let cover = AdvancedOptions {
            embed_cover: true,
            ..Default::default()
        };
        assert!(cover
            .validate(Target::Audio {
                format: "wav",
                clipping: false
            })
            .is_err());
        let multi = AdvancedOptions {
            audio_multistreams: true,
            ..Default::default()
        };
        assert!(multi.validate(video("mkv")).is_err());
    }

    #[test]
    fn chapter_patterns_are_single_arguments_with_unique_filenames() {
        let options = AdvancedOptions {
            chapter_filter: Some("^第一章|^第二章".into()),
            ..Default::default()
        };
        assert!(options
            .arguments(video("mp4"))
            .unwrap()
            .contains(&"--download-sections=^第一章|^第二章".to_owned()));
        assert!(options
            .output_template()
            .unwrap()
            .contains("%(section_number)"));
        assert!(options
            .validate(Target::Audio {
                format: "m4a",
                clipping: false
            })
            .is_err());
        assert!(options
            .validate(Target::Video {
                container: "mp4",
                clipping: true,
                subtitle_format: "srt"
            })
            .is_err());
    }
}
