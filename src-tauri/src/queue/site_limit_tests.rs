use super::*;
use crate::smoke::options;

#[test]
fn exposes_retry_availability_without_diagnostics_and_schedules_only_selected_429_failures() {
    let root = tempfile::tempdir().unwrap();
    let queue = tests::paused_queue(root.path());
    queue
        .enqueue((1..=4).map(tests::media).collect(), options(Mode::Video))
        .unwrap();
    let until = {
        let mut runtime = queue.state.lock().unwrap();
        let mut snapshot = runtime.snapshot.clone();
        let site = site_limits::site_for_task(&snapshot.tasks[0]).unwrap();
        let until = site_limits::record(&mut snapshot.site_limits, &site, now_seconds());
        for (task, error) in snapshot.tasks.iter_mut().zip([
            "HTTP Error 429",
            "HTTP Error 503",
            "HTTP Error 403",
            "HTTP Error 429",
        ]) {
            task.status = Status::Failed;
            task.error = Some(error.to_owned());
            task.diagnostics = Some(DiagnosticTrace::legacy(error));
        }
        snapshot.tasks[1]
            .diagnostics
            .as_mut()
            .unwrap()
            .retryable_network = Some(crate::network_retry::Reason::ServiceUnavailable);
        snapshot.tasks[0].progress = Some(37.0);
        snapshot.tasks[0].scheduled_at = Some(until + 60);
        runtime.commit(snapshot).unwrap();
        until
    };
    let before = queue.snapshot();
    let ids: Vec<_> = before
        .tasks
        .iter()
        .take(3)
        .map(|task| task.id.clone())
        .collect();
    let mut projected = before.clone();
    crate::prepare_snapshot(&mut projected);
    let task_rows = serde_json::to_value(projected).unwrap();
    let rows = task_rows["tasks"].as_array().unwrap();
    assert!(rows.iter().all(|row| row.get("diagnostics").is_none()));
    assert_eq!(rows[0]["siteLimitRetryAvailable"], true);
    assert_eq!(rows[0]["rateLimitedUntil"], until);
    assert_eq!(
        rows[0]["failureSummary"]["reason"],
        "网站限制请求频率（HTTP 429）"
    );
    assert_eq!(rows[1]["networkRetryAvailable"], true);
    assert!(rows[2].get("siteLimitRetryAvailable").is_none());
    assert!(rows[2].get("networkRetryAvailable").is_none());

    let scheduled = queue
        .apply_selection(&ids, SelectionAction::RetrySiteOnce)
        .unwrap();
    assert_eq!(scheduled.applied, 1);
    assert_eq!(scheduled.skipped, 2);
    let after = queue.snapshot();
    let task = &after.tasks[0];
    assert_eq!(task.status, Status::Waiting);
    assert!(task.rate_limit_retry_used);
    assert_eq!(task.progress, Some(37.0));
    assert_eq!(task.staging_folder, before.tasks[0].staging_folder);
    assert_eq!(task.scheduled_at, Some(until + 60));
    assert_eq!(site_limits::deadline(&after.site_limits, task), Some(until));
    assert!(after.paused);
    assert!(after.tasks[1..]
        .iter()
        .all(|task| task.status == Status::Failed));

    let network = queue
        .apply_selection(&ids, SelectionAction::RetryNetwork)
        .unwrap();
    assert_eq!(network.applied, 1);
    assert_eq!(queue.snapshot().tasks[1].status, Status::Waiting);
    assert!(!queue.snapshot().tasks[1].rate_limit_retry_used);
}

#[test]
fn snapshot_summarizes_legacy_storage_failures_for_queue_recovery() {
    let root = tempfile::tempdir().unwrap();
    let queue = tests::paused_queue(root.path());
    queue
        .enqueue(vec![tests::media(1), tests::media(2)], options(Mode::Video))
        .unwrap();
    let mut snapshot = queue.snapshot();
    let task = &mut snapshot.tasks[0];
    task.status = Status::Failed;
    task.error = Some("No space left on device: /private/sentinel".into());
    assert!(task.diagnostics.is_none());
    crate::prepare_snapshot(&mut snapshot);
    let payload = serde_json::to_value(&snapshot).unwrap();
    let summary = &payload["tasks"][0]["failureSummary"];
    assert_eq!(summary["storageRecovery"], true);
    assert!(!summary["reason"]
        .as_str()
        .unwrap()
        .contains("/private/sentinel"));
    assert!(payload["tasks"][1].get("failureSummary").is_none());
    let restored: Snapshot = serde_json::from_value(payload).unwrap();
    assert!(restored.tasks[0].failure_summary.is_none());
}

