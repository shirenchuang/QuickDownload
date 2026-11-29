use super::{
    audio_preference::{canonical_code, Fallback},
    Subtitle,
};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;

#[derive(Clone, Debug, Eq, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SubtitlePreference {
    pub languages: Vec<String>,
    #[serde(default)]
    pub fallback: Fallback,
    #[serde(default, skip_serializing_if = "Mode::is_first")]
    pub mode: Mode,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub manual_only: bool,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Mode {
    #[default]
    First,
    Each,
    RequireAll,
}

impl Mode {
    fn is_first(&self) -> bool {
        *self == Self::First
    }
}

impl SubtitlePreference {
    pub fn validate(&self) -> Result<(), String> {
        if !(1..=6).contains(&self.languages.len()) {
            return Err("请选择 1 到 6 种字幕语言".into());
        }
        let mut seen = HashSet::new();
        for code in &self.languages {
            let code =
                canonical_code(code).ok_or("字幕语言请填写有效的代码，例如 zh、en-US 或 ja")?;
            if !seen.insert(code) {
                return Err("字幕语言优先级中有重复的语言".into());
            }
        }
        Ok(())
    }

    pub(crate) fn normalized(&self) -> Self {
        Self {
            languages: self
                .languages
                .iter()
                .filter_map(|code| canonical_code(code))
                .collect(),
            fallback: if self.mode == Mode::RequireAll {
                Fallback::Required
            } else {
                self.fallback
            },
            mode: self.mode,
            manual_only: self.manual_only,
        }
    }

    pub(super) fn select<'a>(&self, subtitles: &'a [Subtitle]) -> Vec<&'a Subtitle> {
        let languages = self.normalized().languages;
        let selected: Vec<_> = self
            .language_matches(subtitles, &languages)
            .into_iter()
            .flatten()
            .collect();
        if self.mode == Mode::RequireAll && selected.len() != self.languages.len() {
            return Vec::new();
        }
        if selected.is_empty()
            && self.mode != Mode::RequireAll
            && self.fallback == Fallback::Automatic
        {
            self.available(subtitles)
                .min_by_key(|track| track.automatic)
                .into_iter()
                .collect()
        } else {
            selected
        }
    }

    pub(super) fn missing_languages(
        &self,
        subtitles: &[Subtitle],
        selected: &[&Subtitle],
    ) -> Vec<String> {
        let languages = self.normalized().languages;
        if self.mode != Mode::Each {
            return if selected.is_empty() {
                languages
            } else {
                Vec::new()
            };
        }
        self.language_matches(subtitles, &languages)
            .into_iter()
            .zip(languages)
            .filter_map(|(track, language)| track.is_none().then_some(language))
            .collect()
    }

    fn available<'a>(&self, subtitles: &'a [Subtitle]) -> impl Iterator<Item = &'a Subtitle> + 'a {
        let manual_only = self.manual_only;
        subtitles
            .iter()
            .filter(move |track| track.id != "live_chat" && !(manual_only && track.automatic))
    }

    fn language_matches<'a>(
        &self,
        subtitles: &'a [Subtitle],
        languages: &[String],
    ) -> Vec<Option<&'a Subtitle>> {
        let coded: Vec<_> = self
            .available(subtitles)
            .filter_map(|track| Some((track, track_language(&track.id)?)))
            .collect();
        let best = |language: &str, used: &HashSet<&'a str>| {
            coded
                .iter()
                .filter(|(track, code)| {
                    !used.contains(track.id.as_str())
                        && (code == language
                            || code
                                .strip_prefix(language)
                                .is_some_and(|suffix| suffix.starts_with('-')))
                })
                .min_by_key(|(track, code)| (track.automatic, code != language))
                .map(|(track, _)| *track)
        };
        let mut used = HashSet::new();
        if self.mode == Mode::First {
            return vec![languages.iter().find_map(|language| best(language, &used))];
        }
        let mut order: Vec<_> = (0..languages.len()).collect();
        // Resolve specific codes first so a broad language does not consume their only match.
        order.sort_by_key(|&index| std::cmp::Reverse(languages[index].len()));
        let mut tracks = vec![None; languages.len()];
        for index in order {
            if let Some(track) = best(&languages[index], &used) {
                used.insert(track.id.as_str());
                tracks[index] = Some(track);
            }
        }
        tracks
    }
}

