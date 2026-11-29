use crate::{
    batch_import, engine::INPUT_LIMIT, history_export::csv_row, model::web_url,
    playlist::LinkFailure, portable_file::check_size,
};
use rusqlite::{Connection, TransactionBehavior};
use serde::{Deserialize, Serialize};
use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    sync::Mutex,
};
use url::Url;

const MAX_URL_BYTES: usize = 8 * 1024;
const MAX_REQUEST_BYTES: usize = 96 * 1024;
pub(crate) const CAPACITY: usize = 2_000;
const INSERT_LINK: &str = "INSERT INTO external_links (url, received_at, title) VALUES (?1, unixepoch(), ?2) ON CONFLICT(url) DO NOTHING";

#[derive(Deserialize)]
pub(crate) struct IncomingLink {
    url: String,
    title: Option<String>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ImportReceipt {
    file_name: String,
    added: usize,
    duplicates: usize,
    updated_titles: usize,
    skipped: usize,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ExternalLink {
    id: i64,
    url: String,
    received_at: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    title: Option<String>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    analysis_failed: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    retry_at: Option<i64>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Status {
    pub count: usize,
    rejected: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    storage_error: Option<&'static str>,
}

struct Store {
    db: Connection,
    receive_failed: bool,
}

pub struct Inbox(Mutex<Store>);

impl Inbox {
    pub fn open(path: &Path) -> Result<Self, Box<dyn std::error::Error>> {
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            std::fs::OpenOptions::new()
                .create(true)
                .truncate(false)
                .write(true)
                .mode(0o600)
                .open(path)?;
        }
        Ok(Self::from_db(Connection::open(path)?)?)
    }

    fn from_db(mut db: Connection) -> rusqlite::Result<Self> {
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        tx.execute_batch(
            "CREATE TABLE IF NOT EXISTS external_links (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                url TEXT NOT NULL UNIQUE,
                received_at INTEGER NOT NULL,
                title TEXT,
                analysis_failed INTEGER NOT NULL DEFAULT 0,
                retry_at INTEGER
             );
             CREATE TABLE IF NOT EXISTS external_link_status (
                id INTEGER PRIMARY KEY CHECK (id = 1),
                rejected INTEGER NOT NULL
             );
             INSERT OR IGNORE INTO external_link_status (id, rejected) VALUES (1, 0);",
        )?;
        for (column, migration) in [
            ("title", "ALTER TABLE external_links ADD COLUMN title TEXT"),
            (
                "analysis_failed",
                "ALTER TABLE external_links ADD COLUMN analysis_failed INTEGER NOT NULL DEFAULT 0",
            ),
            ("retry_at", "ALTER TABLE external_links ADD COLUMN retry_at INTEGER"),
        ] {
            let exists: bool = tx.query_row(
                "SELECT EXISTS (SELECT 1 FROM pragma_table_info('external_links') WHERE name = ?1)",
                [column],
                |row| row.get(0),
            )?;
            if !exists {
                tx.execute(migration, [])?;
            }
        }
        tx.commit()?;
        Ok(Self(Mutex::new(Store {
            db,
            receive_failed: false,
        })))
    }

    pub fn receive(&self, requests: impl IntoIterator<Item = Url>) -> Result<(), String> {
        let (urls, rejected) = candidates(requests);
        if urls.is_empty() && !rejected {
            return Ok(());
        }
        let mut store = self.0.lock().expect("external-link inbox");
        let result = save_received(&mut store.db, urls, rejected);
        store.receive_failed = result.is_err();
        result.map_err(|_| "无法保存刚收到的链接，请从浏览器重新发送。".into())
    }

    pub fn status(&self) -> Option<Status> {
        let store = self.0.lock().expect("external-link inbox");
        let status = store.db.query_row(
            "SELECT (SELECT COUNT(*) FROM external_links), rejected FROM external_link_status WHERE id = 1",
            [],
            |row| Ok((row.get::<_, u32>(0)? as usize, row.get::<_, bool>(1)?)),
        );
        let (count, rejected, storage_error) = match status {
            Ok((count, rejected)) => (
                count,
                rejected,
                store
                    .receive_failed
                    .then_some("刚收到的链接保存失败，请重新发送。"),
            ),
            Err(_) => (0, false, Some("无法读取待处理链接。")),
        };
        (count > 0 || rejected || storage_error.is_some()).then_some(Status {
            count,
            rejected,
            storage_error,
        })
    }

    pub fn links(&self) -> Result<Vec<ExternalLink>, String> {
        let store = self.0.lock().expect("external-link inbox");
        let read = || -> rusqlite::Result<Vec<ExternalLink>> {
            let mut statement = store
                .db
                .prepare("SELECT id, url, received_at, title, analysis_failed, retry_at FROM external_links ORDER BY id")?;
            let rows = statement.query_map([], |row| {
                Ok(ExternalLink {
                    id: row.get(0)?,
                    url: row.get(1)?,
                    received_at: row.get(2)?,
                    title: row.get(3)?,
                    analysis_failed: row.get(4)?,
                    retry_at: row.get(5)?,
                })
            })?;
            rows.collect()
        };
        read().map_err(|_| "无法读取待处理链接。".into())
    }

    pub(crate) fn record_analysis(
        &self,
        sources: &[(String, Option<i64>)],
        positions: Option<&[usize]>,
        failures: &[LinkFailure],
    ) -> rusqlite::Result<()> {
        let failed: HashMap<_, _> = failures.iter().map(|failure| (failure.position, failure)).collect();
        let mut store = self.0.lock().expect("external-link inbox");
        let tx = store.db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        {
            let mut update = tx.prepare_cached(
                "UPDATE external_links SET analysis_failed = ?3, retry_at = ?4 WHERE id = ?1 AND url = ?2",
            )?;
            for (index, (input, id)) in sources.iter().enumerate() {
                let (Some(id), Some(url)) = (id, web_url(input)) else {
                    continue;
                };
                let position = positions.map_or(index + 1, |positions| positions[index]);
                let failure = failed.get(&position);
                let retry_at = failure
                    .and_then(|failure| failure.rate_limited_until)
                    .and_then(|until| i64::try_from(until).ok());
                update.execute(rusqlite::params![id, url.as_str(), failure.is_some(), retry_at])?;
            }
        }
        tx.commit()
    }

    pub(crate) fn import(&self, paths: &[PathBuf]) -> Result<ImportReceipt, String> {
        let mut file = batch_import::read_inbox_imports(paths)?;
        let found = file.links.urls.len();
        file.links.urls.retain(|url| url.len() <= MAX_URL_BYTES);
        file.links.ignored += found - file.links.urls.len();
        self.save_import(file.file_name, file.links)
    }

    pub(crate) fn export_csv(&self, ids: Vec<i64>) -> Result<(usize, Vec<u8>), String> {
        if ids.is_empty() || ids.len() > CAPACITY {
            return Err(format!("一次可导出 1 到 {CAPACITY} 条链接。"));
        }
        let ids: HashSet<_> = ids.into_iter().collect();
        let mut links = self.links()?;
        links.retain(|link| ids.contains(&link.id));
        if links.len() != ids.len() {
            return Err("收件箱内容已变化。请刷新后再导出。".into());
        }

        let mut content = b"\xef\xbb\xbf".to_vec();
        let csv_error = |_| "无法生成链接清单";
        csv_row(
            &mut content,
            &[batch_import::TEXT_TITLE_HEADING, "来源链接"],
        )
        .map_err(csv_error)?;
        for link in &links {
            let title = link.title.as_deref().unwrap_or_default();
            let escaped;
            let title = if title.starts_with('\'') {
                escaped = format!("'{title}");
                &escaped
            } else {
                title
            };
            csv_row(&mut content, &[title, &link.url]).map_err(csv_error)?;
        }
        check_size(
            content.len() as u64,
            "链接清单",
            batch_import::MAX_INBOX_CSV_BYTES,
        )?;
        Ok((links.len(), content))
    }

    pub(crate) fn store_batch(&self, incoming: Vec<IncomingLink>) -> Result<ImportReceipt, String> {
        if incoming.is_empty() || incoming.len() > CAPACITY {
            return Err(format!("一次可向收件箱保存 1 到 {CAPACITY} 条链接。"));
        }
        let mut links = batch_import::Links::default();
        for (index, IncomingLink { url, title }) in incoming.into_iter().enumerate() {
            let url = (url.len() <= MAX_URL_BYTES)
                .then(|| web_url(&url))
                .flatten()
                .filter(|url| url.as_str().len() <= MAX_URL_BYTES)
                .ok_or_else(|| format!("第 {} 条链接无效或过长。", index + 1))?
                .to_string();
            if let Some(title) = title.as_deref().and_then(batch_import::link_title) {
                links.titles.entry(url.clone()).or_insert(title);
            }
            links.urls.push(url);
        }
        self.save_import("批量添加的链接".into(), links)
    }

    fn save_import(
        &self,
        file_name: String,
        links: batch_import::Links,
    ) -> Result<ImportReceipt, String> {
        let eligible = links.urls.len();
        if eligible > CAPACITY {
            return Err(format!(
                "此清单有 {eligible} 条链接。请拆成最多 {CAPACITY} 条一份再导入。"
            ));
        }
        let mut store = self.0.lock().expect("external-link inbox");
        let storage_error = |_| "无法把清单保存到链接收件箱。".to_owned();
        let tx = store
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(storage_error)?;
        let pending = count_links(&tx).map_err(storage_error)?;
        let mut added = 0;
        let mut updated_titles = 0;
        {
            let mut insert = tx.prepare_cached(INSERT_LINK).map_err(storage_error)?;
            for url in links.urls {
                let title = links.titles.get(&url).map(String::as_str);
                if insert
                    .execute(rusqlite::params![url, title])
                    .map_err(storage_error)?
                    == 0
                {
                    updated_titles += fill_title(&tx, &url, title).map_err(storage_error)?;
                } else {
                    added += 1;
                }
            }
        }
        if pending + added > CAPACITY {
            return Err(format!("清单有 {added} 条新链接，收件箱还可存 {} 条。处理一批待处理链接后可重新导入这份清单。", CAPACITY.saturating_sub(pending)));
        }
        tx.commit().map_err(storage_error)?;
        Ok(ImportReceipt {
            file_name,
            added,
            duplicates: links.duplicates + eligible - added,
            updated_titles,
            skipped: links.invalid + links.ignored,
        })
    }

    pub fn dismiss(&self, ids: &[i64], clear_rejected: bool) -> Result<(), String> {
        if ids.len() > CAPACITY {
            return Err("待处理的外部链接数量超出上限。".into());
        }
        let mut store = self.0.lock().expect("external-link inbox");
        let mut save = || -> rusqlite::Result<()> {
            let tx = store.db.transaction()?;
            for id in ids {
                tx.execute("DELETE FROM external_links WHERE id = ?1", [id])?;
            }
            if clear_rejected {
                tx.execute(
                    "UPDATE external_link_status SET rejected = 0 WHERE id = 1",
                    [],
                )?;
            }
            tx.commit()
        };
        save().map_err(|_| "无法更新待处理链接。".into())
    }
}

fn count_links(db: &Connection) -> rusqlite::Result<usize> {
    db.query_row("SELECT COUNT(*) FROM external_links", [], |row| {
        row.get::<_, u32>(0)
    })
    .map(|count| count as usize)
}

fn save_received(
    db: &mut Connection,
    links: Vec<IncomingLink>,
    mut rejected: bool,
) -> rusqlite::Result<()> {
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let mut count = count_links(&tx)?;
    for IncomingLink { url, title } in links {
        if count < CAPACITY && tx.execute(INSERT_LINK, rusqlite::params![url, title])? != 0 {
            count += 1;
            continue;
        }
        let titled = fill_title(&tx, &url, title.as_deref())?;
        if count >= CAPACITY && titled == 0 {
            let exists: bool = tx.query_row(
                "SELECT EXISTS (SELECT 1 FROM external_links WHERE url = ?1)",
                [url],
                |row| row.get(0),
            )?;
            rejected |= !exists;
        }
    }
    if rejected {
        tx.execute(
            "UPDATE external_link_status SET rejected = 1 WHERE id = 1",
            [],
        )?;
    }
    tx.commit()
}

fn fill_title(db: &Connection, url: &str, title: Option<&str>) -> rusqlite::Result<usize> {
    let Some(title) = title else { return Ok(0) };
    db.execute(
        "UPDATE external_links SET title = ?2 WHERE url = ?1 AND title IS NULL",
        [url, title],
    )
}

fn candidates(requests: impl IntoIterator<Item = Url>) -> (Vec<IncomingLink>, bool) {
    let mut links = Vec::<IncomingLink>::new();
    let mut rejected = false;
    for request in requests
        .into_iter()
        .filter(|request| request.scheme() == "quickdownload")
    {
        if !is_add_request(&request) {
            rejected = true;
            continue;
        }
        let mut accepted = HashMap::new();
        let mut previous: Option<usize> = None;
        for (name, value) in request.query_pairs() {
            if name == "title" {
                if let Some(index) = previous.take() {
                    if links[index].title.is_none() {
                        links[index].title = batch_import::link_title(&value);
                    }
                } else {
                    rejected = true;
                }
                continue;
            }
            previous = None;
            let source = (name == "url"
                && value.len() <= MAX_URL_BYTES
                && !value.chars().any(char::is_control))
            .then(|| web_url(&value))
            .flatten();
            if let Some(source) = source {
                let source = source.to_string();
                if let Some(&index) = accepted.get(&source) {
                    previous = Some(index);
                    continue;
                }
                if accepted.len() == INPUT_LIMIT {
                    rejected = true;
                    continue;
                }
                previous = Some(links.len());
                accepted.insert(source.clone(), links.len());
                links.push(IncomingLink {
                    url: source,
                    title: None,
                });
            } else {
                rejected = true;
            }
        }
        rejected |= accepted.is_empty();
    }
    (links, rejected)
}

fn is_add_request(request: &Url) -> bool {
    request.as_str().len() <= MAX_REQUEST_BYTES
        && request.host_str() == Some("add")
        && matches!(request.path(), "" | "/")
        && request.username().is_empty()
        && request.password().is_none()
        && request.port().is_none()
        && request.fragment().is_none()
        && request.query().is_some()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn add(urls: impl IntoIterator<Item = String>) -> Url {
        let mut request = Url::parse("quickdownload://add").unwrap();
        for url in urls {
            request.query_pairs_mut().append_pair("url", &url);
        }
        request
    }

    #[test]
    fn external_links_accept_encoded_pages_and_keep_new_arrivals_on_dismissal() {
        let inbox = Inbox::from_db(Connection::open_in_memory().unwrap()).unwrap();
        let first = "https://example.test/watch?v=a%2Bb&ref=x+y#t=10";
        let second = "https://www.douyin.com/jingxuan?modal_id=7687104957715156287";
        inbox
            .receive([add([first.into(), second.into(), first.into()])])
            .unwrap();
        let reviewed = inbox.links().unwrap();
        assert_eq!(reviewed.len(), 2);
        assert_eq!(reviewed[0].url, first);
        assert_eq!(
            reviewed[1].url,
            "https://www.douyin.com/video/7687104957715156287"
        );
        assert_eq!(inbox.links().unwrap().len(), 2);
        inbox
            .receive([add(["http://127.0.0.1:44581/page.html".into()])])
            .unwrap();
        inbox.dismiss(&[reviewed[1].id], false).unwrap();
        let remaining = inbox.links().unwrap();
        assert_eq!(remaining.len(), 2);
        assert_eq!(remaining[0].id, reviewed[0].id);
        assert_eq!(remaining[1].url, "http://127.0.0.1:44581/page.html");
    }

    #[test]
    fn external_links_reject_other_routes_and_non_web_inputs_and_limit_pending_links() {
        let inbox = Inbox::from_db(Connection::open_in_memory().unwrap()).unwrap();
        inbox
            .receive([Url::parse("https://example.test/").unwrap()])
            .unwrap();
        assert!(inbox.status().is_none());
        inbox
            .receive([
                Url::parse("quickdownload://open?url=https%3A%2F%2Fexample.test").unwrap(),
                Url::parse("quickdownload://person@add?url=https%3A%2F%2Fexample.test").unwrap(),
                Url::parse("quickdownload://add/path?url=https%3A%2F%2Fexample.test").unwrap(),
                add([
                    "file:///Users/name/file".into(),
                    "https://user:pass@example.test".into(),
                    "https://example.test/\nstop".into(),
                    format!("https://example.test/{}", "a".repeat(MAX_URL_BYTES)),
                ]),
            ])
            .unwrap();
        assert!(inbox.status().unwrap().rejected);
        assert!(inbox.links().unwrap().is_empty());
        inbox.dismiss(&[], true).unwrap();
        assert!(inbox.status().is_none());

        inbox
            .receive([add(
                (0..=INPUT_LIMIT).map(|id| format!("https://example.test/{id}"))
            )])
            .unwrap();
        assert_eq!(inbox.status().unwrap().count, INPUT_LIMIT);
        assert!(inbox.status().unwrap().rejected);
        let first = &inbox.links().unwrap()[0];
        assert_eq!(first.url, "https://example.test/0");
        assert!(inbox.dismiss(&vec![first.id; CAPACITY + 1], false).is_err());
        assert_eq!(inbox.links().unwrap().len(), INPUT_LIMIT);
        inbox.dismiss(&[], true).unwrap();
        inbox
            .receive([add(["https://example.test/additional".into()])])
            .unwrap();
        assert_eq!(inbox.status().unwrap().count, INPUT_LIMIT + 1);
        assert!(!inbox.status().unwrap().rejected);
    }

    #[test]
    fn analysis_failures_survive_migration_and_clear_only_the_matching_retried_link() {
        let directory = tempfile::tempdir().unwrap();
        let database = directory.path().join("external-links.sqlite3");
        let legacy = Connection::open(&database).unwrap();
        legacy
            .execute_batch(
                "CREATE TABLE external_links (
                    id INTEGER PRIMARY KEY AUTOINCREMENT,
                    url TEXT NOT NULL UNIQUE,
                    received_at INTEGER NOT NULL,
                    title TEXT
                 );
                 INSERT INTO external_links (url, received_at, title) VALUES
                    ('https://example.test/a', 17, '第一课'),
                    ('https://example.test/b', 18, NULL),
                    ('https://example.test/c', 19, '第三课');",
            )
            .unwrap();
        drop(legacy);

        let inbox = Inbox::open(&database).unwrap();
        let original = inbox.links().unwrap();
        assert!(original.iter().all(|link| !link.analysis_failed && link.retry_at.is_none()));
        let sources = [
            (original[0].url.clone(), Some(original[0].id)),
            (original[1].url.clone(), Some(original[1].id)),
            ("https://example.test/removed".into(), Some(original[2].id)),
        ];
        let until = 2_000_000_000;
        inbox
            .record_analysis(
                &sources,
                Some(&[5, 11, 17]),
                &[
                    LinkFailure::new(5, "网站限流", Some(until)),
                    LinkFailure::new(11, "来源暂不可用", None),
                    LinkFailure::new(17, "已经移除的链接", Some(until)),
                ],
            )
            .unwrap();
        drop(inbox);

        let reopened = Inbox::open(&database).unwrap();
        let saved = reopened.links().unwrap();
        assert_eq!(saved[0].id, original[0].id);
        assert_eq!(saved[0].received_at, 17);
        assert_eq!(saved[0].title.as_deref(), Some("第一课"));
        assert!(saved[0].analysis_failed);
        assert_eq!(saved[0].retry_at, Some(i64::try_from(until).unwrap()));
        assert!(saved[1].analysis_failed && saved[1].retry_at.is_none());
        assert!(!saved[2].analysis_failed);
        let serialized = serde_json::to_value(&saved[0]).unwrap();
        assert_eq!(serialized["analysisFailed"], true);
        assert_eq!(serialized["retryAt"], until);

        reopened
            .record_analysis(&sources[..1], Some(&[5]), &[])
            .unwrap();
        let updated = reopened.links().unwrap();
        assert!(!updated[0].analysis_failed && updated[0].retry_at.is_none());
        assert!(updated[1].analysis_failed);
    }

