use super::{
    complete_subscription_items, effective_recipe, equivalent_task, index_task_outputs, new_task,
    now_seconds, output_directories, probe_http_status, refresh_waiting_live, site_limits,
    subscription_live, task_destination, LiveDisposition, MediaItem, Mode, NewSubscription, Queue,
    Settings, SiteProbeResult, SiteRequestError, Subscription, SubscriptionOrigin,
    SubscriptionScan, SubscriptionScanEnd, Task,
};
use crate::subscriptions::{RuleDecision, SubscriptionRules};
use chrono::NaiveDate;
use serde::{Deserialize, Serialize};
use std::{collections::HashSet, path::Path};

#[derive(Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub(crate) enum PreviewRequest {
    Draft {
        input: Box<NewSubscription>,
    },
    Saved {
        id: String,
        #[serde(default)]
        force_full: bool,
        changes: Option<Box<RuleChanges>>,
    },
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct RuleChanges {
    rules: SubscriptionRules,
    recheck_existing: bool,
}

#[derive(Clone, Copy, Deserialize, Serialize, PartialEq, Eq, Debug)]
#[serde(rename_all = "camelCase")]
pub(super) enum Action {
    Download,
    Reuse,
    Known,
    Baseline,
    WaitLive,
    WaitPublication,
    WaitEngagement,
    SkipLive,
    SkipRules,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct DecisionRow {
    title: String,
    author: Option<String>,
    duration: Option<f64>,
    published_on: Option<String>,
    view_count: Option<u64>,
    like_count: Option<u64>,
    comment_count: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    orientation: Option<crate::model::video_picture::Orientation>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    source_short_edge: Option<u32>,
    action: Action,
    #[serde(skip_serializing_if = "Option::is_none")]
    reason: Option<String>,
}

impl DecisionRow {
    fn new(media: &MediaItem, action: Action) -> Self {
        Self {
            title: media.title.clone(),
            author: media.author.clone(),
            duration: media.duration,
            published_on: media.published_on.clone(),
            view_count: media.view_count,
            like_count: media.like_count,
            comment_count: media.comment_count,
            orientation: media.video_orientation(),
            source_short_edge: media.source_short_edge(),
            action,
            reason: None,
        }
    }