#[test]
fn queue_reports_expired_site_limit_during_a_recovery_probe() {
    let root = tempfile::tempdir().unwrap();
    let queue = tests::paused_queue(root.path());
    let first = tests::media(1);
    let site = site_limits::site_for_url(&first.url).unwrap();
    queue
        .enqueue(vec![first, tests::media(2)], options(Mode::Video))
        .unwrap();
    {
        let mut runtime = queue.state.lock().unwrap();
        let mut next = runtime.snapshot.clone();
        let now = now_seconds();
        site_limits::record(&mut next.site_limits, &site, now - 130);
        next.paused = false;
        for task in &mut next.tasks {
            // Keep the tasks queued while checking UI state without issuing downloads.
            task.scheduled_at = Some(now + 3600);
        }
        runtime.commit(next).unwrap();
    }

    let (revision, before, _) = queue.snapshot_update(None);
    assert!(!before.unwrap().tasks[0].waiting_for_site_recovery);
    let probe = queue.begin_site_probe(site).unwrap();
    let (_, checking, _) = queue.snapshot_update(Some(revision));
    let tasks = checking.unwrap().tasks;
    assert!(tasks.iter().all(|task| task.waiting_for_site_recovery));
    queue.action(&tasks[0].id, "pause").unwrap();
    let (revision, paused, _) = queue.snapshot_update(None);
    let tasks = paused.unwrap().tasks;
    assert_eq!(tasks[0].status, Status::Paused);
    assert!(!tasks[0].waiting_for_site_recovery);
    assert!(tasks[1].waiting_for_site_recovery);

    drop(probe);
    let (_, after, _) = queue.snapshot_update(Some(revision));
    assert!(!after.unwrap().tasks[1].waiting_for_site_recovery);
}

#[test]
#[ignore = "requires bundled tools and the local transfer fixture"]
fn priority_selection_runs_in_queue_order_when_the_site_slot_frees() {
    tauri::async_runtime::block_on(async {
        let temp = tempfile::tempdir().unwrap();
        let resources = PathBuf::from(std::env::var_os("QD_TEST_RESOURCES").unwrap());
        let base = std::env::var("QD_TRANSFER_TEST_BASE_URL").unwrap();
        let site = site_limits::site_for_url(&base).unwrap();
        let settings = Settings {
            destination: temp.path().join("downloads").to_string_lossy().into_owned(),
            concurrency: 4,
            connection: crate::connection::Connection {
                direct: true,
                site_download_limits: [(site, 1)].into(),
                ..Default::default()
            },
            transcription: Default::default(),
            folder_by: Default::default(),
        };
        let tools = Tools::discover(&resources, temp.path().join("cache"));
        let queue = Queue::open(&temp.path().join("queue.sqlite3"), settings, tools).unwrap();
        queue.set_paused(true).unwrap();
        let run = Uuid::new_v4();
        let items = ["socket-timeout", "site-peer", "site-peer", "site-peer"]
            .into_iter()
            .enumerate()
            .map(|(index, route)| MediaItem {
                url: format!("{base}/transfer-{route}.html?run={run}-{index}"),
                ..tests::media(index as u8)
            })
            .collect();
        let mut recipe = options(Mode::Video);
        recipe.transfer.retries = Some(0);
        queue.enqueue(items, recipe).unwrap();
        let initial = queue.snapshot();
        queue.set_paused(false).unwrap();
        let result = queue
            .apply_selection(
                &[initial.tasks[3].id.clone(), initial.tasks[2].id.clone()],
                SelectionAction::Prioritize,
            )
            .unwrap();
        assert_eq!((result.applied, result.skipped), (2, 0));
        let waiting = queue.snapshot();
        assert!(waiting.tasks[0].status.running());
        assert!(waiting.tasks[1..]
            .iter()
            .all(|task| task.status == Status::Waiting));

        wait(&queue, |snapshot| {
            snapshot.tasks[0].status == Status::Failed
                && snapshot.tasks[1..]
                    .iter()
                    .all(|task| task.status == Status::Done)
        })
        .await;
        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        let mut starts = Vec::new();
        for index in [2, 3, 1] {
            let response = client
                .get(format!("{base}/transfer-stats?run={run}-{index}"))
                .send()
                .await
                .unwrap()
                .bytes()
                .await
                .unwrap();
            let stats: Value = serde_json::from_slice(&response).unwrap();
            starts.push(stats["site-peer"]["pageTimes"][0].as_f64().unwrap());
        }
        assert!(
            starts.windows(2).all(|pair| pair[0] < pair[1]),
            "{starts:?}"
        );
    });
}

