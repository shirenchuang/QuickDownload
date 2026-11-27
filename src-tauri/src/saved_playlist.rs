use crate::{
    batch_import::source_info::SavedEntry,
    engine::format_label,
    model::{web_url, MediaItem},
    playlist::{valid_saved_position, PlaylistSelection, PAGE_SIZE},
    playlist_catalog::shareable_link,
    queue::Queue,
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Request {
    url: String,
    entries: Vec<SavedEntry>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct RestoredItem {
    item: MediaItem,
    verified: bool,
}

#[derive(Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ResultPage {
    items: Vec<RestoredItem>,
    missing: Vec<u32>,
    changed: Vec<u32>,
    warnings: Vec<String>,
    total: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    rate_limited_until: Option<u64>,
}

fn same_link(saved: &str, current: &str) -> bool {
    if web_url(saved).is_some_and(|saved| web_url(current).as_ref() == Some(&saved)) {
        return true;
    }
    shareable_link(saved, false)
        .is_some_and(|saved| shareable_link(current, false).as_ref() == Some(&saved))
}

fn id_conflicts(saved: &SavedEntry, item: &MediaItem) -> bool {
    saved
        .media_id
        .as_ref()
        .zip(item.media_id.as_ref())
        .is_some_and(|(expected, actual)| expected != actual)
}

// A title alone can help the user recognise a row. It does not establish the
// identity of an embedded entry, whose index or generated ID may be reused.
fn verify(saved: &SavedEntry, current: &MediaItem) -> Option<bool> {
    if let Some(url) = &saved.url {
        return (current.playlist_index.is_none()
            && !id_conflicts(saved, current)
            && same_link(url, &current.url))
        .then_some(true);
    }
    let title = saved.title.as_deref().map(|title| {
        format_label(&current.title, 300).as_deref() == format_label(title, 300).as_deref()
    });
    if let Some(id) = &saved.media_id {
        let same_id = current.media_id.as_ref() == Some(id);
        if !same_id {
            return None;
        }
        if current.playlist_index.is_none() {
            return Some(true);
        }
    }
    (title != Some(false)).then_some(false)
}

fn choose_direct(
    saved: &SavedEntry,
    candidates: &[&MediaItem],
    is_playlist: bool,
) -> Option<MediaItem> {
    let target = saved.url.as_deref()?;
    let source_site = crate::site_limits::site_for_url(target);
    candidates
        .iter()
        .copied()
        .find(|item| {
            item.playlist_index.is_none()
                && !id_conflicts(saved, item)
                && (same_link(target, &item.url)
                    || (saved
                        .media_id
                        .as_ref()
                        .is_some_and(|id| item.media_id.as_ref() == Some(id))
                        && crate::site_limits::site_for_url(&item.url) == source_site))
        })
        .or_else(|| {
            // A successful standalone lookup can legitimately change the canonical
            // URL, for example after following a share redirect.
            (!is_playlist
                && candidates.len() == 1
                && candidates[0].playlist_index.is_none()
                && !id_conflicts(saved, candidates[0]))
            .then(|| candidates[0])
        })
        .cloned()
}

pub(crate) async fn restore(queue: &Queue, request: Request) -> Result<ResultPage, String> {
    let Request { url, entries } = request;
    let source = web_url(&url)
        .filter(|_| url.len() <= 4096)
        .ok_or("原合集链接无效。")?;
    let mut positions = BTreeSet::new();
    if entries.is_empty()
        || entries.len() > PAGE_SIZE as usize
        || entries
            .iter()
            .any(|entry| !valid_saved_position(entry.position) || !positions.insert(entry.position))
    {
        return Err("每批需提供 1 至 100 个不同的有效选集编号。".into());
    }
    let order = entries
        .iter()
        .map(|entry| entry.position)
        .collect::<Vec<_>>();
    let expression = order
        .iter()
        .map(u32::to_string)
        .collect::<Vec<_>>()
        .join(",");
    let selection = PlaylistSelection::parse(&expression, None)?;
    let tools = queue.tools.refreshed();
    let connection = queue.settings().connection;
    let mut report = ResultPage::default();
    let observed = queue
        .gate_site_request_with_deadline(
            source.as_str(),
            tools.analyze_playlist_selection(source.as_str(), selection, &connection),
            |page| &page.result.warnings,
        )
        .await;
    let mut by_position = match observed {
        Ok((result, until)) => {
            report.total = result.total;
            report.warnings = result.result.warnings;
            report.rate_limited_until = until;
            result
                .result
                .items
                .into_iter()
                .filter_map(|item| Some((item.source_index?, item)))
                .collect::<BTreeMap<_, _>>()
        }
        Err(error) => {
            report.warnings.push(error.message);
            report.rate_limited_until = error.rate_limited_until;
            BTreeMap::new()
        }
    };
    let mut restored = BTreeMap::new();
    let mut fallback = BTreeMap::<String, Vec<SavedEntry>>::new();
    let mut changed = BTreeSet::new();
    let source_site = crate::site_limits::site_for_url(source.as_str());
    for mut entry in entries {
        if let Some(item) = by_position.remove(&entry.position) {
            if let Some(verified) = verify(&entry, &item) {
                restored.insert(entry.position, RestoredItem { item, verified });
                continue;
            }
            changed.insert(entry.position);
        }
        let link = entry
            .url
            .as_deref()
            .filter(|url| url.len() <= 4096)
            .and_then(web_url);
        match link {
            Some(link)
                if link != source
                    && (report.rate_limited_until.is_none()
                        || crate::site_limits::site_for_url(link.as_str()) != source_site) =>
            {
                entry.url = Some(link.to_string());
                fallback.entry(link.into()).or_default().push(entry);
            }
            _ => report.missing.push(entry.position),
        }
    }
    if !fallback.is_empty() {
        let urls = fallback.keys().cloned().collect::<Vec<_>>();
        let analysis = tools
            .analyze_links(urls, None, &connection, Some(queue))
            .await;
        match analysis {
            Ok(analysis) => {
                report.rate_limited_until = analysis
                    .failures
                    .iter()
                    .filter_map(|failure| failure.rate_limited_until)
                    .chain(report.rate_limited_until)
                    .max();
                report.warnings.extend(analysis.result.warnings);
                for failure in analysis.failures {
                    if !report.warnings.contains(&failure.message) {
                        report.warnings.push(failure.message);
                    }
                }
                let mut by_input = BTreeMap::<_, Vec<_>>::new();
                for (position, item) in analysis.item_positions.iter().zip(&analysis.result.items) {
                    by_input.entry(*position).or_default().push(item);
                }
                let all = analysis.result.items.iter().collect::<Vec<_>>();
                for (offset, (_, requests)) in fallback.into_iter().enumerate() {
                    let input = offset + 1;
                    let is_playlist = analysis.playlist_positions.contains(&input);
                    for entry in requests {
                        let candidates = by_input.get(&input).map_or(&[][..], Vec::as_slice);
                        let candidate = choose_direct(&entry, candidates, is_playlist)
                            .or_else(|| choose_direct(&entry, &all, true));
                        if let Some(mut item) = candidate {
                            item.source_index = Some(entry.position);
                            restored.insert(
                                entry.position,
                                RestoredItem {
                                    item,
                                    verified: true,
                                },
                            );
                            changed.remove(&entry.position);
                        } else {
                            report.missing.push(entry.position);
                        }
                    }
                }
            }
            Err(message) => {
                report.warnings.push(message);
                report
                    .missing
                    .extend(fallback.into_values().flatten().map(|entry| entry.position));
            }
        }
    }
    report.items = order
        .into_iter()
        .filter_map(|position| restored.remove(&position))
        .collect();
    report.missing.sort_unstable();
    report.changed = changed.into_iter().collect();
    Ok(report)
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use crate::{engine::Tools, model::Settings};
    use std::{fs, os::unix::fs::PermissionsExt};

    fn saved(position: u32, title: &str, url: Option<&str>, id: Option<&str>) -> SavedEntry {
        SavedEntry {
            position,
            title: Some(title.into()),
            url: url.map(str::to_owned),
            media_id: id.map(str::to_owned),
        }
    }

    #[tokio::test]
    async fn restore_uses_saved_order_and_recovers_moved_links_without_selecting_uncertain_entries()
    {
        let temp = tempfile::tempdir().unwrap();
        fs::create_dir(temp.path().join("tools")).unwrap();
        let binary = temp.path().join("tools/yt-dlp");
        fs::write(&binary, r#"#!/bin/sh
for target do :; done
case "$target" in
  */playlist)
    case " $* " in *' --playlist-items 4,2,12,8,9 '*) ;; *) exit 2 ;; esac
    printf '%s\n' '{"_type":"playlist","playlist_count":300,"requested_entries":[4,2,12,8,9],"entries":[{"_type":"url","url":"https://example.test/unrelated","title":"New upload"},{"_type":"url","url":"https://example.test/current-two","id":"known-id","title":"Retitled"},{"title":"Replacement"},{"title":"Embedded clip","id":"index-8"},null]}'
    ;;
  */original-four) printf '%s\n' '{"_type":"video","id":"four","title":"Recovered original","webpage_url":"https://example.test/original-four"}' ;;
  */changed-nine) printf '%s\n' '{"_type":"video","id":"replacement","title":"Wrong ID","webpage_url":"https://example.test/changed-nine"}' ;;
  *) exit 1 ;;
