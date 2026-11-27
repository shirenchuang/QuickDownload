import { useId } from 'react'
import './publication-dates.css'

export type PublicationDates = { dateFrom?: string; dateThrough?: string; recentDays?: number }

const maxRecentDays = 3650
const recentPresets = [7, 30, 90]

function validDate(date: string) {
  if (!/^\d{4}-\d{2}-\d{2}$/.test(date) || date.startsWith('0000')) return false
  const parsed = new Date(date + 'T00:00:00Z')
  return Number.isFinite(parsed.valueOf()) && parsed.toISOString().slice(0, 10) === date
}

export function publicationDatesError({ dateFrom, dateThrough, recentDays }: PublicationDates) {
  if (recentDays !== undefined) {
    if (!Number.isInteger(recentDays) || recentDays < 1 || recentDays > maxRecentDays) {
      return '最近天数须为 1 到 3650 的整数。'
    }
    if (dateFrom !== undefined || dateThrough !== undefined) return '请选择最近天数或固定发布日期范围。'
  }
  if ([dateFrom, dateThrough].some(date => date !== undefined && (typeof date !== 'string' || !validDate(date)))) {
    return '请填写有效的发布日期。'
  }
  if (dateFrom && dateThrough && dateFrom > dateThrough) return '开始日期须早于或等于结束日期。'
  return ''
}

export function PublicationDateFields({ value, onChange, rangeClass }: {
  value: PublicationDates
  onChange: (value: PublicationDates) => void
  rangeClass: string
}) {
  const { dateFrom, dateThrough, recentDays } = value
  const relative = recentDays !== undefined
  const modeLabel = useId()
  const hint = useId()
  return <>
    <label><span id={modeLabel}>发布日期范围</span>
      <select aria-labelledby={modeLabel} value={relative ? 'recent' : 'fixed'} onChange={event =>
        onChange(event.currentTarget.value === 'recent' ? { recentDays: 7 } : {})}>
        <option value="fixed">不限或指定日期</option>
        <option value="recent">最近几天</option>
      </select>
    </label>
    {relative ? <>
      <div className="publication-recent">
        <label>最近天数
          <input type="number" min={1} max={maxRecentDays} step={1} required aria-describedby={hint}
            value={Number.isNaN(recentDays) ? '' : recentDays}
            onChange={event => onChange({ recentDays: event.currentTarget.valueAsNumber })} />
        </label>
        <div className="publication-days" role="group" aria-label="常用发布日期范围">
          {recentPresets.map(days => <button type="button" className="secondary-button" key={days}
            aria-pressed={recentDays === days} onClick={() => onChange({ recentDays: days })}>{days} 天</button>)}
        </div>
      </div>
      <p className="field-hint" id={hint}>按 UTC 发布日期计算，包含当天。每次执行时自动更新范围。</p>
    </> : <div className={rangeClass}>
      <label>发布日期从
        <input type="date" value={dateFrom ?? ''} max={dateThrough ?? '9999-12-31'}
          onChange={event => onChange({ dateFrom: event.currentTarget.value || undefined, dateThrough })} />
      </label>
      <label>发布日期至
        <input type="date" value={dateThrough ?? ''} min={dateFrom} max="9999-12-31"
          onChange={event => onChange({ dateFrom, dateThrough: event.currentTarget.value || undefined })} />
      </label>
    </div>}
  </>
}
