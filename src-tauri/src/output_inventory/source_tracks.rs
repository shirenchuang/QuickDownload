use crate::engine::{describe_saved_track, SourceTrackDescription};
use serde::de::{DeserializeSeed, IgnoredAny, MapAccess, SeqAccess, Visitor};
use serde::Deserializer;
use serde_json::Value;
use std::fmt;

pub(super) const TRACK_FIELDS: &[&str] = &[
    "format_id",
    "vcodec",
    "acodec",
    "width",
    "height",
    "fps",
    "dynamic_range",
    "protocol",
    "language",
    "format_note",
    "audio_channels",
];
const MAX_SELECTED: usize = 64;

pub(super) struct TrackRows {
    limit: usize,
    expand_downloads: bool,
}

impl TrackRows {
    pub(super) fn catalog() -> Self {
        Self {
            limit: 2048,
            expand_downloads: false,
        }
    }

    pub(super) fn requested(expand_downloads: bool) -> Self {
        Self {
            limit: MAX_SELECTED,
            expand_downloads,
        }
    }
}

impl<'de> DeserializeSeed<'de> for TrackRows {
    type Value = Vec<SourceTrackDescription>;

    fn deserialize<D: Deserializer<'de>>(self, input: D) -> Result<Self::Value, D::Error> {
        input.deserialize_any(self)
    }
}

impl<'de> Visitor<'de> for TrackRows {
    type Value = Vec<SourceTrackDescription>;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("a yt-dlp format array")
    }

    fn visit_seq<S: SeqAccess<'de>>(self, mut seq: S) -> Result<Self::Value, S::Error> {
        let mut tracks = Vec::new();
        while tracks.len() < self.limit {
            let Some(format) = seq.next_element::<Value>()? else {
                return Ok(tracks);
            };
            if let Some(requested) = format["requested_formats"]
                .as_array()
                .filter(|rows| self.expand_downloads && !rows.is_empty())
            {
                tracks.extend(
                    requested
                        .iter()
                        .filter_map(describe_saved_track)
                        .take(self.limit - tracks.len()),
                );
            } else if let Some(track) = describe_saved_track(&format) {
                tracks.push(track);
            }
        }
        while seq.next_element::<IgnoredAny>()?.is_some() {}
        Ok(tracks)
    }

    // Old copies sometimes contain a null or a differently shaped placeholder.
    fn visit_unit<E: serde::de::Error>(self) -> Result<Self::Value, E> {
        Ok(Vec::new())
    }

    fn visit_map<M: MapAccess<'de>>(self, mut fields: M) -> Result<Self::Value, M::Error> {
        while fields.next_entry::<IgnoredAny, IgnoredAny>()?.is_some() {}
        Ok(Vec::new())
    }

    fn visit_bool<E: serde::de::Error>(self, _: bool) -> Result<Self::Value, E> {
        self.visit_unit()
    }

    fn visit_u64<E: serde::de::Error>(self, _: u64) -> Result<Self::Value, E> {
        self.visit_unit()
    }

    fn visit_i64<E: serde::de::Error>(self, _: i64) -> Result<Self::Value, E> {
        self.visit_unit()
    }

    fn visit_f64<E: serde::de::Error>(self, _: f64) -> Result<Self::Value, E> {
        self.visit_unit()
    }

    fn visit_str<E: serde::de::Error>(self, _: &str) -> Result<Self::Value, E> {
        self.visit_unit()
    }
}

pub(super) fn resolve(
    top: &Value,
    requested: Vec<SourceTrackDescription>,
    downloads: Vec<SourceTrackDescription>,
    catalog: &[SourceTrackDescription],
) -> Vec<SourceTrackDescription> {
    if !requested.is_empty() {
        return requested;
    }
    if !downloads.is_empty() {
        return downloads;
    }
    let Some(mut recorded) = describe_saved_track(top) else {
        return Vec::new();
    };
    let unique = |id: &str| {
        let mut matches = catalog.iter().filter(|track| track.id == id);
        let track = matches.next()?;
        matches.next().is_none().then_some(track.clone())
    };
    if let Some(track) = unique(&recorded.id) {
        return vec![track];
    }
    if recorded.id.contains('+') {
        // yt-dlp's cleaned JSON can preserve only the joined selection and the catalog.
        let ids = recorded.id.split('+');
        if ids.clone().count() <= MAX_SELECTED {
            if let Some(tracks) = ids.map(unique).collect::<Option<Vec<_>>>() {
                return tracks;
            }
        }
        recorded.kind = "unknown";
    }
    vec![recorded]
}