esac
"#).unwrap();
        fs::set_permissions(&binary, fs::Permissions::from_mode(0o700)).unwrap();
        let tools = Tools::discover(temp.path(), temp.path().join("cache"));
        let settings = Settings {
            destination: temp.path().join("downloads").to_string_lossy().into_owned(),
            concurrency: 1,
            connection: Default::default(),
            transcription: Default::default(),
            folder_by: Default::default(),
        };
        let queue = Queue::open(&temp.path().join("queue.sqlite"), settings, tools).unwrap();
        let result = restore(
            &queue,
            Request {
                url: "https://example.test/playlist".into(),
                entries: vec![
                    saved(
                        4,
                        "Original four",
                        Some("https://example.test/original-four"),
                        Some("four"),
                    ),
                    saved(2, "Previous title", None, Some("known-id")),
                    saved(12, "Not present", None, None),
                    saved(8, "Embedded clip", None, Some("index-8")),
                    saved(
                        9,
                        "Original nine",
                        Some("https://example.test/changed-nine"),
                        Some("nine"),
                    ),
                ],
            },
        )
        .await
        .unwrap();
        assert_eq!(result.total, Some(300));
        assert_eq!(result.missing, [9, 12]);
        assert_eq!(result.changed, [12]);
        assert_eq!(
            result
                .items
                .iter()
                .map(|row| (row.item.source_index, row.item.title.as_str(), row.verified))
                .collect::<Vec<_>>(),
            [
                (Some(4), "Recovered original", true),
                (Some(2), "Retitled", true),
                (Some(8), "Embedded clip", false)
            ]
        );
        assert_eq!(result.items[2].item.playlist_index, Some(8));
    }

    #[test]
    #[ignore = "requires bundled media tools and tests/media_fixture.py"]
    fn restore_real_embedded_positions_retains_indexed_download_targets() {
        tauri::async_runtime::block_on(async {
            let temp = tempfile::tempdir().unwrap();
            let resources =
                std::path::PathBuf::from(std::env::var_os("QD_TEST_RESOURCES").unwrap());
            let tools = Tools::discover(&resources, temp.path().join("cache"));
            let url = format!(
                "{}/playlist.html",
                std::env::var("QD_TEST_BASE_URL").unwrap()
            );
            let cookie = temp.path().join("fixture-cookies.txt");
            fs::write(&cookie, "# Netscape HTTP Cookie File\n127.0.0.1\tFALSE\t/\tFALSE\t0\tplaylist_fixture\tallowed\n").unwrap();
            let settings = Settings {
                destination: temp.path().join("downloads").to_string_lossy().into_owned(),
                concurrency: 1,
                connection: crate::connection::Connection {
                    cookie_file: Some(cookie.to_string_lossy().into_owned()),
                    direct: true,
                    ..Default::default()
                },
                folder_by: Default::default(),
                transcription: Default::default(),
            };
            let queue = Queue::open(&temp.path().join("db.sqlite"), settings, tools).unwrap();
            let result = restore(
                &queue,
                Request {
                    url,
                    entries: [125, 7]
                        .into_iter()
                        .map(|index| {
                            saved(
                                index,
                                &format!("QuickDownload local playlist ({index})"),
                                None,
                                None,
                            )
                        })
                        .collect(),
                },
            )
            .await
            .unwrap();
            assert!(result.missing.is_empty(), "{:?}", result.warnings);
            assert_eq!(
                result
                    .items
                    .iter()
                    .map(|row| (row.item.playlist_index, row.verified))
                    .collect::<Vec<_>>(),
                [(Some(125), false), (Some(7), false)]
            );
        });
    }
}
