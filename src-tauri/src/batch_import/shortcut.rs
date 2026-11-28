use plist::stream::{Event, Reader};
use std::{borrow::Cow, io::Cursor};

pub(super) fn supports(extension: &str) -> bool {
    matches!(extension, "url" | "webloc" | "desktop")
}

pub(super) fn read(extension: &str, bytes: &[u8]) -> Option<String> {
    match extension {
        "url" => read_entry(&windows_text(bytes)?, false).map(str::to_owned),
        "webloc" => read_webloc(bytes).or_else(|| read_webloc_with_bare_ampersands(bytes)),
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

fn read_webloc(bytes: &[u8]) -> Option<String> {
    // Bound expanded events as a binary plist can reference the same collection many times.
    let mut events = Reader::new(Cursor::new(bytes)).take(256);
    if !matches!(events.next()?.ok()?, Event::StartDictionary(_)) {
        return None;
    }
    let mut url = None;
    loop {
        let key = match events.next()?.ok()? {
            Event::String(key) => key,
            Event::EndCollection => break,
            _ => return None,
        };
        let value = events.next()?.ok()?;
        if key == "URL" {
            let Event::String(value) = value else {
                return None;
            };
            if url.replace(value.into_owned()).is_some() {
                return None;
            }
        } else if matches!(value, Event::StartArray(_) | Event::StartDictionary(_)) {
            let mut depth = 1;
            while depth > 0 {
                match events.next()?.ok()? {
                    Event::StartArray(_) | Event::StartDictionary(_) => depth += 1,
                    Event::EndCollection => depth -= 1,
                    _ => {}
                }
            }
        } else if matches!(value, Event::EndCollection) {
            return None;
        }
    }
    url
}

fn read_webloc_with_bare_ampersands(bytes: &[u8]) -> Option<String> {
    // Some yt-dlp versions insert the source URL verbatim into a single-string plist.
    let text = std::str::from_utf8(bytes).ok()?;
    let mut lines = text
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .skip_while(|line| line.starts_with("<?xml ") || line.starts_with("<!DOCTYPE plist "));
    for expected in ["<plist version=\"1.0\">", "<dict>", "<key>URL</key>"] {
        if lines.next() != Some(expected) {
            return None;
        }
    }
    let url = lines
        .next()?
        .strip_prefix("<string>")?
        .strip_suffix("</string>")?;
    if url.contains('&') && !url.contains(['<', '>']) && lines.eq(["</dict>", "</plist>"]) {
        return Some(url.to_owned());
    }
    None
}
