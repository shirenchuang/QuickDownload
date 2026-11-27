use crate::model::valid_iso_date;

pub(crate) fn validate(
    from: Option<&str>,
    through: Option<&str>,
    recent_days: Option<u16>,
) -> Result<(), String> {
    if let Some(days) = recent_days {
        if !(1..=3650).contains(&days) {
            return Err("最近天数须在 1 到 3650 之间。".into());
        }
        if from.is_some() || through.is_some() {
            return Err("请选择最近天数或固定发布日期范围。".into());
        }
    }
    if [from, through]
        .into_iter()
        .flatten()
        .any(|date| !valid_iso_date(date))
    {
        return Err("请填写有效的发布日期。".into());
    }
    if from
        .zip(through)
        .is_some_and(|(from, through)| from > through)
    {
        return Err("开始日期须早于或等于结束日期。".into());
    }
    Ok(())
}
