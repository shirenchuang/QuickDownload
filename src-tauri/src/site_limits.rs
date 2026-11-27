use crate::model::{web_url, Task};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

const INITIAL_DELAY: u64 = 120;
const MAX_DELAY: u64 = 900;
const RETENTION: u64 = 86_400;

pub(crate) type SiteLimits = BTreeMap<String, SiteLimit>;

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize)]
pub(crate) struct SiteLimit {
    pub until: u64,
    strikes: u8,
}

pub(crate) fn site_for_task(task: &Task) -> Option<String> {
    if task.batch_merge.is_some() {
        return None;
    }
    site_for_url(&task.item.url)
}

pub(crate) fn site_for_url(input: &str) -> Option<String> {
    let url = web_url(input)?;
    let host = url.host_str()?.trim_end_matches('.');
    if let Some(port) = url.port() {
        return Some(format!("{host}:{port}"));
    }
    let group = match host {
        "youtu.be" | "youtube.com" | "youtube-nocookie.com" => "youtube.com",
        host if host.ends_with(".youtube.com") || host.ends_with(".youtube-nocookie.com") => {
            "youtube.com"
        }
        "b23.tv" | "bilibili.com" | "www.bilibili.com" | "m.bilibili.com" => "bilibili.com",
        "douyin.com" | "www.douyin.com" | "v.douyin.com" => "douyin.com",
        "soundcloud.com" | "www.soundcloud.com" | "m.soundcloud.com" | "on.soundcloud.com"
        | "snd.sc" => "soundcloud.com",
        host => host,
    };
    Some(group.to_owned())
}

pub(crate) fn prune(limits: &mut SiteLimits, now: u64) {
    limits.retain(|_, limit| limit.until.saturating_add(RETENTION) > now);
}

pub(crate) fn record(limits: &mut SiteLimits, site: &str, now: u64) -> u64 {
    prune(limits, now);
    let limit = limits.entry(site.to_owned()).or_default();
    if limit.until <= now {
        limit.strikes = (limit.strikes.saturating_add(1)).min(4);
        let delay = (INITIAL_DELAY << (limit.strikes - 1)).min(MAX_DELAY);
        limit.until = now.saturating_add(delay);
    }
    limit.until
}

pub(crate) fn deadline(limits: &SiteLimits, task: &Task) -> Option<u64> {
    if limits.is_empty() {
        return None;
    }
    let site = site_for_task(task)?;
    limits.get(&site).map(|limit| limit.until)
}

pub(crate) fn url_deadline(limits: &SiteLimits, url: &str) -> Option<u64> {
    if limits.is_empty() {
        return None;
    }
    let site = site_for_url(url)?;
    limits.get(&site).map(|limit| limit.until)
}

pub(crate) fn recover(limits: &mut SiteLimits, site: &str, deadline: Option<u64>) -> bool {
    if limits
        .get(site)
        .is_some_and(|limit| Some(limit.until) == deadline)
    {
        limits.remove(site);
        return true;
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn concurrent_responses_do_not_extend_a_site_wait_and_repeated_limits_back_off() {
        let mut limits = SiteLimits::new();
        let site = "example.com";
        assert_eq!(record(&mut limits, site, 10_000), 10_120);
        assert_eq!(record(&mut limits, site, 10_020), 10_120);
        assert_eq!(record(&mut limits, site, 10_120), 10_360);
        assert_eq!(record(&mut limits, site, 10_360), 10_840);
        assert_eq!(record(&mut limits, site, 10_840), 11_740);
        assert_eq!(record(&mut limits, site, 11_740), 12_640);
        assert_eq!(record(&mut limits, "another.example", 11_740), 11_860);
        assert_eq!(
            record(&mut limits, site, 12_640 + RETENTION),
            12_640 + RETENTION + INITIAL_DELAY
        );
        assert!(!limits.contains_key("another.example"));
    }

    #[test]
    fn groups_known_site_aliases_and_keeps_other_origins_isolated() {
        for alias in [
            "https://youtube.com/watch?v=abc",
            "https://youtu.be/abc",
            "https://www.youtube-nocookie.com/embed/abc",
            "https://www.youtube.com./watch?v=abc",
        ] {
            assert_eq!(site_for_url(alias).as_deref(), Some("youtube.com"));
        }
        for (url, site) in [
            ("https://v.douyin.com/id", "douyin.com"),
            ("https://b23.tv/id", "bilibili.com"),
            ("https://www.soundcloud.com/artist/track", "soundcloud.com"),
            ("https://on.soundcloud.com/track", "soundcloud.com"),
            ("https://youtube.com.example.org", "youtube.com.example.org"),
            (
                "https://blog.example.org/path?session=private",
                "blog.example.org",
            ),
            ("https://media.example.org/path", "media.example.org"),
            ("http://127.0.0.1:1234/clip", "127.0.0.1:1234"),
            ("http://[::1]:1234/clip", "[::1]:1234"),
        ] {
            assert_eq!(site_for_url(url).as_deref(), Some(site));
        }
    }
}