    #[test]
    fn stores_large_manual_batches_in_order_and_rejects_invalid_or_excess_input_atomically() {
        let directory = tempfile::tempdir().unwrap();
        let database = directory.path().join("external-links.sqlite3");
        let inbox = Inbox::open(&database).unwrap();
        let entry = |number: usize| IncomingLink {
            url: format!("https://example.test/work/{number}"),
            title: Some(format!("课程 {number}")),
        };
        inbox.receive([add([entry(0).url])]).unwrap();
        let mut batch: Vec<_> = (0..=INPUT_LIMIT).map(entry).collect();
        batch.push(IncomingLink {
            url: "https://EXAMPLE.test/work/0".into(),
            title: Some("第二个标题".into()),
        });
        let receipt = inbox.store_batch(batch).unwrap();
        assert_eq!(
            (receipt.added, receipt.duplicates, receipt.updated_titles),
            (INPUT_LIMIT, 2, 1)
        );
        let malformed = IncomingLink {
            url: "file:///local.mp4".into(),
            title: None,
        };
        assert!(inbox.store_batch(vec![entry(INPUT_LIMIT + 1), malformed]).is_err());
        assert_eq!(inbox.status().unwrap().count, INPUT_LIMIT + 1);

        drop(inbox);
        let inbox = Inbox::open(&database).unwrap();
        let saved = inbox.links().unwrap();
        assert_eq!(saved.len(), INPUT_LIMIT + 1);
        for (number, link) in saved.iter().enumerate() {
            let expected = entry(number);
            assert_eq!(link.url, expected.url);
            assert_eq!(link.title, expected.title);
        }
        inbox
            .store_batch((INPUT_LIMIT + 1..CAPACITY).map(entry).collect())
            .unwrap();
        assert!(inbox.store_batch(vec![entry(CAPACITY)]).is_err());
        assert_eq!(inbox.status().unwrap().count, CAPACITY);
        assert!(!inbox.status().unwrap().rejected);
    }

