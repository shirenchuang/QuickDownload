use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Policy {
    Warn,
    Never,
    Force,
}

impl Policy {
    pub(crate) fn argument(self) -> &'static str {
        match self {
            Self::Warn => "--fixup=warn",
            Self::Never => "--fixup=never",
            Self::Force => "--fixup=force",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Issue {
    AspectRatio,
    DashAudio,
    HlsContainer,
    DuplicateMoov,
    Timestamps,
    Duration,
}

impl Issue {
    pub(crate) fn from_warning(line: &str) -> Option<Self> {
        let (_, warning) = line.strip_prefix("WARNING:")?.split_once(": ")?;
        [
            ("Non-uniform pixel ratio ", Self::AspectRatio),
            (
                "writing DASH m4a. Only some players support this container",
                Self::DashAudio,
            ),
            (
                "Possible MPEG-TS in MP4 container or malformed AAC timestamps",
                Self::HlsContainer,
            ),
            ("Possible duplicate MOOV atoms", Self::DuplicateMoov),
            ("Malformed timestamps detected", Self::Timestamps),
            ("Malformed duration detected", Self::Duration),
        ]
        .into_iter()
        .find_map(|(prefix, issue)| warning.starts_with(prefix).then_some(issue))
    }
}

pub(crate) fn is_repair_line(line: &str) -> bool {
    matches!(
        line.split_once(' ').map(|(prefix, _)| prefix),
        Some(
            "[FixupStretched]"
                | "[FixupM4a]"
                | "[FixupM3u8]"
                | "[FixupDuplicateMoov]"
                | "[FixupTimestamp]"
                | "[FixupDuration]"
        )
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recognized_component_messages_do_not_retain_ids_or_paths() {
        for (message, expected) in [
            ("Non-uniform pixel ratio 1.333", Issue::AspectRatio),
            (
                "writing DASH m4a. Only some players support this container",
                Issue::DashAudio,
            ),
            (
                "Possible MPEG-TS in MP4 container or malformed AAC timestamps",
                Issue::HlsContainer,
            ),
            ("Possible duplicate MOOV atoms", Issue::DuplicateMoov),
            ("Malformed timestamps detected", Issue::Timestamps),
            ("Malformed duration detected", Issue::Duration),
        ] {
            let issue = Issue::from_warning(&format!("WARNING: private-id: {message}")).unwrap();
            assert_eq!(issue, expected);
            assert!(!serde_json::to_string(&issue)
                .unwrap()
                .contains("private-id"));
        }
        assert_eq!(
            Issue::from_warning("ERROR: private-id: Malformed duration detected"),
            None
        );
        assert_eq!(Issue::from_warning("WARNING: network timeout"), None);
        assert!(is_repair_line(
            "[FixupStretched] Fixing aspect ratio of \"private-path\""
        ));
        assert!(!is_repair_line("[download] FixupStretched"));
    }
}
