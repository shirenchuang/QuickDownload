use crate::{
    model::{subtitle_preference::SubtitlePreference, DownloadOptions, Mode, SubtitleSelection},
    subtitle_formats,
};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum Selection {
    Automatic,
    AllManual,
    ExistingTracks,
    Priority { preference: SubtitlePreference },
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Settings {
    pub save_sidecars: bool,
    pub embed: bool,
    pub format: String,
    pub selection: Selection,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct View {
    pub settings: Settings,
    pub can_toggle_sidecars: bool,
    pub embeddable_formats: Vec<&'static str>,
}

impl View {
    pub(super) fn for_options(options: &DownloadOptions) -> Option<Self> {
        if matches!(options.mode, Mode::Audio | Mode::Cover | Mode::Chat) {
            return None;
        }
        let selection = match options.subtitle_selection() {
            SubtitleSelection::Preferred => Selection::Automatic,
            SubtitleSelection::AllManual => Selection::AllManual,
            SubtitleSelection::Language(_) | SubtitleSelection::Tracks(_) => {
                Selection::ExistingTracks
            }
            SubtitleSelection::Priority(preference) => Selection::Priority {
                preference: preference.normalized(),
            },
        };
        let embeddable_formats =
            if options.wants_video() && options.advanced.chapter_filter().is_none() {
                ["srt", "vtt", "ass"]
                    .into_iter()
                    .filter(|format| subtitle_formats::can_embed(&options.container, format))
                    .collect()
            } else {
                Vec::new()
            };
        Some(Self {
            settings: Settings {
                save_sidecars: options.saves_subtitle_sidecars(),
                embed: options.advanced.embed_subtitles,
                format: options.subtitle_format.clone(),
                selection,
            },
            can_toggle_sidecars: !options.exports_only_subtitles(),
            embeddable_formats,
        })
    }
}

impl Settings {
    pub(crate) fn apply(self, options: &mut DownloadOptions) -> Result<(), String> {
        match options.mode {
            Mode::Video => options.include_subtitles = self.save_sidecars,
            Mode::Pack => options.pack_subtitles = self.save_sidecars,
            Mode::Subs if self.save_sidecars => {}
            Mode::Subs => return Err("仅字幕订阅需要保存字幕文件".into()),
            Mode::Audio => return Err("这个订阅的导出内容为音频".into()),
            Mode::Cover => return Err("这个订阅的导出内容为封面".into()),
            Mode::Chat => return Err("回放聊天作为单独的 JSON 文件保存".into()),
        }
        options.advanced.embed_subtitles = self.embed;
        options.subtitle_format = self.format;
        match self.selection {
            Selection::ExistingTracks
                if matches!(
                    options.subtitle_selection(),
                    SubtitleSelection::Language(_) | SubtitleSelection::Tracks(_)
                ) => {}
            Selection::ExistingTracks => return Err("这个订阅没有可沿用的手选字幕轨".into()),
            selection => {
                options.subtitle_tracks.clear();
                options.subtitle_language =
                    matches!(selection, Selection::AllManual).then(|| "@manual".into());
                options.subtitle_preference = if let Selection::Priority { preference } = selection
                {
                    preference.validate()?;
                    Some(preference.normalized())
                } else {
                    None
                };
            }
        }
        options.validate()
    }
}