pub(crate) fn track_language(id: &str) -> Option<String> {
    let code = id.to_ascii_lowercase().replace('_', "-");
    let code = code.strip_prefix("ai-").unwrap_or(&code);
    canonical_code(code.strip_suffix("-orig").unwrap_or(code))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn subtitle(id: &str, automatic: bool) -> Subtitle {
        Subtitle {
            id: id.into(),
            label: id.into(),
            automatic,
            formats: vec!["vtt".into()],
        }
    }

    #[test]
    fn first_matching_language_prefers_manual_and_matches_codes_without_changing_track_ids() {
        let tracks = [
            subtitle("ai-zh", true),
            subtitle("zho_TW", false),
            subtitle("en-orig", true),
            subtitle("eng-US", false),
            subtitle("fr", false),
        ];
        let mut options = SubtitlePreference {
            languages: vec!["EN".into(), "zh".into()],
            fallback: Fallback::Required,
            mode: Mode::First,
            manual_only: false,
        };
        assert_eq!(options.select(&tracks)[0].id, "eng-US");
        options.languages.reverse();
        assert_eq!(options.select(&tracks)[0].id, "zho_TW");
        assert_eq!(options.select(&tracks[2..])[0].id, "eng-US");
        options.languages = vec!["CHi_tw".into(), "en-gb".into()];
        assert_eq!(options.select(&tracks)[0].id, "zho_TW");
        assert_eq!(options.normalized().languages, ["zh-tw", "en-gb"]);
        options.languages = vec!["zh".into(), "eng".into()];
        assert_eq!(options.select(&tracks[..1])[0].id, "ai-zh");
        options.manual_only = true;
        assert!(options.select(&tracks[..1]).is_empty());
        options.fallback = Fallback::Automatic;
        assert_eq!(options.select(&tracks[4..])[0].id, "fr");
        options.languages = vec!["zh".into(), "zho".into()];
        assert!(options.validate().is_err());
        assert!(options.select(&[subtitle("live_chat", false)]).is_empty());
    }

    #[test]
    fn each_language_reserves_specific_tracks_and_required_mode_rejects_partial_sets() {
        let tracks = [
            subtitle("zho_TW", false),
            subtitle("ai-zh", true),
            subtitle("en-orig", true),
            subtitle("eng", false),
        ];
        let mut options: SubtitlePreference =
            serde_json::from_str(r#"{"languages":["zh","zh-TW","en"]}"#).unwrap();
        assert_eq!(options.mode, Mode::First);
        assert!(serde_json::to_value(&options)
            .unwrap()
            .get("mode")
            .is_none());
        let ids = |options: &SubtitlePreference, tracks: &[Subtitle]| {
            options
                .select(tracks)
                .into_iter()
                .map(|track| track.id.clone())
                .collect::<Vec<_>>()
        };
        options.mode = Mode::Each;
        assert_eq!(ids(&options, &tracks), ["ai-zh", "zho_TW", "eng"]);
        options.manual_only = true;
        assert_eq!(ids(&options, &tracks), ["zho_TW", "eng"]);
        assert_eq!(options.missing_languages(&tracks, &options.select(&tracks)), ["zh"]);
        assert_eq!(ids(&options, &[subtitle("fr", false)]), ["fr"]);
        options.mode = Mode::RequireAll;
        assert!(ids(&options, &tracks).is_empty());
        assert_eq!(options.missing_languages(&tracks, &[]), ["zh", "zh-tw", "en"]);
        assert!(ids(&options, &[subtitle("fr", false)]).is_empty());
        options.manual_only = false;
        assert_eq!(ids(&options, &tracks), ["ai-zh", "zho_TW", "eng"]);
        let serialized = serde_json::to_value(options.normalized()).unwrap();
        assert_eq!(serialized["mode"], "requireAll");
        assert_eq!(serialized["fallback"], "required");
    }
}