#[test]
#[ignore = "requires bundled tools and the local transfer fixture"]
fn per_site_download_limit_holds_peers_and_leaves_other_sites_running() {
    tauri::async_runtime::block_on(async {
        let temp = tempfile::tempdir().unwrap();
        let resources = PathBuf::from(std::env::var_os("QD_TEST_RESOURCES").unwrap());
        let base = std::env::var("QD_TRANSFER_TEST_BASE_URL").unwrap();
        let site = site_limits::site_for_url(&base).unwrap();
        let other = base.replace("127.0.0.1", "localhost");
        assert_ne!(
            site_limits::site_for_url(&other).as_deref(),
            Some(site.as_str())
        );
        let settings = Settings {
            destination: temp.path().join("downloads").to_string_lossy().into_owned(),
            concurrency: 4,
            connection: crate::connection::Connection {
                direct: true,
                site_download_limits: [(site.clone(), 1)].into(),
                ..Default::default()
            },
            transcription: Default::default(),
            folder_by: Default::default(),
        };
        let tools = Tools::discover(&resources, temp.path().join("cache"));
        let database = temp.path().join("library.sqlite3");
        let queue = Queue::open(&database, settings.clone(), tools.clone()).unwrap();
        queue.set_paused(true).unwrap();
        let run = Uuid::new_v4();
        let items = [
            MediaItem {
                url: format!("{base}/transfer-socket-timeout.html?run={run}"),
                ..tests::media(1)
            },
            MediaItem {
                url: format!("{base}/transfer-site-peer.html?run={run}"),
                ..tests::media(2)
            },
            MediaItem {
                url: format!("{other}/transfer-site-peer.html?run={run}-other"),
                ..tests::media(3)
            },
        ];
        let mut recipe = options(Mode::Video);
        recipe.transfer.retries = Some(0);
        queue.enqueue(items.into(), recipe).unwrap();
        queue.set_paused(false).unwrap();
        let (_, wire, _) = queue.snapshot_update(None);
        let tasks = wire.unwrap().tasks;
        assert!(tasks[0].status.running());
        assert_eq!(tasks[1].status, Status::Waiting);
        assert_eq!(tasks[1].waiting_for_site_download_limit, Some(1));
        assert!(tasks[2].status.running() || tasks[2].status == Status::Done);

        queue.action(&tasks[1].id, "pause").unwrap();
        assert_eq!(queue.snapshot().tasks[1].status, Status::Paused);
        queue.action(&tasks[1].id, "resume").unwrap();
        assert_eq!(queue.snapshot().tasks[1].status, Status::Waiting);
        let finished = wait(&queue, |snapshot| {
            snapshot.tasks[0].status == Status::Failed
                && snapshot.tasks[1..]
                    .iter()
                    .all(|task| task.status == Status::Done)
        })
        .await;
        assert!(finished.site_limits.is_empty());
        let (_, wire, _) = queue.snapshot_update(None);
        assert!(wire
            .unwrap()
            .tasks
            .iter()
            .all(|task| task.waiting_for_site_download_limit.is_none()));
        drop(queue);
        let reopened = Queue::open(
            &database,
            Settings {
                connection: Default::default(),
                ..settings
            },
            tools,
        )
        .unwrap();
        assert_eq!(
            reopened
                .settings()
                .connection
                .site_download_limits
                .get(&site),
            Some(&1)
        );
    });
}

#[test]
#[ignore = "requires bundled tools and the local transfer and media fixtures"]
fn batch_details_and_hls_identification_keep_the_same_site_wait() {
    tauri::async_runtime::block_on(async {
        let temp = tempfile::tempdir().unwrap();
        let resources = PathBuf::from(std::env::var_os("QD_TEST_RESOURCES").unwrap());
        let transfer = std::env::var("QD_TRANSFER_TEST_BASE_URL").unwrap();
        let other = std::env::var("QD_TEST_BASE_URL").unwrap();
        let settings = Settings {
            destination: temp.path().join("downloads").to_string_lossy().into_owned(),
            concurrency: 2,
            connection: crate::connection::Connection {
                direct: true,
                ..Default::default()
            },
            transcription: Default::default(),
            folder_by: Default::default(),
        };
        let tools = Tools::discover(&resources, temp.path().join("cache"));
        let queue = Queue::open(
            &temp.path().join("library.sqlite3"),
            settings.clone(),
            tools.clone(),
        )
        .unwrap();
        queue.set_paused(true).unwrap();
        let foreign = tools
            .analyze(vec![format!("{other}/page.html")], &settings.connection)
            .await
            .unwrap()
            .items
            .remove(0);
        let foreign = MediaItem {
            is_flat: true,
            source_index: Some(8),
            ..foreign
        };
        let run = Uuid::new_v4();
        let detail = MediaItem {
            url: format!("{transfer}/probe-throttle.html?run={run}"),
            media_id: None,
            source_index: Some(2),
            ..foreign.clone()
        };
        let peer = MediaItem {
            url: format!("{transfer}/transfer-site-peer.html?run={run}"),
            source_index: Some(6),
            ..detail.clone()
        };
        let manifest = MediaItem {
            url: format!("{transfer}/hls-throttle.m3u8?run={run}"),
            ..detail.clone()
        };
        let site = site_limits::site_for_url(&peer.url).unwrap();
        let lookup = |items| tools.batch_media_details(items, &settings.connection, Some(&queue));
        let identify = || {
            queue.gate_site_request(
                &manifest.url,
                tools.hls_sections(manifest.clone(), &settings.connection),
                |_| &[],
            )
        };
        let report = lookup(vec![
            detail.clone(),
            foreign.clone(),
            peer.clone(),
            peer.clone(),
        ])
        .await
        .unwrap();
        assert_eq!(report.items.len(), 1, "{:?}", report.warnings);
        assert_eq!(report.items[0].identity(), foreign.identity());
        assert_eq!(report.items[0].source_index, Some(8));
        assert_eq!(report.items[0].subtitles.len(), 2);
        let until = queue.snapshot().site_limits[&site].until;
        assert_eq!(
            report
                .rate_limited
                .iter()
                .map(|wait| (wait.key.clone(), wait.until))
                .collect::<Vec<_>>(),
            [(detail.identity(), until), (peer.identity(), until)]
        );
        let blocked_hls = identify().await.err().unwrap();
        assert_eq!(blocked_hls.rate_limited_until, Some(until));
        let stats = reqwest::Client::builder()
            .no_proxy()
            .build()
            .unwrap()
            .get(format!("{transfer}/transfer-stats?run={run}"))
            .send()
            .await
            .unwrap()
            .bytes()
            .await
            .unwrap();
        let stats: Value = serde_json::from_slice(&stats).unwrap();
        assert_eq!(stats["/probe-throttle.html"]["attempts"], 1);
        assert!(stats["site-peer"]["pageTimes"].is_null());
        assert!(stats["/hls-throttle.m3u8"].is_null());

        move_deadline(&queue, &site, now_seconds(), 2);
        let hls_limit = identify().await.err().unwrap();
        assert!(hls_limit.message.contains("HTTP 429"));
        let renewed = hls_limit.rate_limited_until.unwrap();
        assert!(renewed > until);
        let blocked_detail = lookup(vec![peer.clone()]).await.unwrap();
        assert!(blocked_detail.items.is_empty());
        assert_eq!(blocked_detail.rate_limited[0].until, renewed);

        move_deadline(&queue, &site, now_seconds(), 2);
        let sections = serde_json::to_value(identify().await.unwrap()).unwrap();
        assert_eq!(sections[0]["index"], 0);
        assert_eq!(sections[1]["index"], 1);
        assert!(queue.snapshot().site_limits.is_empty());
        let recovered = lookup(vec![peer]).await.unwrap();
        assert!(recovered.rate_limited.is_empty());
        assert_eq!(recovered.items[0].source_index, Some(6));
        assert!(!recovered.items[0].is_flat);
    });
}

