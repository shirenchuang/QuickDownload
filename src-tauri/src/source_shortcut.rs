use crate::{model::web_url, portable_file};
use plist::stream::{Event, Reader};
use std::{collections::HashSet, io::Cursor, path::Path};
use url::Url;

pub(crate) const REPORT_PREFIX: &str = "QD_WEBLOC_SOURCE ";
pub(crate) const PRINT_URL: &str = "video:QD_WEBLOC_SOURCE %(webpage_url)j";

pub(crate) fn read_webloc(bytes: &[u8]) -> Option<String> {
    read_plist_url(bytes).or_else(|| unescaped_template_url(bytes).map(str::to_owned))
}

pub(crate) fn repair_webloc(path: &Path, sources: &HashSet<Url>) -> Result<(), String> {
    let bytes = portable_file::read_file_bytes(path, 1024 * 1024, "macOS 来源快捷方式")?;
    let template_url = unescaped_template_url(&bytes);
    let parsed_url = read_plist_url(&bytes);
    let url = match (template_url, parsed_url) {
        (Some(raw), Some(parsed)) if raw != parsed && source_matches(raw, sources) => raw,
        (_, Some(_)) => return Ok(()),
        (Some(raw), None) => raw,
        (None, None) => return Err("无法读取 macOS 来源快捷方式的网址。".into()),
    };
    if web_url(url).is_none() || url.contains(char::is_whitespace) || url.contains(char::is_control)
    {
        return Err("macOS 来源快捷方式没有有效的网址。".into());
    }
    let mut dictionary = plist::Dictionary::new();
    dictionary.insert("URL".into(), plist::Value::String(url.to_owned()));
    let mut valid = Vec::new();
    plist::Value::Dictionary(dictionary)
        .to_writer_xml(&mut valid)
        .map_err(|_| "无法生成 macOS 来源快捷方式。")?;
    portable_file::write_webloc(path, &valid)
}

fn source_matches(raw: &str, sources: &HashSet<Url>) -> bool {
    // An unescaped URL containing an entity-like substring can still be valid XML.
    // Check what yt-dlp reported before replacing an already readable file.
    web_url(raw).is_some_and(|url| sources.contains(&url))
}

fn read_plist_url(bytes: &[u8]) -> Option<String> {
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

fn unescaped_template_url(bytes: &[u8]) -> Option<&str> {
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
        return Some(url);
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn repair_preserves_the_original_url_and_can_be_repeated() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("source.webloc");
        for url in [
            "https://example.test/watch?a=1&b=%2b",
            "https://example.test/watch?a=1&amp;literal=%25",
        ] {
            let raw = format!("<plist version=\"1.0\">\n<dict>\n<key>URL</key>\n<string>{url}</string>\n</dict>\n</plist>");
            fs::write(&path, raw).unwrap();
            let sources = HashSet::from([web_url(url).unwrap()]);
            repair_webloc(&path, &sources).unwrap();
            let repaired = fs::read(&path).unwrap();
            assert_eq!(read_plist_url(&repaired).as_deref(), Some(url));
            repair_webloc(&path, &sources).unwrap();
            assert_eq!(fs::read(&path).unwrap(), repaired);
        }
    }
}