    fn explained(media: &MediaItem, action: Action, reason: String) -> Self {
        Self {
            reason: Some(reason),
            ..Self::new(media, action)
        }
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Preview {
    name: String,
    scanned: usize,
    end: SubscriptionScanEnd,
    baseline: bool,
    rows: Vec<DecisionRow>,
    warnings: Vec<String>,
}

impl Queue {
    pub(crate) async fn preview_subscription(
        &self,
        request: PreviewRequest,
    ) -> Result<Preview, SiteRequestError> {
        let (mut item, force_full, site, permit) = {
            let mut runtime = self.state.lock().expect("queue lock");
            let (item, force_full, reservation) = match request {
                PreviewRequest::Draft { input } => {
                    let item = Subscription::new(*input)?;
                    runtime
                        .snapshot
                        .settings
                        .connection
                        .validate_download_speed(&item.options.transfer)?;
                    if runtime
                        .snapshot
                        .subscriptions
                        .iter()
                        .any(|existing| existing.url == item.url)
                    {
                        return Err("这个来源已经在订阅列表中，请从该订阅打开预览。"
                            .to_owned()
                            .into());
                    }
                    (item, false, None)
                }
                PreviewRequest::Saved {
                    id,
                    force_full,
                    changes,
                } => {
                    if runtime.checking_subscriptions.contains(&id) {
                        return Err("此来源正在检查，请稍后再次预览。".to_owned().into());
                    }
                    let mut item = runtime
                        .snapshot
                        .subscriptions
                        .iter()
                        .find(|item| item.id == id)
                        .cloned()
                        .ok_or("找不到这个订阅".to_owned())?;
                    if let Some(changes) = changes {
                        changes.rules.validate()?;
                        item.replace_rules(changes.rules, changes.recheck_existing);
                    }
                    (item, force_full, Some(id))
                }
            };
            let site = site_limits::site_for_url(&item.url).ok_or("订阅来源链接无效".to_owned())?;
            let permit = self
                .reserve_site_probe(&mut runtime, site.clone(), reservation)
                .map_err(|wait| SiteRequestError {
                    message: wait.message.into(),
                    rate_limited_until: wait.until,
                })?;
            (item, force_full, site, permit)
        };
        let today = chrono::Utc::now().date_naive();
        let result = self
            .scan_subscription_source(&item, force_full, today, &site)
            .await;
        let until = permit.complete(outcome(&result))?;
        let scan = result.map_err(|message| SiteRequestError {
            message,
            rate_limited_until: until,
        })?;
        let mut snapshot = self.snapshot();
        validate_scan(&item, &snapshot.settings, &scan)?;
        let baseline = !should_download(&item);
        let mut rows = Vec::new();
        let scanned = scan.scanned;
        let end = scan.end;
        let mut warnings = scan.analysis.warnings.clone();
        apply_scan(
            &mut item,
            &mut snapshot.tasks,
            &snapshot.settings,
            scan,
            now_seconds(),
            today,
            |decision| rows.push(decision),
        )?;
        if warnings.is_empty() {
            warnings.extend(item.error);
        }
        Ok(Preview {
            name: item.name,
            scanned,
            end,
            baseline,
            rows,
            warnings,
        })
    }

    pub(super) async fn scan_subscription_source(
        &self,
        item: &Subscription,
        force_full: bool,
        today: NaiveDate,
        site: &str,
    ) -> Result<SubscriptionScan, String> {
        item.destination.check_availability()?;
        let stop_after_known = if force_full {
            None
        } else {
            item.stop_after_known(now_seconds())
        };
        let known = item.checked_keys().collect::<HashSet<_>>();
        let connection = self.settings().connection;
        let tools = self.tools.refreshed();
        let rules = scan_rules(item);
        let mut scan = tools
            .scan_subscription(
                &item.url,
                item.rules.scan_limit,
                stop_after_known.map(|count| (count, &known)),
                &connection,
            )
            .await?;
        if should_download(item) || !item.waiting_live.is_empty() {
            let matcher = rules.matcher(today);
            scan.analysis = complete_subscription_items(
                &tools,
                scan.analysis,
                &known,
                &connection,
                site,
                rules.source_subtitle_filter.as_ref(),
                |media| {
                    let disposition = item.rules.live_policy.disposition(media, &item.options);
                    (disposition == LiveDisposition::Ready && matcher.needs_metadata(media))
                        || (item.options.mode == Mode::Chat
                            && disposition != LiveDisposition::Wait
                            && crate::replay_chat::is_youtube(media)
                            && media.replay_chat.is_none())
                },
            )
            .await?;
            if scan.analysis.items.len() < scan.scanned {
                scan.end = SubscriptionScanEnd::Incomplete;
            }
        }
        refresh_waiting_live(
            &tools,
            &mut scan,
            item.waiting_live.clone(),
            &known,
            &connection,
            site,
            rules.source_subtitle_filter.as_ref(),
        )
        .await?;
        Ok(scan)
    }
}

pub(super) fn outcome(result: &Result<SubscriptionScan, String>) -> SiteProbeResult {
    match result {
        Err(message) if probe_http_status(message) == Some(429) => SiteProbeResult::Limited,
        Ok(scan) if scan.end != SubscriptionScanEnd::Incomplete => SiteProbeResult::Accepted,
        _ => SiteProbeResult::Inconclusive,
    }
}

fn should_download(item: &Subscription) -> bool {
    item.initialized || item.download_existing
}

pub(super) fn validate_scan(
    item: &Subscription,
    settings: &Settings,
    scan: &SubscriptionScan,
) -> Result<(), String> {
    item.destination.check_availability()?;
    if (should_download(item) || !item.waiting_live.is_empty()) && !scan.analysis.items.is_empty() {
        settings
            .connection
            .validate_download_speed(&item.options.transfer)?;
    }
    Ok(())
}

fn scan_rules(item: &Subscription) -> SubscriptionRules {
    let mut rules = item.rules.clone();
    rules.metadata.skip_restricted |= item.options.selection.metadata.skip_restricted;
    rules.min_source_resolution = rules
        .min_source_resolution
        .max(item.options.selection.min_source_resolution);
    if rules.source_subtitle_filter.is_none() {
        rules.source_subtitle_filter = item.options.selection.source_subtitle_filter.clone();
    }
    rules
}

pub(super) fn apply_scan(
    item: &mut Subscription,
    tasks: &mut Vec<Task>,
    settings: &Settings,
    scan: SubscriptionScan,
    checked_at: u64,
    today: NaiveDate,
    mut observe: impl FnMut(DecisionRow),
) -> Result<(), String> {
    let SubscriptionScan {
        analysis,
        scanned,
        end,
        refreshed_waiting,
    } = scan;
    if !refreshed_waiting.is_empty() {
        item.waiting_live
            .sort_by_key(|media| refreshed_waiting.contains(&media.identity()));
    }
    item.last_scanned = scanned;
    if analysis.items.is_empty() {
        item.error = Some(
            analysis
                .warnings
                .into_iter()
                .next()
                .unwrap_or_else(|| "这个来源没有可下载的条目".into()),
        );
        return Ok(());
    }
    item.last_scan_end = Some(end);
    let should_download = should_download(item);
    let mut known = item.checked_keys().collect::<HashSet<_>>();
    let mut reserved = output_directories(tasks);
    let filters = scan_rules(item);
    let matcher = filters.matcher(today);
    let destination_override = item.destination_override(Path::new(&settings.destination));
    let require_existing_destination = item.destination.custom_path().is_some();
    let policy = item.rules.live_policy;
    let origin = SubscriptionOrigin {
        id: item.id.clone(),
        name: item.name.clone(),
    };
    let mut existing = None;
    for mut media in analysis.items {
        let identity = media.identity();
        let key = crate::subscriptions::checked_item_key(&identity);
        if known.contains(&key) {
            observe(DecisionRow::new(&media, Action::Known));
            continue;
        }
        let waiting_index = item
            .waiting_live
            .iter()
            .position(|waiting| waiting.identity() == identity);
        if let Some(index) = waiting_index {
            if media.live_status.is_none() {
                media
                    .live_status
                    .clone_from(&item.waiting_live[index].live_status);
            }
        }
        let disposition = policy.disposition(&media, &item.options);
        let restricted = filters.metadata.restricted_availability(&media).is_some();
        if disposition == LiveDisposition::Wait && !restricted {
            observe(DecisionRow::new(&media, Action::WaitLive));
            let media = subscription_live::keep_for_recheck(media);
            if let Some(index) = waiting_index {
                item.waiting_live[index] = media;
            } else {
                item.waiting_live.push(media);
            }
            continue;
        }
        let download = should_download || waiting_index.is_some();
        if !restricted && disposition == LiveDisposition::Ready && matcher.awaits_publication(&media) {
            known.insert(key);
            item.last_filtered += usize::from(download);
            observe(DecisionRow::explained(
                &media,
                Action::WaitPublication,
                "发布日期在本次检查日期之后".into(),
            ));
            continue;
        }
        if let Some(index) = waiting_index {
            item.waiting_live.remove(index);
        }
        let rules = if download && (restricted || disposition == LiveDisposition::Ready) {
            matcher.evaluate(&media)
        } else {
            RuleDecision::Accept
        };
        if let RuleDecision::WaitEngagement(reason) = rules {
            known.insert(key);
            item.last_below_engagement += 1;
            observe(DecisionRow::explained(
                &media,
                Action::WaitEngagement,
                reason,
            ));
            continue;
        }
        known.insert(key);
        item.known_urls.push(identity.clone());
        if !download {
            observe(DecisionRow::new(&media, Action::Baseline));
            continue;
        }
        if disposition == LiveDisposition::Exclude {
            item.last_filtered += 1;
            observe(DecisionRow::new(&media, Action::SkipLive));
            continue;
        }
        if let RuleDecision::Exclude(reason) = rules {
            item.last_filtered += 1;
            observe(DecisionRow::explained(&media, Action::SkipRules, reason));
            continue;
        }
        let destination = destination_override
            .clone()
            .unwrap_or_else(|| task_destination(&media, settings));
        let mut download_options = policy.download_options(&item.options, &media);
        download_options.selection.metadata.skip_restricted = filters.metadata.skip_restricted;
        download_options.selection.min_source_resolution = filters.min_source_resolution;
        download_options.selection.source_subtitle_filter = filters.source_subtitle_filter.clone();
        let recipe = effective_recipe(&download_options, &media)?;
        let index = existing.get_or_insert_with(|| index_task_outputs(tasks));
        let candidates = index.get(&identity).map(Vec::as_slice).unwrap_or_default();
        if let Some(index) = equivalent_task(tasks, candidates, &media, &destination, &recipe) {
            let task = &mut tasks[index];
            if !task.belongs_to_subscription(&origin.id) {
                task.subscription_origins.push(origin.clone());
            }
            item.last_reused += 1;
            observe(DecisionRow::new(&media, Action::Reuse));
            continue;
        }
        media.source_description = None;
        let mut task = new_task(media, download_options, destination, &mut reserved)?;
        task.require_existing_destination = require_existing_destination;
        task.subscription_origins.push(origin.clone());
        observe(DecisionRow::new(&task.item, Action::Download));
        tasks.push(task);
        item.last_added += 1;
    }
    let excess_waiting = item
        .waiting_live
        .len()
        .saturating_sub(subscription_live::MAX_WAITING);
    if excess_waiting > 0 {
        item.waiting_live.drain(..excess_waiting);
    }
    if end.completed_range() {
        item.last_full_scan_at = Some(checked_at);
        item.initialized = true;
    }
    let excess = item
        .known_urls
        .len()
        .saturating_sub(crate::subscriptions::MAX_CHECKED_ITEMS);
    if excess > 0 {
        item.known_urls.drain(..excess);
    }
    item.error = analysis.warnings.into_iter().next();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{engine::Tools, smoke::options, subscriptions::SubscriptionRules};
    use std::path::PathBuf;

    #[test]
    fn access_filter_skips_known_restricted_sources_before_waiting_for_live() {
        use crate::model::{Analysis, MediaAvailability};
        let root = tempfile::tempdir().unwrap();
        let settings = crate::queue::tests::paused_queue(root.path()).settings();
        let mut member = crate::queue::tests::media(1);
        member.availability = Some(MediaAvailability::SubscriberOnly);
        member.live_status = Some("is_live".into());
        let mut available = crate::queue::tests::media(2);
        available.availability = Some(MediaAvailability::Unlisted);
        let unknown = crate::queue::tests::media(3);

        for inherit in [false, true] {
            let mut options = options(Mode::Video);
            options.selection.metadata.skip_restricted = inherit;
            let mut rules = SubscriptionRules::default();
            rules.metadata.skip_restricted = !inherit;
            let mut subscription = Subscription::new(NewSubscription {
                name: "剪辑来源".into(),
                url: "https://example.com/channel".into(),
                interval_minutes: 30,
                download_existing: true,
                options,
                rules,
                destination: Default::default(),
            })
            .unwrap();
            let scan = SubscriptionScan::new(
                Analysis {
                    items: vec![member.clone(), available.clone(), unknown.clone()],
                    warnings: Vec::new(),
                },
                SubscriptionScanEnd::SourceEnd,
            );
            let mut rows = Vec::new();
            let mut tasks = Vec::new();
            let now = now_seconds();
            apply_scan(
                &mut subscription,
                &mut tasks,
                &settings,
                scan,
                now,
                chrono::Utc::now().date_naive(),
                |row| rows.push(row),
            )
            .unwrap();
            let rows = serde_json::to_value(rows).unwrap();
            assert_eq!(rows[0]["action"], "skipRules");
            assert_eq!(rows[0]["reason"], "来源标注「仅订阅者」");
            assert!(subscription.waiting_live.is_empty());
            assert_eq!(tasks.len(), 2);
            assert!(tasks
                .iter()
                .all(|task| task.options.selection.metadata.skip_restricted));
        }
    }

    #[test]
    #[ignore = "requires bundled yt-dlp and the local media fixture"]
    fn preview_matches_the_real_subscription_scan_without_advancing_it() {
        tauri::async_runtime::block_on(async {
            let root = tempfile::tempdir().unwrap();
            let resources = PathBuf::from(std::env::var_os("QD_TEST_RESOURCES").unwrap());
            let tools = Tools::discover(&resources, root.path().join("cache"));
            let base = std::env::var("QD_TEST_BASE_URL").unwrap();
            let settings = Settings {
                destination: root.path().join("downloads").to_string_lossy().into_owned(),
                concurrency: 1,
                folder_by: Default::default(),
                transcription: Default::default(),
                connection: Default::default(),
            };
            let database = root.path().join("subscriptions.sqlite3");
            let queue = Queue::open(&database, settings.clone(), tools.clone()).unwrap();
            queue.set_paused(true).unwrap();
            let input = |download_existing| NewSubscription {
                name: "试听播客".into(),
                url: format!("{base}/subscription.xml"),
                interval_minutes: 60,
                download_existing,
                options: options(Mode::Video),
                destination: Default::default(),
                rules: SubscriptionRules {
                    scan_limit: 125,
                    stop_after_known: Some(1),
                    include_titles: "访谈".into(),
                    exclude_titles: "预告".into(),
                    description_contains: Some(" [a&b] '课程' + ".into()),
                    description_excludes: Some("预告".into()),
                    min_duration: Some(10),
                    published_after: Some("2024-01-01".into()),
                    published_before: Some("2024-12-31".into()),
                    ..Default::default()
                },
            };
            let before = serde_json::to_value(queue.snapshot()).unwrap();
            let baseline = queue
                .preview_subscription(PreviewRequest::Draft {
                    input: Box::new(input(false)),
                })
                .await
                .unwrap();
            assert!(baseline.baseline);
            assert_eq!(baseline.rows.len(), 125);
            assert!(baseline
                .rows
                .iter()
                .all(|item| item.action == Action::Baseline));
            assert_eq!(serde_json::to_value(queue.snapshot()).unwrap(), before);
            let mut description_only = input(true);
            description_only.rules.exclude_titles.clear();
            description_only.rules.min_duration = None;
            description_only.rules.published_after = None;
            description_only.rules.published_before = None;
            let description_preview = queue
                .preview_subscription(PreviewRequest::Draft {
                    input: Box::new(description_only),
                })
                .await
                .unwrap();
            for (title, reason) in [
                ("访谈 未注明日期", "简介含有排除词「预告」"),
                ("访谈 短片", "来源未提供筛选所需的简介"),
            ] {
                let row = description_preview.rows.iter().find(|row| row.title == title).unwrap();
                assert_eq!(row.action, Action::SkipRules);
                assert_eq!(row.reason.as_deref(), Some(reason));
            }
            assert_eq!(serde_json::to_value(queue.snapshot()).unwrap(), before);
            let id = queue.add_subscription(input(true)).unwrap();
            let saved = serde_json::to_value(queue.snapshot()).unwrap();
            let request = |force_full| PreviewRequest::Saved {
                id: id.clone(),
                force_full,
                changes: None,
            };
            let upcoming = queue.preview_subscription(request(false)).await.unwrap();
            assert_eq!(upcoming.scanned, 125);
            assert!(!upcoming.baseline);
            assert_eq!(
                upcoming
                    .rows
                    .iter()
                    .filter(|item| item.action == Action::Download)
                    .map(|item| item.title.as_str())
                    .collect::<Vec<_>>(),
                ["访谈 正片"]
            );
            assert_eq!(
                upcoming
                    .rows
                    .iter()
                    .filter(|item| item.action == Action::SkipRules)
                    .count(),
                124
            );
            for (title, expected) in [
                ("访谈 预告", "标题含有排除词「预告」"),
                ("访谈 较早", "发布日期早于 2024-01-01"),
                ("访谈 短片", "时长少于 10 秒"),
            ] {
                let row = upcoming.rows.iter().find(|row| row.title == title).unwrap();
                assert_eq!(row.reason.as_deref(), Some(expected), "{title}");
            }
            assert_eq!(serde_json::to_value(queue.snapshot()).unwrap(), saved);
            assert!(queue.subscription_runs(&id).unwrap().is_empty());
            drop(queue);

            let queue = Queue::open(&database, settings.clone(), tools.clone()).unwrap();
            assert_eq!(serde_json::to_value(queue.snapshot()).unwrap(), saved);
            queue.check_subscription(id.clone()).await.unwrap();
            assert_eq!(queue.snapshot().tasks[0].item.title, "访谈 正片");
            let checked = serde_json::to_value(queue.snapshot()).unwrap();
            assert_eq!(queue.subscriptions()[0].last_added, 1);
            let quick = queue.preview_subscription(request(false)).await.unwrap();
            assert!(matches!(quick.end, SubscriptionScanEnd::KnownStreak { count } if count >= 1));
            let full = queue.preview_subscription(request(true)).await.unwrap();
            assert_eq!(full.scanned, 125);
            assert!(quick.scanned < full.scanned);
            assert!(full.rows.iter().all(|item| item.action == Action::Known));
            let mut edited = input(true).rules;
            edited.exclude_titles = "正片".into();
            edited.description_contains = None;
            let proposed = |recheck_existing| PreviewRequest::Saved {
                id: id.clone(),
                force_full: false,
                changes: Some(Box::new(RuleChanges {
                    rules: edited.clone(),
                    recheck_existing,
                })),
            };
            let kept = queue.preview_subscription(proposed(false)).await.unwrap();
            assert!(kept.rows.iter().all(|row| row.action == Action::Known));
            let proposed = queue.preview_subscription(proposed(true)).await.unwrap();
            assert_eq!(proposed.scanned, 125);
            let main = proposed
                .rows
                .iter()
                .find(|row| row.title == "访谈 正片")
                .unwrap();
            assert_eq!(main.action, Action::SkipRules);
            assert_eq!(main.reason.as_deref(), Some("标题含有排除词「正片」"));
            assert_eq!(
                proposed
                    .rows
                    .iter()
                    .filter(|row| row.action == Action::Download)
                    .map(|row| row.title.as_str())
                    .collect::<Vec<_>>(),
                ["访谈 预告"]
            );
            assert_eq!(serde_json::to_value(queue.snapshot()).unwrap(), checked);
            drop(queue);

            let queue = Queue::open(&database, settings, tools).unwrap();
            let runs = serde_json::to_value(queue.subscription_runs(&id).unwrap()).unwrap();
            let runs = runs.as_array().unwrap();
            assert_eq!(runs.len(), 1);
            let run = &runs[0];
            assert_eq!(run["scanned"], 125);
            assert_eq!(run["added"], 1);
            assert_eq!(run["batchId"], checked["tasks"][0]["batchId"]);
            assert!(run["batchId"].as_str().is_some());
            let run_id = run["id"].as_i64().unwrap();
            let decisions = queue.subscription_run_rows(&id, run_id).unwrap();
            assert_eq!(decisions.len(), 125);
            assert_eq!(
                serde_json::to_value(decisions.as_slice()).unwrap(),
                serde_json::to_value(upcoming.rows).unwrap()
            );
            assert_eq!(
                decisions
                    .iter()
                    .filter(|row| row.action == Action::Download)
                    .count(),
                1
            );
            assert!(queue
                .subscription_run_rows("another-source", run_id)
                .is_err());
            queue.update_subscription_rules(&id, edited, true).unwrap();
            queue.check_subscription(id.clone()).await.unwrap();
            let runs = serde_json::to_value(queue.subscription_runs(&id).unwrap()).unwrap();
            let run_id = runs[0]["id"].as_i64().unwrap();
            let recorded = queue.subscription_run_rows(&id, run_id).unwrap();
            assert_eq!(
                serde_json::to_value(recorded).unwrap(),
                serde_json::to_value(proposed.rows).unwrap()
            );
            queue.subscription_action(&id, "remove").unwrap();
            assert!(queue.subscription_runs(&id).unwrap().is_empty());
            let tasks = queue.snapshot().tasks;
            assert_eq!(tasks.len(), 2);
            assert_eq!(tasks[1].item.title, "访谈 预告");
        });
    }
}