#[cfg(unix)]
#[test]
fn search_retains_partial_results_and_shares_the_site_recovery_gate() {
    use std::os::unix::fs::PermissionsExt;

    tauri::async_runtime::block_on(async {
        let temp = tempfile::tempdir().unwrap();
        let resources = temp.path().join("resources");
        fs::create_dir_all(resources.join("tools")).unwrap();
        let executable = resources.join("tools/yt-dlp");
        let script = r#"#!/bin/sh
for target do :; done
case "$target" in
  ytsearch3:partial)
    printf '%s\n' 'WARNING: HTTP Error 429: Too Many Requests' >&2
    printf '%s\n' '{"entries":[{"url":"https://www.youtube.com/watch?v=example","title":"Partial"}]}'
    ;;
  ytsearch3:again)
    printf '%s\n' '{"entries":[{"url":"https://www.youtube.com/watch?v=example","title":"Recovered"}]}'
    ;;
  'https://www.youtube.com/playlist?list=Partial')
    case " $* " in
      *' --playlist-items 1:101 '*)
        printf '%s\n' 'WARNING: HTTP Error 429' >&2
        printf '%s\n' '{"_type":"playlist","playlist_count":350,"requested_entries":[1],"entries":[{"url":"https://youtu.be/first"}]}'
        ;;
      *' --playlist-items 2:102 '*)
        printf '%s\n' 'ERROR: HTTP Error 429' >&2
        printf '%s\n' '{"_type":"playlist","playlist_count":350,"requested_entries":[2],"entries":[{"url":"https://youtu.be/second"}]}'
        exit 1
        ;;
      *) exit 2 ;;
    esac
    ;;
  bilisearch3:again) printf '%s\n' '{"entries":[{"url":"https://www.bilibili.com/video/av123","title":"Bilibili"}]}' ;;
  scsearch3:again) printf '%s\n' '{"entries":[{"url":"https://soundcloud.com/user/clip","title":"SoundCloud"}]}' ;;
  *) exit 2 ;;
esac
"#;
        fs::write(&executable, script).unwrap();
        fs::set_permissions(&executable, fs::Permissions::from_mode(0o700)).unwrap();
        let tools = Tools::discover(&resources, temp.path().join("cache"));
        let settings = Settings {
            destination: temp.path().join("downloads").to_string_lossy().into_owned(),
            concurrency: 1,
            connection: Default::default(),
            transcription: Default::default(),
            folder_by: Default::default(),
        };
        let queue = Queue::open(
            &temp.path().join("library.sqlite3"),
            settings.clone(),
            tools.clone(),
        )
        .unwrap();
        queue.set_paused(true).unwrap();
        let search =
            |platform, query| tools.search(platform, query, 3, &settings.connection, Some(&queue));
        let first = search("youtube", "partial").await.unwrap();
        assert_eq!(first.items[0].title, "Partial");
        assert_eq!(first.sources[0].count, 1);
        assert!(first.warnings[0].contains("HTTP 429"));
        let until = first.sources[0].rate_limited_until.unwrap();
        assert!(until > now_seconds());
        let blocked_link = tools
            .analyze_links(
                vec![String::from("https://youtu.be/example")],
                None,
                &settings.connection,
                Some(&queue),
            )
            .await
            .unwrap();
        assert_eq!(blocked_link.failures[0].rate_limited_until, Some(until));
        assert!(blocked_link.failures[0].site_probe_deferred);
        assert!(blocked_link.failures[0].login_settings);
        assert!(blocked_link.failures[0].message.contains("YouTube"));
        assert!(blocked_link.failures[0].resolved_url.is_none());

        let all = search("all", "again").await.unwrap();
        assert_eq!(
            all.items
                .iter()
                .map(|item| item.title.as_str())
                .collect::<Vec<_>>(),
            ["Bilibili", "SoundCloud"]
        );
        assert_eq!(all.sources[0].rate_limited_until, Some(until));
        assert_eq!(all.sources[0].count, 0);
        assert!(all.sources[1..]
            .iter()
            .all(|source| source.rate_limited_until.is_none()));

        move_deadline(&queue, "youtube.com", now_seconds(), 1);
        let permit = queue.begin_site_probe("youtube.com".into()).unwrap();
        let busy_link = tools
            .analyze_links(
                vec![String::from("https://youtu.be/example")],
                None,
                &settings.connection,
                Some(&queue),
            )
            .await
            .unwrap();
        assert!(busy_link.failures[0].site_probe_deferred);
        assert!(busy_link.failures[0].rate_limited_until.is_none());
        assert!(search("youtube", "again")
            .await
            .err()
            .unwrap()
            .contains("恢复检查"));
        drop(permit);
        let recovered = search("youtube", "again").await.unwrap();
        assert_eq!(recovered.items[0].title, "Recovered");
        assert!(recovered.sources.is_empty());
        assert!(!queue.snapshot().site_limits.contains_key("youtube.com"));

        let url = "https://www.youtube.com/playlist?list=Partial";
        let first_page = tools
            .analyze_links(vec![url.into()], None, &settings.connection, Some(&queue))
            .await
            .unwrap();
        let first_page = &first_page.playlists[0];
        let until = first_page.rate_limited_until.unwrap();
        assert_eq!(first_page.end, 1);
        assert_eq!(first_page.next_start, Some(2));
        let load_next = || {
            queue.gate_site_request_with_deadline(
                url,
                tools.analyze_playlist_page(
                    url,
                    crate::playlist::PlaylistRange::new(2, 101).unwrap(),
                    &settings.connection,
                ),
                |page| &page.result.warnings,
            )
        };
        assert_eq!(
            load_next().await.err().unwrap().rate_limited_until,
            Some(until)
        );
        move_deadline(&queue, "youtube.com", now_seconds(), 1);
        let (partial_page, next_until) = load_next().await.unwrap();
        assert!(partial_page.interrupted);
        assert_eq!(partial_page.playlist.next_start, Some(3));
        assert_eq!(partial_page.result.items[0].source_index, Some(2));
        assert!(next_until.unwrap() > until);
    });
}

