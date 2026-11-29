import { useState } from 'react'
import type { ReactNode } from 'react'
import { api, mediaIdentity, message } from './api'
import type { DownloadOptions, MediaItem, PlannedVideoAudio, QualityBasis, SimulatedPlanRow } from './api'
import { trackDimensions, videoAudioSummary } from './plan-media'
import { RetryTime, useRetryClock } from './RetryTime'
import { formatSize } from './size-limits'
import { qualityLabel } from './ui'

type QualityChoice = Pick<DownloadOptions, 'quality' | 'qualityBasis'>
type Lookup = { item: MediaItem; choice: QualityChoice } & (
  { state: 'checking' } | { state: 'ready'; row: SimulatedPlanRow } | { state: 'failed'; error: string }
)

function sourcePicture(row?: SimulatedPlanRow) {
  const dimensions = new Set(row?.tracks?.flatMap(track => {
    const size = track.kind === 'video' || track.kind === 'muxed' ? trackDimensions(track) : undefined
    return size ? [size] : []
  }))
  return dimensions.size ? '源画面 ' + [...dimensions].join(' / ') : undefined
}

function sourceSize(row: SimulatedPlanRow) {
  if (row.sourceBytes === null) return '源媒体大小未知'
  const scope = row.sourceSizeIncomplete ? '已知轨道' : '源媒体'
  const bytes = (row.approximate ? '约 ' : '') + formatSize(row.sourceBytes)
  return `${scope} ${bytes}${row.sourceSizeIncomplete ? '，其余大小未知' : ''}`
}

function confirmedRow(row: SimulatedPlanRow) {
  return !row.filtered && row.rateLimitedUntil === undefined
}

function choiceKey({ quality, qualityBasis }: QualityChoice) {
  return quality === null ? 'best' : `${qualityBasis ?? 'height'}:${quality}`
}

export function SourceDetailsCheck({ item, options, disabled, soundNote, onQuality }: {
  item: MediaItem
  options: DownloadOptions
  disabled: boolean
  soundNote?: (states?: PlannedVideoAudio[]) => ReactNode
  onQuality?: (quality: number | null, basis?: QualityBasis) => void
}) {
  const [lookups, setLookups] = useState<ReadonlyMap<string, Lookup>>(new Map())
  const key = choiceKey(options)
  const entries = [...lookups].filter(([, lookup]) => lookup.item === item)
  const current = entries.find(([entryKey]) => entryKey === key)?.[1]
  const row = current?.state === 'ready' ? current.row : undefined
  const warning = row?.warning ?? (row?.filtered ? '所选作品未通过下载筛选。' : undefined)
  const checking = current?.state === 'checking'
  const until = Math.max(0, ...entries.map(([, lookup]) =>
    lookup.state === 'ready' ? lookup.row.rateLimitedUntil ?? 0 : 0))
  const now = useRetryClock([until])
  const waiting = until > now
  const details = row && confirmedRow(row) ? row : undefined
  const picture = sourcePicture(details)
  const comparisons = entries.flatMap(([entryKey, lookup]) => lookup.state === 'ready' && confirmedRow(lookup.row) &&
    (lookup.row.sourceBytes !== null || lookup.row.formatIds.length || lookup.row.videoAudio?.length)
    ? [{ key: entryKey, choice: lookup.choice, row: lookup.row }] : [])
  const purpose = soundNote ? '画质和大小' : '大小'

  async function check() {
    if (disabled || checking || waiting) return
    const choice = { quality: options.quality, qualityBasis: options.qualityBasis }
    const request: Lookup = { item, choice, state: 'checking' }
    setLookups(previous => new Map(previous).set(key, request))
    const complete = (next: Lookup) => setLookups(previous =>
      previous.get(key) === request ? new Map(previous).set(key, next) : previous)
    try {
      const result = await api.simulateDownloadPlan([item], options)
      const row = result.rows.find(row => row.key === mediaIdentity(item))
      complete(row ? { item, choice, state: 'ready', row } :
        { item, choice, state: 'failed', error: '当前来源未返回核对结果，请重试。' })
    } catch (failure) {
      complete({ item, choice, state: 'failed', error: message(failure) })
    }
  }

  return <>
    {soundNote?.(details?.videoAudio)}
    <div className="output-note">
      <button type="button" className="media-link-button" disabled={disabled || checking || waiting} onClick={() => void check()}>
        {checking ? '正在核对…' : (current ? '重新核对' : '核对') + purpose}
      </button>
      {soundNote && picture && <span role="status">{picture}</span>}
      {details && <span role="status">{sourceSize(details)}</span>}
      {warning && <span role="status">{warning}</span>}
      {waiting && <span role="status"><RetryTime until={until} /></span>}
      {current?.state === 'failed' && <span role="alert">{current.error}</span>}
    </div>
    {onQuality && comparisons.length > 1 && <details className="source-quality-comparison">
      <summary>比较已核对的画质</summary>
      <ul aria-label="已核对的画质">
        {comparisons.map(entry => {
          const { quality, qualityBasis } = entry.choice
          const duplicate = comparisons.some(other => other.key !== entry.key && other.choice.quality === quality)
          const title = quality === null ? qualityLabel(null) :
            '最高 ' + qualityLabel(quality, qualityBasis === 'shortEdge' ? undefined : item) +
            (duplicate ? (qualityBasis === 'shortEdge' ? '（短边）' : '（画面高度）') : '')
          const description = [sourcePicture(entry.row), videoAudioSummary(entry.row.videoAudio), sourceSize(entry.row)]
            .filter(Boolean).join(' · ')
          return <li key={entry.key}>
            <div><strong>{title}</strong><p>{description}</p></div>
            {entry.key === key ? <span>当前选择</span> :
              <button type="button" className="media-link-button" disabled={disabled}
                aria-label={`使用 ${title}`} onClick={() => onQuality(quality, qualityBasis)}>使用</button>}
          </li>
        })}
      </ul>
    </details>}
  </>
}