    #[test]
    fn imports_more_than_one_batch_from_a_browser_file_and_persists_its_order() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("QuickDownload-博主作品.txt");
        let database = directory.path().join("external-links.sqlite3");
        let inbox = Inbox::open(&database).unwrap();
        let first = "https://www.bilibili.com/video/BV1bK411W797";
        inbox.receive([add([first.into()])]).unwrap();
        let mut urls = vec![first.to_owned()];
        urls.extend(
            (1..=999).map(|id| format!("https://www.douyin.com/video/7687104957715156{id:03}")),
        );
        std::fs::write(
            &path,
            format!(
                "\u{feff}{}\r\n{first}\r\nfile:///local.mov\r\n",
                urls.join("\r\n")
            ),
        )
        .unwrap();

        let receipt = inbox.import(std::slice::from_ref(&path)).unwrap();
        assert_eq!(receipt.file_name, "QuickDownload-博主作品.txt");
        assert_eq!(
            (receipt.added, receipt.duplicates, receipt.skipped),
            (999, 2, 1)
        );
        assert_eq!(inbox.import(std::slice::from_ref(&path)).unwrap().added, 0);
        drop(inbox);
        let reopened = Inbox::open(&database).unwrap();
        let links = reopened.links().unwrap();
        assert_eq!(
            links.iter().map(|entry| &entry.url).collect::<Vec<_>>(),
            urls.iter().collect::<Vec<_>>()
        );
        let consumed = links
            .iter()
            .take(INPUT_LIMIT)
            .map(|entry| entry.id)
            .collect::<Vec<_>>();
        reopened.dismiss(&consumed, false).unwrap();
        assert_eq!(reopened.links().unwrap()[0].url, urls[INPUT_LIMIT]);
        assert_eq!(reopened.status().unwrap().count, 900);
    }

    #[test]
    fn migrated_inbox_and_csv_keep_ids_dates_and_the_first_known_work_title() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("作品.csv");
        let database = directory.path().join("external-links.sqlite3");
        let old = Connection::open(&database).unwrap();
        old.execute_batch("CREATE TABLE external_links (id INTEGER PRIMARY KEY AUTOINCREMENT, url TEXT NOT NULL UNIQUE, received_at INTEGER NOT NULL); INSERT INTO external_links (id, url, received_at) VALUES (7, 'https://example.test/old', 1718200000);").unwrap();
        drop(old);
        let inbox = Inbox::open(&database).unwrap();
        let initial = inbox.links().unwrap();
        assert_eq!((initial[0].id, initial[0].received_at), (7, 1718200000));
        assert!(initial[0].title.is_none());
        std::fs::write(&path, "\u{feff}\"作品标题（文本）\",\"来源链接\"\r\n\"《课堂》, \"\"上集\"\"\",https://example.test/old\r\n别覆盖,https://example.test/old\r\n'=标题,https://example.test/literal\r\n''原标题,https://example.test/apostrophe\r\n,https://example.test/untitled\r\n").unwrap();
        let import = inbox.import(std::slice::from_ref(&path)).unwrap();
        assert_eq!(
            (import.added, import.duplicates, import.updated_titles),
            (3, 2, 1)
        );
        let repeat = inbox.import(std::slice::from_ref(&path)).unwrap();
        assert_eq!((repeat.added, repeat.updated_titles), (0, 0));
        drop(inbox);

        let inbox = Inbox::open(&database).unwrap();
        let links = inbox.links().unwrap();
        assert_eq!((links[0].id, links[0].received_at), (7, 1718200000));
        assert!(links[1].id > links[0].id);
        assert_eq!(
            links
                .iter()
                .map(|link| link.title.as_deref())
                .collect::<Vec<_>>(),
            [
                Some("《课堂》, \"上集\""),
                Some("=标题"),
                Some("'原标题"),
                None
            ]
        );
        std::fs::write(
            &path,
            "来源链接,标题\nhttps://example.test/untitled,'第三方表格\n",
        )
        .unwrap();
        assert_eq!(
            inbox
                .import(std::slice::from_ref(&path))
                .unwrap()
                .updated_titles,
            1
        );
        assert_eq!(
            inbox.links().unwrap()[3].title.as_deref(),
            Some("'第三方表格")
        );
    }

    #[test]
    fn inbox_csv_preserves_the_filtered_order_and_titles_across_import() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("收件箱.csv");
        let inbox = Inbox::from_db(Connection::open_in_memory().unwrap()).unwrap();
        inbox
            .store_batch(
                [
                    Some("=课程, \"上集\""),
                    Some("无需导出"),
                    Some("'原名"),
                    None,
                ]
                .into_iter()
                .enumerate()
                .map(|(index, title)| IncomingLink {
                    url: format!("https://example.test/{index}?a=b%2Bc&keep=x+y"),
                    title: title.map(str::to_owned),
                })
                .collect(),
            )
            .unwrap();
        let original = inbox.links().unwrap();
        let ids = [original[3].id, original[0].id, original[2].id];
        let (count, csv) = inbox.export_csv(ids.to_vec()).unwrap();
        assert_eq!(count, 3);
        assert!(csv.starts_with(b"\xef\xbb\xbf"));
        let raw_csv = std::str::from_utf8(&csv).unwrap();
        assert!(raw_csv.contains("\"'=课程, \"\"上集\"\"\""));
        assert!(raw_csv.contains("\"''原名\""));
        assert!(!raw_csv.contains("无需导出"));
        crate::portable_file::write_csv(&path, &csv, "链接清单").unwrap();

        let destination = Inbox::from_db(Connection::open_in_memory().unwrap()).unwrap();
        assert_eq!(destination.import(&[path]).unwrap().added, 3);
        let restored = destination.links().unwrap();
        for (actual, expected) in restored
            .iter()
            .zip([&original[0], &original[2], &original[3]])
        {
            assert_eq!(
                (&actual.url, &actual.title),
                (&expected.url, &expected.title)
            );
        }
        assert_eq!(inbox.links().unwrap().len(), 4);
        inbox.dismiss(&[ids[0]], false).unwrap();
        assert!(inbox.export_csv(ids.to_vec()).unwrap_err().contains("刷新"));
        assert!(inbox.export_csv(Vec::new()).is_err());
    }

    #[test]
    fn inbox_csv_round_trips_the_full_inbox_with_long_links() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("大清单.CSV");
        let inbox = Inbox::from_db(Connection::open_in_memory().unwrap()).unwrap();
        let title = "𠮷".repeat(240);
        inbox
            .store_batch(
                (0..CAPACITY)
                    .map(|index| {
                        let mut url = format!("https://example.test/{index}?signature=");
                        url.push_str(&"a".repeat(MAX_URL_BYTES - url.len()));
                        IncomingLink {
                            url,
                            title: Some(title.clone()),
                        }
                    })
                    .collect(),
            )
            .unwrap();
        let original = inbox.links().unwrap();
        let (count, csv) = inbox
            .export_csv(original.iter().map(|link| link.id).collect())
            .unwrap();
        assert_eq!(count, CAPACITY);
        assert!(csv.len() > 16 * 1024 * 1024);
        crate::portable_file::write_csv(&path, &csv, "链接清单").unwrap();
        let destination = Inbox::from_db(Connection::open_in_memory().unwrap()).unwrap();
        assert_eq!(destination.import(&[path]).unwrap().added, CAPACITY);
        let restored = destination.links().unwrap();
        for (actual, expected) in restored.iter().zip(&original) {
            assert_eq!(
                (&actual.url, &actual.title),
                (&expected.url, &expected.title)
            );
        }
    }

    #[test]
    fn titled_handoff_attaches_only_to_the_preceding_valid_link() {
        let inbox = Inbox::from_db(Connection::open_in_memory().unwrap()).unwrap();
        let mut request = Url::parse("quickdownload://add").unwrap();
        request
            .query_pairs_mut()
            .append_pair("title", "孤立标题")
            .append_pair(
                "url",
                "https://www.douyin.com/jingxuan?modal_id=7687104957715156287",
            )
            .append_pair("title", "课程 &url=示例")
            .append_pair("title", "不能覆盖")
            .append_pair("url", "https://example.test/valid")
            .append_pair("url", "file:///invalid")
            .append_pair("title", "不能串到前一条")
            .append_pair("url", "https://example.test/valid")
            .append_pair("title", " 第二个\u{0003}标题 ");
        inbox.receive([request]).unwrap();
        let links = inbox.links().unwrap();
        assert_eq!(links.len(), 2);
        assert_eq!(
            links[0].url,
            "https://www.douyin.com/video/7687104957715156287"
        );
        assert_eq!(links[0].title.as_deref(), Some("课程 &url=示例"));
        assert_eq!(links[1].title.as_deref(), Some("第二个标题"));
        assert!(inbox.status().unwrap().rejected);
    }

    #[test]
    fn import_exceeding_remaining_capacity_leaves_the_inbox_unchanged() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("more.csv");
        let inbox = Inbox::from_db(Connection::open_in_memory().unwrap()).unwrap();
        let urls = (0..CAPACITY - 1)
            .map(|id| IncomingLink {
                url: format!("https://example.test/{id}"),
                title: None,
            })
            .collect();
        save_received(&mut inbox.0.lock().unwrap().db, urls, false).unwrap();
        std::fs::write(&path, "来源链接,标题\nhttps://example.test/0,补充标题\nhttps://example.test/new-one,\nhttps://example.test/new-two,\n").unwrap();
        let before = inbox.links().unwrap();
        let error = inbox.import(std::slice::from_ref(&path)).unwrap_err();
        assert!(error.contains("还可存 1 条"), "{error}");
        let after = inbox.links().unwrap();
        assert_eq!(after.len(), before.len());
        assert_eq!(after.last().unwrap().id, before.last().unwrap().id);
        assert!(after[0].title.is_none());
        assert!(!inbox.status().unwrap().rejected);
        inbox.dismiss(&[before[1].id], false).unwrap();
        let import = inbox.import(std::slice::from_ref(&path)).unwrap();
        assert_eq!((import.added, import.updated_titles), (2, 1));
        assert_eq!(
            inbox.links().unwrap().last().unwrap().url,
            "https://example.test/new-two"
        );
    }

    #[test]
    fn external_inbox_keeps_receipts_and_rejected_state_across_reopen() {
        let directory = tempfile::tempdir().unwrap();
        let database = directory.path().join("external-links.sqlite3");
        let source = "https://example.test/video?name=%E8%AF%BE%E7%A8%8B#t=10";
        let next_source = "https://example.test/next";
        let inbox = Inbox::open(&database).unwrap();
        inbox
            .receive([add([source.into(), "invalid".into()])])
            .unwrap();
        let first = inbox.links().unwrap().remove(0);
        assert!(first.received_at > 0);
        drop(inbox);

        let inbox = Inbox::open(&database).unwrap();
        assert!(inbox.status().unwrap().rejected);
        inbox
            .receive([add([source.into(), next_source.into()])])
            .unwrap();
        let links = inbox.links().unwrap();
        assert_eq!(links.len(), 2);
        assert_eq!(links[0].id, first.id);
        assert_eq!(links[0].received_at, first.received_at);
        inbox.dismiss(&[first.id], true).unwrap();
        inbox.receive([add([source.into()])]).unwrap();
        let reopened = Inbox::open(&database).unwrap();
        let links = reopened.links().unwrap();
        assert_eq!(links[0].url, next_source);
        assert_eq!(links[1].url, source);
        assert!(links[1].id > first.id);
        assert!(!reopened.status().unwrap().rejected);
        reopened.dismiss(&[first.id], false).unwrap();
        assert_eq!(reopened.links().unwrap().len(), 2);
    }

    #[test]
    fn external_inbox_rolls_back_a_failed_batch_before_accepting_a_retry() {
        let inbox = Inbox::from_db(Connection::open_in_memory().unwrap()).unwrap();
        inbox
            .0
            .lock()
            .unwrap()
            .db
            .execute_batch(
                "CREATE TRIGGER block_receipt BEFORE INSERT ON external_links
             WHEN NEW.url = 'https://example.test/rejected'
             BEGIN SELECT RAISE(ABORT, 'test failure'); END;",
            )
            .unwrap();
        let first = "https://example.test/first";
        assert!(inbox
            .receive([add([first.into(), "https://example.test/rejected".into()])])
            .is_err());
        assert!(inbox.status().unwrap().storage_error.is_some());
        assert!(inbox.links().unwrap().is_empty());
        inbox.receive([add([first.into()])]).unwrap();
        assert_eq!(inbox.status().unwrap().count, 1);
        assert!(inbox.status().unwrap().storage_error.is_none());
    }
}