#[test]
#[ignore = "requires bundled tools and the local transfer and media fixtures"]
fn simulation_reports_site_waits_without_recontacting_the_limited_origin() {
    tauri::async_runtime::block_on(async {
        let temp = tempfile::tempdir().unwrap();
        let resources = PathBuf::from(std::env::var_os("QD_TEST_RESOURCES").unwrap());
        let transfer = std::env::var("QD_TRANSFER_TEST_BASE_URL").unwrap();
        let other = std::env::var("QD_TEST_BASE_URL").unwrap();
        let settings = Settings {
            destination: temp.path().join("downloads").to_string_lossy().into_owned(),
            concurrency: 1,
            connection: crate::connection::Connection {
                direct: true,
                ..Default::default()
            },
            transcription: Default::default(),
            folder_by: Default::default(),
        };
        let tools = Tools::discover(&resources, temp.path().join("cache"));
        let queue = Queue::open(
            &temp.path().join("library.sqlite3"),
            settings.clone(),
            tools.clone(),
        )
        .unwrap();
        queue.set_paused(true).unwrap();
        let foreign = tools
            .analyze(vec![format!("{other}/page.html")], &settings.connection)
            .await
            .unwrap()
            .items
            .remove(0);
        let run = Uuid::new_v4();
        let limited = MediaItem {
            url: format!("{transfer}/probe-throttle.html?run={run}"),
            media_id: None,
            ..foreign.clone()
        };
        let peer = MediaItem {
            url: format!("{transfer}/transfer-site-peer.html?run={run}"),
            ..limited.clone()
        };
        let site = site_limits::site_for_url(&peer.url).unwrap();
        let simulate = |items| {
            tools.simulate_download_plan(
                items,
                options(Mode::Video),
                settings.connection.clone(),
                Some(&queue),
            )
        };
        let report = serde_json::to_value(
            simulate(vec![limited.clone(), foreign.clone(), peer.clone()])
                .await
                .unwrap(),
        )
        .unwrap();
        let rows = report["rows"].as_array().unwrap();
        assert_eq!(rows.len(), 3);
        let until = queue.snapshot().site_limits[&site].until;
        assert!(until > now_seconds());
        assert_eq!(rows[0]["key"], limited.identity());
        assert_eq!(rows[0]["rateLimitedUntil"], until);
        assert!(rows[0]["warning"].as_str().unwrap().contains("HTTP 429"));
        assert_eq!(rows[1]["key"], foreign.identity());
        assert!(rows[1]["rateLimitedUntil"].is_null());
        assert!(!rows[1]["files"].as_array().unwrap().is_empty());
        assert_eq!(rows[2]["key"], peer.identity());
        assert_eq!(rows[2]["rateLimitedUntil"], until);
        let stats = reqwest::Client::builder()
            .no_proxy()
            .build()
            .unwrap()
            .get(format!("{transfer}/transfer-stats?run={run}"))
            .send()
            .await
            .unwrap()
            .bytes()
            .await
            .unwrap();
        let stats: Value = serde_json::from_slice(&stats).unwrap();
        assert_eq!(stats["/probe-throttle.html"]["attempts"], 1);
        assert!(stats["site-peer"]["pageTimes"].is_null());

        move_deadline(&queue, &site, now_seconds(), 1);
        let recovery = serde_json::to_value(simulate(vec![limited, peer]).await.unwrap()).unwrap();
        assert!(recovery["rows"].as_array().unwrap().iter().all(|row| {
            row["rateLimitedUntil"].is_null() && !row["files"].as_array().unwrap().is_empty()
        }));
        assert!(queue.snapshot().site_limits.is_empty());
        assert!(!temp.path().join("downloads").exists());
    });
}

