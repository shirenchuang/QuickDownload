use std::borrow::Cow;

pub(super) fn supports(extension: &str) -> bool {
    matches!(extension, "url" | "webloc" | "desktop")
}

pub(super) fn read(extension: &str, bytes: &[u8]) -> Option<String> {
    match extension {
        "url" => read_entry(&windows_text(bytes)?, false).map(str::to_owned),
        "webloc" => crate::source_shortcut::read_webloc(bytes),
        "desktop" => read_entry(std::str::from_utf8(bytes).ok()?, true).map(str::to_owned),
        _ => None,
    }
}

fn windows_text(bytes: &[u8]) -> Option<Cow<'_, str>> {
    let (bytes, decode): (&[u8], fn([u8; 2]) -> u16) = match bytes {
        [0xff, 0xfe, rest @ ..] => (rest, u16::from_le_bytes),
        [0xfe, 0xff, rest @ ..] => (rest, u16::from_be_bytes),
        _ => return std::str::from_utf8(bytes).ok().map(Cow::Borrowed),
    };
    let (units, remainder) = bytes.as_chunks::<2>();
    if !remainder.is_empty() {
        return None;
    }
    String::from_utf16(&units.iter().copied().map(decode).collect::<Vec<_>>())
        .ok()
        .map(Cow::Owned)
}

fn read_entry(text: &str, desktop: bool) -> Option<&str> {
    let mut in_group = false;
    let mut found_group = false;
    let mut url = None;
    let mut kind = None;
    for line in text.trim_start_matches('\u{feff}').split(['\r', '\n']) {
        let line = line.trim();
        if line.starts_with('[') {
            in_group = if desktop {
                line == "[Desktop Entry]"
            } else {
                line.eq_ignore_ascii_case("[InternetShortcut]")
            };
            if in_group && std::mem::replace(&mut found_group, true) {
                return None;
            }
        } else if in_group {
            let Some((key, value)) = line.split_once('=') else {
                continue;
            };
            let key = key.trim();
            let value = value.trim();
            if key == "URL" || (!desktop && key.eq_ignore_ascii_case("URL")) {
                if url.replace(value).is_some() {
                    return None;
                }
            } else if desktop && key == "Type" && kind.replace(value).is_some() {
                return None;
            }
        }
    }
    if desktop && kind != Some("Link") {
        return None;
    }
    url
}
