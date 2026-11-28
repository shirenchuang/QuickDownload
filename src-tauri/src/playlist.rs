use crate::model::Analysis;
use serde::Serialize;
use std::collections::BTreeSet;

pub const PAGE_SIZE: u32 = 100;
pub const MAX_SELECTION_LENGTH: usize = 3_400;
const MAX_PLAYLIST_INDEX: i64 = u32::MAX as i64 - 1;

pub(crate) fn valid_saved_position(position: u32) -> bool {
    (1..=MAX_PLAYLIST_INDEX as u32).contains(&position)
}

#[derive(Clone, Copy)]
pub struct PlaylistRange {
    pub start: u32,
    pub end: u32,
}

impl PlaylistRange {
    pub const FIRST: Self = Self {
        start: 1,
        end: PAGE_SIZE,
    };

    pub fn new(start: u32, end: u32) -> Result<Self, String> {
        if start == 0 || end < start || end - start >= PAGE_SIZE || end == u32::MAX {
            return Err(format!(
                "请输入有效的起止编号，每次最多解析 {PAGE_SIZE} 个条目"
            ));
        }
        Ok(Self { start, end })
    }

    pub fn argument(self) -> String {
        format!("{}:{}", self.start, self.end + 1)
    }
}

pub struct PlaylistSelection {
    positions: Vec<u32>,
    expected_total: Option<u32>,
}

impl PlaylistSelection {
    pub fn parse(expression: &str, total: Option<u32>) -> Result<Self, String> {
        let expression = expression.trim();
        if expression.is_empty() || expression.len() > MAX_SELECTION_LENGTH {
            return Err("请输入编号表达式，例如 1,5:9,11:19:2".into());
        }
        let too_many = || format!("每次最多加载 {PAGE_SIZE} 个不同的编号");
        let mut positions = Vec::new();
        let mut seen = BTreeSet::new();
        let mut needs_total = false;
        for (offset, term) in expression.split(',').enumerate() {
            if offset >= PAGE_SIZE as usize {
                return Err(format!("编号表达式最多包含 {PAGE_SIZE} 段"));
            }
            let parts: Vec<_> = term.split(':').collect();
            let (first, last, step) = match parts.as_slice() {
                [one] => {
                    let position = signed_index(one)?;
                    (position, position, 1)
                }
                [first, last] => (signed_index(first)?, signed_index(last)?, 1),
                [first, last, step] => (
                    signed_index(first)?,
                    signed_index(last)?,
                    signed_index(step)?,
                ),
                _ => return Err("请使用单个编号或 起始:结束:步长，以逗号分隔".into()),
            };
            if first < 0 || last < 0 || step < 0 {
                if total.is_none() {
                    return Err("使用负数编号或倒序前，需要先获取播放列表的总项数".into());
                }
                needs_total = true;
            }
            let first = resolve_index(first, total)?;
            let last = resolve_index(last, total)?;
            if (first > last && step > 0) || (first < last && step < 0) {
                return Err("步长方向须与起止编号一致。倒序可使用 9:1:-2".into());
            }
            if (last - first).abs() / step.abs() >= i64::from(PAGE_SIZE) {
                return Err(too_many());
            }
            let mut position = first;
            while (step > 0 && position <= last) || (step < 0 && position >= last) {
                if seen.insert(position) {
                    if positions.len() >= PAGE_SIZE as usize {
                        return Err(too_many());
                    }
                    positions.push(position as u32);
                }
                position += step;
            }
        }
        Ok(Self {
            positions,
            expected_total: total.filter(|_| needs_total),
        })
    }

    pub fn positions(&self) -> &[u32] {
        &self.positions
    }

    pub fn expected_total(&self) -> Option<u32> {
        self.expected_total
    }

    pub fn argument(&self) -> String {
        self.positions
            .iter()
            .map(u32::to_string)
            .collect::<Vec<_>>()
            .join(",")
    }
}

