use serde::{Deserialize, Serialize};

const MAX_KIB: u64 = 1024 * 1024 * 1024;

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum SizeScope {
    #[default]
    Output,
    Source,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize)]
#[serde(default, rename_all = "camelCase")]
pub struct SizeLimits {
    pub scope: SizeScope,
    pub min_kib: Option<u64>,
    pub max_kib: Option<u64>,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum SizeDirection {
    Below,
    Above,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SizeResult {
    pub scope: SizeScope,
    pub direction: SizeDirection,
    pub bytes: u64,
    pub limit_bytes: u64,
}

impl SizeLimits {
    pub fn is_empty(&self) -> bool {
        self.min_kib.is_none() && self.max_kib.is_none()
    }

    pub fn validate(&self) -> Result<(), String> {
        if [self.min_kib, self.max_kib]
            .into_iter()
            .flatten()
            .any(|value| !(1..=MAX_KIB).contains(&value))
            || self
                .min_kib
                .zip(self.max_kib)
                .is_some_and(|(min, max)| min > max)
        {
            return Err("请输入 1 KiB 至 1 TiB 的有效大小范围，最小值不能超过最大值".into());
        }
        Ok(())
    }

    pub fn source_arguments(&self) -> impl Iterator<Item = String> {
        let scope = self.scope;
        [
            ("--min-filesize", self.min_kib),
            ("--max-filesize", self.max_kib),
        ]
        .into_iter()
        .filter(move |_| scope == SizeScope::Source)
        .filter_map(|(flag, limit)| limit.map(|limit| format!("{flag}={}", limit * 1024)))
    }

    pub fn check(&self, bytes: u64) -> Option<SizeResult> {
        let (direction, limit_bytes) = if let Some(limit) = self
            .min_kib
            .map(|limit| limit * 1024)
            .filter(|limit| bytes < *limit)
        {
            (SizeDirection::Below, limit)
        } else {
            (
                SizeDirection::Above,
                self.max_kib
                    .map(|limit| limit * 1024)
                    .filter(|limit| bytes > *limit)?,
            )
        };
        Some(SizeResult {
            scope: self.scope,
            direction,
            bytes,
            limit_bytes,
        })
    }

    pub fn source_rejection(&self, line: &str) -> Option<SizeResult> {
        if self.scope != SizeScope::Source {
            return None;
        }
        let line = line.strip_prefix("[download] File is ")?;
        let (details, direction, sign) =
            if let Some(details) = line.strip_prefix("larger than max-filesize (") {
                (details, SizeDirection::Above, '>')
            } else {
                (
                    line.strip_prefix("smaller than min-filesize (")?,
                    SizeDirection::Below,
                    '<',
                )
            };
        let details = details.strip_suffix(" bytes). Aborting.")?;
        let (remote, limit) = details.split_once(sign)?;
        let bytes = remote.trim().strip_suffix(" bytes")?.parse::<u64>().ok()?;
        let expected = limit.trim().parse::<u64>().ok()?;
        self.check(bytes)
            .filter(|result| result.direction == direction && result.limit_bytes == expected)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn checks_inclusive_boundaries_and_real_http_rejection_shape() {
        let limits = SizeLimits {
            scope: SizeScope::Source,
            min_kib: Some(1),
            max_kib: Some(2),
        };
        assert!(limits.validate().is_ok());
        assert_eq!(
            limits.source_arguments().collect::<Vec<_>>(),
            ["--min-filesize=1024", "--max-filesize=2048"]
        );
        assert!(limits.check(1024).is_none());
        assert!(limits.check(2048).is_none());
        assert_eq!(limits.source_rejection("[download] File is larger than max-filesize (2049 bytes > 2048 bytes). Aborting.").unwrap().direction, SizeDirection::Above);
        assert_eq!(limits.source_rejection("[download] File is smaller than min-filesize (1023 bytes < 1024 bytes). Aborting.").unwrap().direction, SizeDirection::Below);
        assert!(limits
            .source_rejection(
                "[download] File is larger than max-filesize (2049 bytes > 1024 bytes). Aborting."
            )
            .is_none());
    }
}