#[test]
#[ignore = "requires bundled tools and the local transfer and media fixtures"]
fn link_batches_and_subscriptions_share_persistent_site_waits() {
    tauri::async_runtime::block_on(async {
        let temp = tempfile::tempdir().unwrap();
        let resources = PathBuf::from(std::env::var_os("QD_TEST_RESOURCES").unwrap());
        let transfer = std::env::var("QD_TRANSFER_TEST_BASE_URL").unwrap();
        let other = std::env::var("QD_TEST_BASE_URL").unwrap();
        let settings = Settings {
            destination: temp.path().join("downloads").to_string_lossy().into_owned(),
            concurrency: 2,
            connection: crate::connection::Connection {
                direct: true,
                ..Default::default()
            },
            transcription: Default::default(),
            folder_by: Default::default(),
        };
        let tools = Tools::discover(&resources, temp.path().join("cache"));
        let database = temp.path().join("library.sqlite3");
        let queue = Queue::open(&database, settings.clone(), tools.clone()).unwrap();
        queue.set_paused(true).unwrap();
        let run = Uuid::new_v4();
        let limited = format!("{transfer}/probe-throttle.html?run={run}");
        let peer = format!("{transfer}/transfer-site-peer.html?run={run}");
        let other_url = format!("{other}/page.html");
        let source = format!("{transfer}/subscription-throttle.xml?run={run}");
        let site = site_limits::site_for_url(&source).unwrap();
        let parsed = tools
            .analyze_links(
                vec![limited.clone(), peer.clone(), other_url],
                Some(vec![2, 6, 8]),
                &settings.connection,
                Some(&queue),
            )
            .await
            .unwrap();
        assert_eq!(parsed.item_positions, [8]);
        assert_eq!(
            parsed
                .failures
                .iter()
                .map(|failure| failure.position)
                .collect::<Vec<_>>(),
            [2, 6]
        );
        let snapshot = queue.snapshot();
        let first_wait = snapshot.site_limits[&site].until;
        assert!(first_wait > now_seconds());
        assert!(parsed
            .failures
            .iter()
            .all(|failure| failure.rate_limited_until == Some(first_wait)));
        assert!(parsed.failures[0].message.contains("HTTP 429"));
        assert!(!parsed.failures[0].site_probe_deferred);
        assert!(parsed.failures[1].site_probe_deferred);
        let mut issued = false;
        let pagination = queue
            .gate_site_request(
                &peer,
                async {
                    issued = true;
                    Ok::<_, String>(Vec::<String>::new())
                },
                |warnings| warnings,
            )
            .await;
        assert!(pagination.is_err());
        assert!(!issued);
        let stats = reqwest::Client::builder()
            .no_proxy()
            .build()
            .unwrap()
            .get(format!("{transfer}/transfer-stats?run={run}"))
            .send()
            .await
            .unwrap()
            .bytes()
            .await
            .unwrap();
        let stats: Value = serde_json::from_slice(&stats).unwrap();
        assert_eq!(stats["/probe-throttle.html"]["attempts"], 1);
        assert!(stats["site-peer"]["pageTimes"].is_null());

        let subscribe = |url| NewSubscription {
            destination: Default::default(),
            name: "Test subscription".into(),
            url,
            interval_minutes: 120,
            download_existing: false,
            options: options(Mode::Video),
            rules: SubscriptionRules::default(),
        };
        let id = queue.add_subscription(subscribe(source.clone())).unwrap();
        let unrelated = queue
            .add_subscription(subscribe(format!("{other}/subscription.xml")))
            .unwrap();
        assert_eq!(queue.due_subscriptions(), [unrelated.as_str()]);
        assert!(queue.check_subscription(id.clone()).await.is_err());
        assert_eq!(
            queue.subscriptions()[0].rate_limited_until,
            Some(first_wait)
        );
        queue.check_subscription(unrelated.clone()).await.unwrap();
        assert!(queue.subscriptions()[1].initialized);

        let peer_item = MediaItem {
            url: peer.clone(),
            ..parsed.result.items[0].clone()
        };
        queue
            .enqueue(vec![peer_item], options(Mode::Video))
            .unwrap();
        move_deadline(&queue, &site, now_seconds(), 2);
        let recovered = queue.begin_site_probe(site.clone()).unwrap();
        assert!(queue.due_subscriptions().is_empty());
        queue.set_paused(false).unwrap();
        assert_eq!(
            queue.snapshot().tasks[0].status,
            Status::Waiting,
            "a recovery probe owns the site"
        );
        queue.set_paused(true).unwrap();
        let busy = tools
            .analyze_links(vec![peer], None, &settings.connection, Some(&queue))
            .await
            .unwrap();
        assert!(busy.failures[0].message.contains("恢复检查"));
        drop(recovered);
        assert_eq!(queue.due_subscriptions(), [id.as_str()]);
        queue.check_subscription(id.clone()).await.unwrap();
        let baseline = queue.snapshot().subscriptions[0].known_urls.clone();
        assert!(!baseline.is_empty());
        assert!(queue.snapshot().site_limits.is_empty());
        assert!(queue.due_subscriptions().is_empty());
        queue.check_subscription(id.clone()).await.unwrap();
        let limited_view = &queue.subscriptions()[0];
        let next_wait = limited_view.rate_limited_until.unwrap();
        assert!(next_wait > now_seconds());
        assert!(limited_view.error.as_ref().unwrap().contains("HTTP 429"));
        assert_eq!(queue.snapshot().subscriptions[0].known_urls, baseline);
        assert!(queue.snapshot().subscriptions[0].retry_after_site_limit);
        assert!(queue.due_subscriptions().is_empty());
        drop(queue);

        let queue = Queue::open(&database, settings, tools).unwrap();
        assert_eq!(queue.subscriptions()[0].rate_limited_until, Some(next_wait));
        assert!(queue.due_subscriptions().is_empty());
        move_deadline(&queue, &site, now_seconds(), 2);
        assert_eq!(queue.due_subscriptions(), [id.as_str()]);
        queue.check_subscription(id.clone()).await.unwrap();
        let snapshot = queue.snapshot();
        assert!(snapshot.site_limits.is_empty());
        assert!(snapshot.subscriptions[0].initialized);
        assert_eq!(snapshot.subscriptions[0].known_urls, baseline);
        assert!(!snapshot.subscriptions[0].retry_after_site_limit);
        assert_eq!(snapshot.tasks.len(), 1, "no duplicate subscription media");
        assert!(queue.due_subscriptions().is_empty());
    });
}

