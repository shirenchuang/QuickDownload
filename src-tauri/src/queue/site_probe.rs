use super::{now_seconds, site_limits, Queue, Runtime, SiteLimits};
use serde::Serialize;
use std::future::Future;

pub(crate) struct SiteProbe {
    queue: Queue,
    site: String,
    recovery_deadline: Option<u64>,
    subscription_id: Option<String>,
}

#[derive(Debug)]
pub(crate) struct SiteProbeWait {
    pub until: Option<u64>,
    pub message: &'static str,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SiteRequestError {
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rate_limited_until: Option<u64>,
}

impl From<String> for SiteRequestError {
    fn from(message: String) -> Self {
        Self {
            message,
            rate_limited_until: None,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum SiteProbeResult {
    Accepted,
    Limited,
    Inconclusive,
}

impl Runtime {
    pub(super) fn site_probe_wait(&self, site: &str, now: u64) -> Option<SiteProbeWait> {
        let limit = self.snapshot.site_limits.get(site)?;
        if limit.until > now {
            return Some(SiteProbeWait {
                until: Some(limit.until),
                message: "该站点处于 HTTP 429 限流等待中。",
            });
        }
        if self.active_probes.contains_key(site)
            || self
                .workers
                .values()
                .any(|worker| worker.site.as_deref() == Some(site))
        {
            return Some(SiteProbeWait {
                until: None,
                message: "该站点正在进行恢复检查，请稍后重试。",
            });
        }
        None
    }
}

impl Queue {
    pub(crate) async fn gate_site_request<T>(
        &self,
        url: &str,
        request: impl Future<Output = Result<T, String>>,
        warnings: impl FnOnce(&T) -> &[String],
    ) -> Result<T, SiteRequestError> {
        self.gate_site_request_with_deadline(url, request, warnings)
            .await
            .map(|(response, _)| response)
    }

    pub(crate) async fn gate_site_request_with_deadline<T>(
        &self,
        url: &str,
        request: impl Future<Output = Result<T, String>>,
        warnings: impl FnOnce(&T) -> &[String],
    ) -> Result<(T, Option<u64>), SiteRequestError> {
        let Some(site) = site_limits::site_for_url(url) else {
            return Ok((request.await?, None));
        };
        let permit = self
            .begin_site_probe(site)
            .map_err(|wait| SiteRequestError {
                message: wait.message.into(),
                rate_limited_until: wait.until,
            })?;
        let result = request.await;
        let outcome = match &result {
            Ok(response)
                if warnings(response)
                    .iter()
                    .any(|warning| crate::engine::probe_http_status(warning) == Some(429)) =>
            {
                SiteProbeResult::Limited
            }
            Ok(_) => SiteProbeResult::Accepted,
            Err(error) if crate::engine::probe_http_status(error) == Some(429) => {
                SiteProbeResult::Limited
            }
            Err(_) => SiteProbeResult::Inconclusive,
        };
        let until = permit.complete(outcome)?;
        result
            .map(|response| (response, until))
            .map_err(|message| SiteRequestError {
                message,
                rate_limited_until: until,
            })
    }

    pub(crate) fn begin_site_probe(&self, site: String) -> Result<SiteProbe, SiteProbeWait> {
        let mut runtime = self.state.lock().expect("queue lock");
        self.reserve_site_probe(&mut runtime, site, None)
    }

    pub(super) fn reserve_site_probe(
        &self,
        runtime: &mut Runtime,
        site: String,
        subscription_id: Option<String>,
    ) -> Result<SiteProbe, SiteProbeWait> {
        if let Some(wait) = runtime.site_probe_wait(&site, now_seconds()) {
            return Err(wait);
        }
        let recovery_deadline = runtime
            .snapshot
            .site_limits
            .get(&site)
            .map(|limit| limit.until);
        *runtime.active_probes.entry(site.clone()).or_default() += 1;
        if recovery_deadline.is_some() {
            runtime.revision += 1;
        }
        if let Some(id) = &subscription_id {
            runtime.checking_subscriptions.insert(id.clone());
        }
        Ok(SiteProbe {
            queue: self.clone(),
            site,
            recovery_deadline,
            subscription_id,
        })
    }
}

impl SiteProbe {
    pub(crate) fn complete(self, result: SiteProbeResult) -> Result<Option<u64>, String> {
        let mut runtime = self.queue.state.lock().expect("queue lock");
        if result == SiteProbeResult::Inconclusive
            || (result == SiteProbeResult::Accepted && self.recovery_deadline.is_none())
        {
            return Ok(None);
        }
        let mut next = runtime.snapshot.clone();
        let (changed, until) = self.apply(&mut next.site_limits, result, now_seconds());
        if changed {
            runtime.commit(next)?;
        }
        Ok(until)
    }

    pub(super) fn apply(
        &self,
        limits: &mut SiteLimits,
        result: SiteProbeResult,
        now: u64,
    ) -> (bool, Option<u64>) {
        match result {
            SiteProbeResult::Limited => (true, Some(site_limits::record(limits, &self.site, now))),
            SiteProbeResult::Accepted => (
                site_limits::recover(limits, &self.site, self.recovery_deadline),
                None,
            ),
            SiteProbeResult::Inconclusive => (false, None),
        }
    }
}

impl Drop for SiteProbe {
    fn drop(&mut self) {
        let mut runtime = self.queue.state.lock().expect("queue lock");
        if let Some(count) = runtime.active_probes.get_mut(&self.site) {
            *count -= 1;
            if *count == 0 {
                runtime.active_probes.remove(&self.site);
            }
        }
        if let Some(id) = &self.subscription_id {
            runtime.checking_subscriptions.remove(id);
        }
        let should_wake = self.recovery_deadline.is_some()
            || runtime.snapshot.site_limits.contains_key(&self.site);
        if should_wake {
            runtime.revision += 1;
        }
        drop(runtime);
        if should_wake {
            self.queue.kick();
        }
    }
}
