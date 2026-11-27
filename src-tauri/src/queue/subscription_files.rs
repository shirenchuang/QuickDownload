use super::{Queue, Snapshot};
use crate::{
    model::DownloadOptions,
    subscriptions::{Subscription, SubscriptionRules, MAX_SUBSCRIPTIONS},
};
use serde::Serialize;
use std::collections::HashSet;

#[derive(Serialize)]
pub(crate) struct SubscriptionFilePreview {
    rows: Vec<SubscriptionFileRow>,
    remaining: usize,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct SubscriptionFileRow {
    name: String,
    url: String,
    interval_minutes: u32,
    options: DownloadOptions,
    rules: SubscriptionRules,
    checked_count: usize,
    initialized: bool,
    duplicate: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    reason: Option<String>,
}

#[derive(Serialize)]
pub(crate) struct SubscriptionFileResult {
    added: usize,
    skipped: usize,
}

fn import_checks(
    snapshot: &Snapshot,
    subscriptions: &[Subscription],
) -> Vec<(bool, Option<String>)> {
    let mut urls = snapshot
        .subscriptions
        .iter()
        .map(|item| item.url.as_str())
        .collect::<HashSet<_>>();
    subscriptions
        .iter()
        .map(|item| {
            let reason = snapshot
                .settings
                .connection
                .validate_download_speed(&item.options.transfer)
                .err();
            // An unavailable entry must not hide a later usable recipe for the same source.
            let duplicate = reason.is_none() && !urls.insert(item.url.as_str());
            (duplicate, reason)
        })
        .collect()
}

impl Queue {
    pub(crate) fn preview_subscription_file(
        &self,
        subscriptions: &[Subscription],
    ) -> SubscriptionFilePreview {
        let runtime = self.state.lock().expect("queue lock");
        let snapshot = &runtime.snapshot;
        let rows = subscriptions
            .iter()
            .zip(import_checks(snapshot, subscriptions))
            .map(|(item, (duplicate, reason))| SubscriptionFileRow {
                name: item.name.clone(),
                url: item.url.clone(),
                interval_minutes: item.interval_minutes,
                options: item.options.clone(),
                rules: item.rules.clone(),
                initialized: item.initialized,
                checked_count: item.known_urls.len(),
                duplicate,
                reason,
            })
            .collect();
        SubscriptionFilePreview {
            rows,
            remaining: MAX_SUBSCRIPTIONS.saturating_sub(snapshot.subscriptions.len()),
        }
    }

    pub(crate) fn add_subscription_file(
        &self,
        subscriptions: Vec<Subscription>,
    ) -> Result<SubscriptionFileResult, String> {
        let mut runtime = self.state.lock().expect("queue lock");
        let checks = import_checks(&runtime.snapshot, &subscriptions);
        let remaining = MAX_SUBSCRIPTIONS.saturating_sub(runtime.snapshot.subscriptions.len());
        let count = subscriptions.len();
        let additions: Vec<_> = subscriptions
            .into_iter()
            .zip(checks)
            .filter_map(|(item, (duplicate, reason))| {
                (!duplicate && reason.is_none()).then_some(item)
            })
            .take(remaining)
            .collect();
        let added = additions.len();
        if added > 0 {
            let mut next = runtime.snapshot.clone();
            next.subscriptions.extend(additions);
            runtime.commit(next)?;
        }
        Ok(SubscriptionFileResult {
            added,
            skipped: count - added,
        })
    }
}
