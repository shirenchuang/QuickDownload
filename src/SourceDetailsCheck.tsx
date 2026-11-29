import { useState } from 'react'
import type { ReactNode } from 'react'
import { api, mediaIdentity, message } from './api'
import type { DownloadOptions, MediaItem, PlannedVideoAudio, SimulatedPlanRow } from './api'
import { trackDimensions } from './plan-media'
import { RetryTime, useRetryClock } from './RetryTime'
import { formatSize } from './size-limits'

type Lookup = { item: MediaItem } & (
  { state: 'checking' } | { state: 'ready'; row: SimulatedPlanRow } | { state: 'failed'; error: string }
)

export function SourceDetailsCheck({ item, options, disabled, soundNote }: {
  item: MediaItem
  options: DownloadOptions
  disabled: boolean
  soundNote?: (states?: PlannedVideoAudio[]) => ReactNode
}) {
  const [lookup, setLookup] = useState<Lookup>()
  const current = lookup?.item === item ? lookup : undefined
  const row = current?.state === 'ready' ? current.row : undefined
  const warning = row?.warning ?? (row?.filtered ? '所选作品未通过下载筛选。' : undefined)
  const checking = current?.state === 'checking'
  const until = row?.rateLimitedUntil
  const now = useRetryClock([until])
  const waiting = until !== undefined && until > now
  const details = row && !row.filtered && !waiting ? row : undefined
  const dimensions = new Set(details?.tracks?.flatMap(track => {
    const size = track.kind === 'video' || track.kind === 'muxed' ? trackDimensions(track) : undefined
    return size ? [size] : []
  }))
  const purpose = soundNote ? '画质和大小' : '大小'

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

  return <>
    {soundNote?.(details?.videoAudio)}
    <div className="output-note">
      <button type="button" className="media-link-button" disabled={disabled || checking || waiting} onClick={() => void check()}>
        {checking ? '正在核对…' : (current ? '重新核对' : '核对') + purpose}
      </button>
      {soundNote && dimensions.size > 0 && <span role="status">源画面 {[...dimensions].join(' / ')}</span>}
      {details && <span role="status">{details.sourceBytes !== null
        ? <>{details.sourceSizeIncomplete ? '已知轨道' : '源媒体'} {details.approximate ? '约 ' : ''}{formatSize(details.sourceBytes)}
          {details.sourceSizeIncomplete && '，其余大小未知'}</>
        : '源媒体大小未知'}</span>}
      {warning && <span role="status">{warning}</span>}
      {waiting && <span role="status"><RetryTime until={until} /></span>}
      {current?.state === 'failed' && <span role="alert">{current.error}</span>}
    </div>
  </>
}