fn signed_index(value: &str) -> Result<i64, String> {
    let value = value.trim();
    let digits = value.strip_prefix('-').unwrap_or(value);
    if digits.is_empty() || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err("请输入整数编号与非零步长，例如 1,5:9,11:19:2".into());
    }
    value
        .parse::<i64>()
        .ok()
        .filter(|value| (-MAX_PLAYLIST_INDEX..=MAX_PLAYLIST_INDEX).contains(value) && *value != 0)
        .ok_or_else(|| "编号与步长须为非零整数，且不能超过播放列表支持的最大编号".into())
}

fn resolve_index(index: i64, total: Option<u32>) -> Result<i64, String> {
    let end = total.map_or(MAX_PLAYLIST_INDEX, i64::from);
    let position = if index < 0 { end + index + 1 } else { index };
    if (1..=end.min(MAX_PLAYLIST_INDEX)).contains(&position) {
        Ok(position)
    } else {
        Err(format!("编号 {index} 超出了播放列表范围"))
    }
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PlaylistPageInfo {
    pub source_url: String,
    pub title: String,
    pub start: u32,
    pub end: u32,
    pub total: Option<u32>,
    pub next_start: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rate_limited_until: Option<u64>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub members: Vec<(u32, String)>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub author: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LinkAnalysis {
    #[serde(flatten)]
    pub result: Analysis,
    pub playlists: Vec<PlaylistPageInfo>,
    pub failures: Vec<LinkFailure>,
    pub item_positions: Vec<usize>,
    pub playlist_positions: Vec<usize>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LinkFailure {
    pub position: usize,
    pub message: String,
    pub login_settings: bool,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub network_settings: bool,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub password_required: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub resolved_url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rate_limited_until: Option<u64>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub site_probe_deferred: bool,
}

impl LinkFailure {
    pub fn new(
        position: usize,
        message: impl Into<String>,
        rate_limited_until: Option<u64>,
    ) -> Self {
        use crate::diagnostics::{website_recovery, WebsiteRecovery};

        let message = message.into();
        let recovery = website_recovery(&message);
        let network_settings =
            recovery == Some(WebsiteRecovery::Network) && rate_limited_until.is_none();
        Self {
            position,
            login_settings: recovery == Some(WebsiteRecovery::Login)
                || (!network_settings && message.contains("「设置 → 网络与登录」")),
            network_settings,
            password_required: crate::video_password::needs_password(&message),
            message,
            resolved_url: None,
            rate_limited_until,
            site_probe_deferred: false,
        }
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PlaylistPage {
    #[serde(flatten)]
    pub result: Analysis,
    pub playlist: PlaylistPageInfo,
    pub interrupted: bool,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PlaylistSelectionResult {
    #[serde(flatten)]
    pub result: Analysis,
    pub selected_count: usize,
    pub missing_indices: Vec<u32>,
    pub total: Option<u32>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        engine::Tools,
        model::{Mode, Settings, Status},
        queue::Queue,
        smoke::options,
    };
    use std::{fs, path::PathBuf, time::Duration};

    #[cfg(unix)]
    #[tokio::test]
    async fn playlist_membership_retains_shared_and_repeated_items_after_batch_deduplication() {
        use std::os::unix::fs::PermissionsExt;

        let directory = tempfile::tempdir().unwrap();
        let resources = directory.path().join("resources");
        fs::create_dir_all(resources.join("tools")).unwrap();
        let binary = resources.join("tools/yt-dlp");
        fs::write(&binary, r#"#!/bin/sh
for target do :; done
case "$target" in
  */direct) printf '%s\n' '{"title":"共享作品","webpage_url":"https://example.test/direct"}' ;;
  */one) printf '%s\n' '{"_type":"playlist","title":"合集一","uploader":"作者甲","entries":[{"url":"https://example.test/direct","title":"共享作品"},{"url":"https://example.test/unique","title":"独有作品"}]}' ;;
  */two) printf '%s\n' '{"_type":"playlist","title":"合集二","description":"介绍","entries":[{"url":"https://example.test/unique"},{"url":"https://example.test/direct"},{"url":"https://example.test/unique"}]}' ;;
  *) exit 1 ;;
esac
"#).unwrap();
        fs::set_permissions(&binary, fs::Permissions::from_mode(0o700)).unwrap();
        let tools = Tools::discover(&resources, directory.path().join("cache"));
        let result = tools
            .analyze_links(
                ["direct", "one", "two"]
                    .map(|path| format!("https://example.test/{path}"))
                    .to_vec(),
                None,
                &crate::connection::Connection::default(),
                None,
            )
            .await
            .unwrap();
        assert!(result.failures.is_empty());
        assert_eq!(result.result.items.len(), 2);
        assert_eq!(result.item_positions, [1, 2]);
        assert_eq!(result.playlists[0].author.as_deref(), Some("作者甲"));
        assert_eq!(result.playlists[1].description.as_deref(), Some("介绍"));
        assert_eq!(
            result.playlists[1].members,
            [
                (1, "https://example.test/unique".into()),
                (2, "https://example.test/direct".into()),
                (3, "https://example.test/unique".into())
            ]
        );
    }

    #[test]
    fn playlist_page_bounds_leave_a_lookahead() {
        assert_eq!(PlaylistRange::FIRST.argument(), "1:101");
        assert_eq!(PlaylistRange::new(101, 200).unwrap().argument(), "101:201");
        assert_eq!(PlaylistRange::new(125, 125).unwrap().argument(), "125:126");
        assert!(PlaylistRange::new(0, 5).is_err());
        assert!(PlaylistRange::new(100, 99).is_err());
        assert!(PlaylistRange::new(101, 201).is_err());
        assert!(PlaylistRange::new(u32::MAX, u32::MAX).is_err());
    }

    #[test]
    fn playlist_expression_keeps_inclusive_ranges_steps_and_input_order() {
        let picked = PlaylistSelection::parse("1, 5:9, 11:19:2, 5, 19", None).unwrap();
        assert_eq!(picked.positions(), &[1, 5, 6, 7, 8, 9, 11, 13, 15, 17, 19]);
        assert_eq!(picked.argument(), "1,5,6,7,8,9,11,13,15,17,19");
        assert_eq!(picked.expected_total(), None);
        let reversed = PlaylistSelection::parse("-1:-5:-2, 9:1:-2, -125", Some(125)).unwrap();
        assert_eq!(reversed.positions(), &[125, 123, 121, 9, 7, 5, 3, 1]);
        assert_eq!(reversed.expected_total(), Some(125));
        assert_eq!(
            PlaylistSelection::parse("1:100", None)
                .unwrap()
                .positions()
                .len(),
            100
        );
    }

    #[test]
    fn playlist_expression_rejects_ambiguous_or_oversized_input() {
        for invalid in [
            "",
            "0",
            "4:9:0",
            "3:",
            ":4",
            "1,,3",
            "+3",
            "-1",
            "9:1:-2",
            "9:1",
            "1:101",
            "1:100,101",
            "1:4294967294",
            "--playlist-items",
            "4294967295",
        ] {
            assert!(
                PlaylistSelection::parse(invalid, None).is_err(),
                "{invalid}"
            );
        }
        for invalid in ["-126", "126", "1:125:-1", "3:2:1", "1:2:-2", "1:2:3:4"] {
            assert!(
                PlaylistSelection::parse(invalid, Some(125)).is_err(),
                "{invalid}"
            );
        }
        let many_terms = vec!["1"; PAGE_SIZE as usize + 1].join(",");
        assert!(PlaylistSelection::parse(&many_terms, None).is_err());
        assert!(PlaylistSelection::parse(&"1".repeat(MAX_SELECTION_LENGTH + 1), None).is_err());
    }

    #[test]
    #[ignore = "requires bundled yt-dlp and FFmpeg and a running tests/media_fixture.py"]
    fn real_playlist_pages_and_indexed_download() {
        tauri::async_runtime::block_on(async {
            let base = std::env::var("QD_TEST_BASE_URL")
                .unwrap_or_else(|_| "http://127.0.0.1:44581".into());
            let playlist_url = format!("{base}/playlist.html");
            let root = tempfile::tempdir().unwrap();
            let resources = std::env::var_os("QD_TEST_RESOURCES")
                .map_or_else(|| root.path().to_path_buf(), PathBuf::from);
            let tools = Tools::discover(&resources, root.path().join("cache"));
            let cookie_file = root.path().join("cookies.txt");
            fs::write(
                &cookie_file,
                "# Netscape HTTP Cookie File\n127.0.0.1\tFALSE\t/\tFALSE\t0\tplaylist_fixture\tallowed\n",
            ).unwrap();
            let settings = Settings {
                destination: root.path().join("downloads").to_string_lossy().into_owned(),
                concurrency: 1,
                connection: crate::connection::Connection {
                    cookie_file: Some(cookie_file.to_string_lossy().into_owned()),
                    ..Default::default()
                },
                transcription: Default::default(),
                folder_by: Default::default(),
            };

            assert!(tools
                .analyze_playlist_page(&playlist_url, PlaylistRange::FIRST, &Default::default())
                .await
                .is_err());
            let media = format!("{base}/fixture.mp4");
            let denied = tools
                .analyze_links(
                    vec![media.clone(), playlist_url.clone(), media.clone()],
                    None,
                    &Default::default(),
                    None,
                )
                .await
                .unwrap();
            assert_eq!(denied.item_positions, [1]);
            assert_eq!(denied.result.items.len(), 1);
            assert_eq!(denied.failures.len(), 1);
            assert_eq!(denied.failures[0].position, 2);
            assert!(denied.playlists.is_empty());
            assert!(!denied.failures[0].message.contains(&base));

            let recovered = tools
                .analyze_links(
                    vec![playlist_url.clone(), "file:///invalid".into()],
                    Some(vec![2, 6]),
                    &settings.connection,
                    None,
                )
                .await
                .unwrap();
            assert_eq!(recovered.result.items.len(), 100);
            assert_eq!(recovered.item_positions, [2; 100]);
            assert_eq!(recovered.playlist_positions, [2]);
            assert_eq!(recovered.failures.len(), 1);
            assert_eq!(recovered.failures[0].position, 6);
            for invalid in [vec![2], vec![0, 2], vec![2, 1], vec![2, 2], vec![2, 101]] {
                assert_eq!(
                    tools
                        .analyze_links(
                            vec![media.clone(), playlist_url.clone()],
                            Some(invalid),
                            &settings.connection,
                            None,
                        )
                        .await
                        .err()
                        .as_deref(),
                    Some("重试链接编号无效。"),
                );
            }
            let initial = tools
                .analyze_links(
                    vec![
                        playlist_url.clone(),
                        format!("{base}/fixture.mp4"),
                        "file:///invalid".into(),
                    ],
                    None,
                    &settings.connection,
                    None,
                )
                .await
                .unwrap();
            let info = &initial.playlists[0];
            assert_eq!(
                (info.start, info.end, info.next_start, info.total),
                (1, 100, Some(101), Some(125))
            );
            assert_eq!(initial.result.items.len(), 101);
            assert_eq!(initial.result.items[99].playlist_index, Some(100));
            assert_eq!(initial.result.items[100].url, format!("{base}/fixture.mp4"));
            assert_eq!(initial.result.items[100].playlist_index, None);
            assert!(
                initial.result.warnings.is_empty(),
                "{:?}",
                initial.result.warnings
            );
            assert_eq!(initial.failures.len(), 1);
            assert_eq!(initial.failures[0].position, 3);
            assert!(!initial.failures[0].login_settings);
            assert_eq!(initial.item_positions[..100], [1; 100]);
            assert_eq!(initial.item_positions[100], 2);
            assert_eq!(initial.playlist_positions, [1]);

            let later = tools
                .analyze_playlist_page(
                    &playlist_url,
                    PlaylistRange::new(101, 200).unwrap(),
                    &settings.connection,
                )
                .await
                .unwrap();
            assert_eq!((later.playlist.end, later.playlist.next_start), (125, None));
            assert_eq!(later.result.items.len(), 25);
            assert_eq!(later.result.items[0].playlist_index, Some(101));
            assert_eq!(later.result.items[24].playlist_index, Some(125));
            assert!(later.result.warnings.is_empty());

            let sparse_request =
                PlaylistSelection::parse("-1:-5:-2, 4:8:2, 125, 3", info.total).unwrap();
            let sparse = tools
                .analyze_playlist_selection(&playlist_url, sparse_request, &settings.connection)
                .await
                .unwrap();
            assert_eq!(sparse.selected_count, 7);
            assert_eq!(sparse.total, Some(125));
            assert!(sparse.missing_indices.is_empty());
            assert_eq!(
                sparse
                    .result
                    .items
                    .iter()
                    .map(|item| item.source_index.unwrap())
                    .collect::<Vec<_>>(),
                [125, 123, 121, 4, 6, 8, 3],
            );
            assert!(sparse.result.items.iter().all(|item| {
                item.url == playlist_url && item.playlist_index == item.source_index
            }));
            let missing = tools
                .analyze_playlist_selection(
                    &playlist_url,
                    PlaylistSelection::parse("1,126,125", None).unwrap(),
                    &settings.connection,
                )
                .await
                .unwrap();
            assert_eq!(missing.missing_indices, [126]);
            assert_eq!(missing.result.items.len(), 2);
            let changed = tools
                .analyze_playlist_selection(
                    &playlist_url,
                    PlaylistSelection::parse("-1", Some(124)).unwrap(),
                    &settings.connection,
                )
                .await;
            assert!(matches!(changed, Err(error) if error.contains("125")));

            let mut requested = tools
                .analyze_playlist_page(
                    &playlist_url,
                    PlaylistRange::new(124, 125).unwrap(),
                    &settings.connection,
                )
                .await
                .unwrap()
                .result
                .items;
            assert_eq!(requested.len(), 2);
            let last = requested.pop().unwrap();
            assert_eq!(last.playlist_index, Some(125));
            assert_eq!(last.url, playlist_url);

            let batch_queue = Queue::open(
                &root.path().join("batch.sqlite3"),
                settings.clone(),
                tools.clone(),
            )
            .unwrap();
            batch_queue.set_paused(true).unwrap();
            let all = initial
                .result
                .items
                .into_iter()
                .chain(later.result.items)
                .chain(requested)
                .chain(sparse.result.items)
                .chain([last.clone()])
                .collect();
            batch_queue.enqueue(all, options(Mode::Video)).unwrap();
            assert_eq!(batch_queue.snapshot().tasks.len(), 126);

            let queue =
                Queue::open(&root.path().join("download.sqlite3"), settings, tools).unwrap();
            queue
                .enqueue(vec![missing.result.items[1].clone()], options(Mode::Subs))
                .unwrap();
            let finished = tokio::time::timeout(Duration::from_secs(30), async {
                loop {
                    let task = queue.snapshot().tasks.remove(0);
                    if matches!(task.status, Status::Done | Status::Failed) {
                        break task;
                    }
                    tokio::time::sleep(Duration::from_millis(50)).await;
                }
            })
            .await
            .expect("playlist item download timed out");
            assert_eq!(finished.status, Status::Done, "{:?}", finished.error);
            let output = queue.output_path(&finished.id).unwrap();
            assert!(fs::read_to_string(output)
                .unwrap()
                .contains("Playlist item 125."));
        });
    }
}