#[test]
#[ignore = "requires bundled tools and the local transfer and media fixtures"]
fn site_throttle_waits_through_reopen_and_recovers_in_order() {
    tauri::async_runtime::block_on(async {
        let temp = tempfile::tempdir().unwrap();
        let resources = PathBuf::from(std::env::var_os("QD_TEST_RESOURCES").unwrap());
        let transfer = std::env::var("QD_TRANSFER_TEST_BASE_URL").unwrap();
        let other = std::env::var("QD_TEST_BASE_URL").unwrap();
        let tools = Tools::discover(&resources, temp.path().join("cache"));
        let settings = Settings {
            destination: temp.path().join("downloads").to_string_lossy().into_owned(),
            concurrency: 1,
            connection: crate::connection::Connection {
                direct: true,
                ..Default::default()
            },
            transcription: Default::default(),
            folder_by: Default::default(),
        };
        let run = Uuid::new_v4();
        let url = |route: &str| format!("{transfer}/transfer-{route}.html?run={run}");
        let urls = [
            url("site-limit"),
            url("site-peer"),
            format!("{other}/fixture.mp4"),
        ];
        let inspected = tools
            .analyze(urls.to_vec(), &settings.connection)
            .await
            .unwrap();
        assert_eq!(inspected.items.len(), 3, "{:?}", inspected.warnings);
        let database = temp.path().join("queue.sqlite3");
        let queue = Queue::open(&database, settings.clone(), tools.clone()).unwrap();
        queue.set_paused(true).unwrap();
        queue
            .enqueue(inspected.items, options(Mode::Video))
            .unwrap();
        let ids = queue
            .snapshot()
            .tasks
            .iter()
            .map(|task| task.id.clone())
            .collect::<Vec<_>>();
        let started_at = now_seconds();
        queue.set_paused(false).unwrap();

        let snapshot = wait(&queue, |snapshot| snapshot.tasks[2].status == Status::Done).await;
        let site = site_limits::site_for_task(&snapshot.tasks[0]).unwrap();
        assert_eq!(
            site_limits::site_for_task(&snapshot.tasks[1]).as_ref(),
            Some(&site)
        );
        assert_ne!(
            site_limits::site_for_task(&snapshot.tasks[2]).as_ref(),
            Some(&site)
        );
        let deadline = snapshot.site_limits[&site].until;
        assert!((started_at + 120..=now_seconds() + 120).contains(&deadline));
        assert_eq!(snapshot.tasks[0].status, Status::Waiting);
        assert!(snapshot.tasks[0].rate_limit_retry_used);
        assert!(snapshot.tasks[0].scheduled_at.is_none());
        assert_eq!(snapshot.tasks[1].status, Status::Waiting);
        let mut planned = snapshot.tasks[1].clone();
        planned.scheduled_at = Some(deadline + 30);
        assert_eq!(
            ready_at(&planned, &snapshot.site_limits),
            Some(deadline + 30)
        );
        planned.scheduled_at = Some(deadline - 30);
        assert_eq!(ready_at(&planned, &snapshot.site_limits), Some(deadline));
        let stats = reqwest::Client::builder()
            .no_proxy()
            .build()
            .unwrap()
            .get(format!("{transfer}/transfer-stats?run={run}"))
            .send()
            .await
            .unwrap()
            .bytes()
            .await
            .unwrap();
        let stats: Value = serde_json::from_slice(&stats).unwrap();
        assert_eq!(stats["site-limit"]["attempts"], 1);
        assert!(stats["site-peer"]["attempts"].is_null());

        queue.action(&ids[0], "pause").unwrap();
        queue.set_paused(true).unwrap();
        drop(queue);
        let queue = Queue::open(&database, settings.clone(), tools.clone()).unwrap();
        let snapshot = queue.snapshot();
        assert_eq!(snapshot.site_limits[&site].until, deadline);
        assert_eq!(snapshot.tasks[0].status, Status::Paused);
        assert!(snapshot.tasks[0].rate_limit_retry_used);
        queue.action(&ids[0], "resume").unwrap();
        move_deadline(&queue, &site, now_seconds() + 2, 3);
        queue.set_paused(false).unwrap();
        let snapshot = wait(&queue, |snapshot| {
            snapshot.tasks[0].status == Status::Downloading
        })
        .await;
        assert_eq!(
            snapshot.tasks[1].status,
            Status::Waiting,
            "only one recovery attempt may start"
        );
        let snapshot = wait(&queue, |snapshot| {
            snapshot
                .tasks
                .iter()
                .all(|task| task.status == Status::Done)
        })
        .await;
        assert!(snapshot.site_limits.is_empty());
        assert_eq!(snapshot.tasks[0].id, ids[0]);
        assert!(queue.output_path(&ids[0]).unwrap().is_file());

        let inspected = tools
            .analyze(vec![url("site-limit-always")], &settings.connection)
            .await
            .unwrap();
        let repeated = &inspected.items[0];
        queue
            .enqueue(vec![repeated.clone()], options(Mode::Video))
            .unwrap();
        let snapshot = wait(&queue, |snapshot| {
            let last = snapshot.tasks.last().unwrap();
            last.status == Status::Waiting && last.rate_limit_retry_used
        })
        .await;
        assert!(snapshot.site_limits[&site].until > now_seconds());
        let retry_started_at = now_seconds();
        move_deadline(&queue, &site, retry_started_at, 3);
        queue.kick();
        let snapshot = wait(&queue, |snapshot| {
            snapshot.tasks.last().unwrap().status == Status::Failed
        })
        .await;
        let failed = snapshot.tasks.last().unwrap();
        assert!(failed.error.as_ref().unwrap().contains("HTTP 429"));
        assert!(can_retry_site_limit(failed));
        let failed_id = failed.id.clone();
        let staging = failed.staging_folder.clone();
        let second_wait = snapshot.site_limits[&site].until;
        assert!((retry_started_at + 240..=now_seconds() + 240).contains(&second_wait));
        queue.action(&failed_id, "retry_site_once").unwrap();
        let scheduled = queue.snapshot();
        let task = scheduled.tasks.last().unwrap();
        assert_eq!(task.status, Status::Waiting);
        assert!(task.rate_limit_retry_used);
        assert_eq!(task.staging_folder, staging);
        assert_eq!(scheduled.site_limits[&site].until, second_wait);
        assert!(queue.action(&failed_id, "retry_site_once").is_err());
        queue.set_paused(true).unwrap();
        drop(queue);

        let queue = Queue::open(&database, settings.clone(), tools.clone()).unwrap();
        let reopened = queue.snapshot();
        assert_eq!(reopened.tasks.last().unwrap().status, Status::Waiting);
        assert!(reopened.tasks.last().unwrap().rate_limit_retry_used);
        assert_eq!(reopened.site_limits[&site].until, second_wait);
        move_deadline(&queue, &site, now_seconds(), 3);
        queue.set_paused(false).unwrap();
        let failed_again = wait(&queue, |snapshot| {
            snapshot.tasks.last().unwrap().status == Status::Failed
        })
        .await;
        let next_wait = failed_again.site_limits[&site].until;
        assert!(next_wait > second_wait);
        assert!(can_retry_site_limit(failed_again.tasks.last().unwrap()));

        queue.action(&failed_id, "retry").unwrap();
        let snapshot = queue.snapshot();
        assert_eq!(snapshot.tasks.last().unwrap().status, Status::Waiting);
        assert!(!snapshot.tasks.last().unwrap().rate_limit_retry_used);
        assert_eq!(snapshot.site_limits[&site].until, next_wait);
        queue.action(&failed_id, "remove").unwrap();
        drop(queue);

        let queue = Queue::open(&temp.path().join("disabled.sqlite3"), settings, tools).unwrap();
        let mut no_retry = options(Mode::Video);
        no_retry.transfer.retries = Some(0);
        queue.enqueue(vec![repeated.clone()], no_retry).unwrap();
        let snapshot = wait(&queue, |snapshot| {
            snapshot.tasks[0].status == Status::Failed
        })
        .await;
        assert!(!snapshot.tasks[0].rate_limit_retry_used);
        assert!(snapshot.site_limits[&site].until > now_seconds());
    });
}

fn move_deadline(queue: &Queue, site: &str, until: u64, concurrency: usize) {
    let mut runtime = queue.state.lock().unwrap();
    let mut snapshot = runtime.snapshot.clone();
    snapshot.site_limits.get_mut(site).unwrap().until = until;
    snapshot.settings.concurrency = concurrency;
    runtime.commit(snapshot).unwrap();
}

async fn wait(queue: &Queue, predicate: impl Fn(&Snapshot) -> bool) -> Snapshot {
    tokio::time::timeout(Duration::from_secs(18), async {
        loop {
            let snapshot = queue.snapshot();
            if predicate(&snapshot) {
                return snapshot;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .unwrap_or_else(|_| {
        panic!(
            "queue did not reach expected state: {:?}",
            queue
                .snapshot()
                .tasks
                .iter()
                .map(|task| (task.item.title.as_str(), task.status, task.error.as_deref()))
                .collect::<Vec<_>>()
        )
    })
}
