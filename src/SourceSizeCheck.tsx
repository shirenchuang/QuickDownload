import { useState } from 'react'
import { api, mediaIdentity, message } from './api'
import type { DownloadOptions, MediaItem, SimulatedPlanRow } from './api'
import { RetryTime, useRetryClock } from './RetryTime'
import { formatSize } from './size-limits'

type Lookup = { item: MediaItem } & (
  { state: 'checking' } | { state: 'ready'; row: SimulatedPlanRow } | { state: 'failed'; error: string }
)

export function SourceSizeCheck({ item, options, disabled }: {
  item: MediaItem
  options: DownloadOptions
  disabled: boolean
}) {
  const [lookup, setLookup] = useState<Lookup>()
  const current = lookup?.item === item ? lookup : undefined
  const row = current?.state === 'ready' ? current.row : undefined
  const warning = row?.warning ?? (row?.filtered ? '所选作品未通过下载筛选。' : undefined)
  const checking = current?.state === 'checking'
  const until = row?.rateLimitedUntil
  const now = useRetryClock([until])
  const waiting = until !== undefined && until > now

  async function check() {
    if (disabled || checking || waiting) return
    const request: Lookup = { item, state: 'checking' }
    setLookup(request)
    try {
      const result = await api.simulateDownloadPlan([item], options)
      const row = result.rows.find(row => row.key === mediaIdentity(item))
      const next: Lookup = row ? { item, state: 'ready', row } :
        { item, state: 'failed', error: '当前来源未返回核对结果，请重试。' }
      setLookup(previous => previous === request ? next : previous)
    } catch (failure) {
      setLookup(previous => previous === request ? { item, state: 'failed', error: message(failure) } : previous)
    }
  }

  return <div className="output-note">
    <button type="button" className="media-link-button" disabled={disabled || checking || waiting} onClick={() => void check()}>
      {checking ? '正在核对大小…' : current ? '重新核对大小' : '核对大小'}
    </button>
    {row && !row.filtered && !waiting && <span role="status">{row.sourceBytes !== null
      ? <>{row.sourceSizeIncomplete ? '已知轨道' : '源媒体'} {row.approximate ? '约 ' : ''}{formatSize(row.sourceBytes)}
        {row.sourceSizeIncomplete && '，其余大小未知'}</>
      : '源媒体大小未知'}</span>}
    {warning && <span role="status">{warning}</span>}
    {waiting && <span role="status"><RetryTime until={until} /></span>}
    {current?.state === 'failed' && <span role="alert">{current.error}</span>}
  </div>
}
