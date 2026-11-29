import { useEffect, useRef, useState } from 'react'
import type { ReactNode } from 'react'
import { api, mediaIdentity, message } from './api'
import type { DownloadOptions, MediaItem, PlannedVideoAudio, QualityBasis, SimulatedPlanRow } from './api'
import { audioChannelLabel } from './audio-preference'
import { planFormatCheckLabels, trackDimensions, videoAudioSummary } from './plan-media'
import { RetryTime, useRetryClock } from './RetryTime'
import { formatSize } from './size-limits'
import { Icon, qualityLabel } from './ui'

type QualityChoice = Pick<DownloadOptions, 'quality' | 'qualityBasis'>
export type LabeledQualityChoice = QualityChoice & { value: string; label: string }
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

function sourceSound(row?: SimulatedPlanRow) {
  const counts = new Set(row?.tracks?.flatMap(track => track.audioChannels ? [track.audioChannels] : []))
  return counts.size ? '源声音 ' + [...counts].map(audioChannelLabel).join(' / ') : undefined
}

function confirmedRow(row: SimulatedPlanRow) {
  return !row.filtered && row.rateLimitedUntil === undefined
}

function hasDetails(row: SimulatedPlanRow) {
  return confirmedRow(row) && (row.sourceBytes !== null || row.formatIds.length > 0 ||
    Boolean(row.videoAudio?.length || row.tracks?.length))
}

function lookupWarning(lookup?: Lookup) {
  if (lookup?.state === 'failed') return lookup.error
  if (lookup?.state === 'ready') return lookup.row.warning ??
    (lookup.row.filtered ? '所选作品未通过下载筛选。' : undefined)
}

function choiceKey({ quality, qualityBasis }: QualityChoice) {
  return quality === null ? 'best' : `${qualityBasis ?? 'height'}:${quality}`
}

export function SourceDetailsCheck({ item, options, disabled, soundNote, onQuality, qualityChoices }: {
  item: MediaItem
  options: DownloadOptions
  disabled: boolean
  soundNote?: (states?: PlannedVideoAudio[]) => ReactNode
  onQuality?: (quality: number | null, basis?: QualityBasis) => void
  qualityChoices?: readonly LabeledQualityChoice[]
}) {
  const [lookups, setLookups] = useState<ReadonlyMap<string, Lookup>>(new Map())
  const [comparisonChoice, setComparisonChoice] = useState('')
  const [comparing, setComparing] = useState(false)
  const comparisonRequest = useRef<AbortController | null>(null)
  useEffect(() => () => comparisonRequest.current?.abort(), [item, disabled])
  const key = choiceKey(options)
  const entries = new Map([...lookups].filter(([, lookup]) => lookup.item === item))
  const current = entries.get(key)
  const row = current?.state === 'ready' ? current.row : undefined
  const warning = lookupWarning(current)
  const checking = current?.state === 'checking'
  const until = Math.max(0, ...[...entries.values()].map(lookup =>
    lookup.state === 'ready' ? lookup.row.rateLimitedUntil ?? 0 : 0))
  const now = useRetryClock([until])
  const waiting = until > now
  const details = row && confirmedRow(row) ? row : undefined
  const picture = sourcePicture(details)
  const audio = sourceSound(details)
  const comparisons = [...entries].flatMap(([entryKey, lookup]) => lookup.state === 'ready' && hasDetails(lookup.row)
    ? [{ key: entryKey, choice: lookup.choice, row: lookup.row }] : [])
  const alternatives = qualityChoices?.filter(choice => choiceKey(choice) !== key) ?? []
  const alternative = alternatives.find(choice => choiceKey(choice) === comparisonChoice)
  const pending = alternative ? [options, alternative].filter(choice => {
    const lookup = entries.get(choiceKey(choice))
    return lookup?.state !== 'ready' || !hasDetails(lookup.row)
  }) : []
  const checkingAny = [...entries.values()].some(lookup => lookup.state === 'checking')
  const alternateWarning = alternative && lookupWarning(entries.get(choiceKey(alternative)))
  const purpose = soundNote ? '画质和大小' : '大小'

  async function check({ quality, qualityBasis }: QualityChoice) {
    const choice = { quality, qualityBasis }
    const key = choiceKey(choice)
    const request: Lookup = { item, choice, state: 'checking' }
    setLookups(previous => new Map(previous).set(key, request))
    const complete = (next: Lookup) => setLookups(previous =>
      previous.get(key) === request ? new Map(previous).set(key, next) : previous)
    try {
      const result = await api.simulateDownloadPlan([item], { ...options, ...choice })
      const row = result.rows.find(row => row.key === mediaIdentity(item))
      complete(row ? { item, choice, state: 'ready', row } :
        { item, choice, state: 'failed', error: '当前来源未返回核对结果，请重试。' })
      return row
    } catch (failure) {
      complete({ item, choice, state: 'failed', error: message(failure) })
    }
  }

  async function compare() {
    if (disabled || checkingAny || waiting || comparisonRequest.current || !pending.length) return
    const request = new AbortController()
    comparisonRequest.current = request
    setComparing(true)
    try {
      for (const choice of pending) {
        if (request.signal.aborted) break
        const result = await check(choice)
        if (!result || result.rateLimitedUntil !== undefined) break
      }
    } finally {
      comparisonRequest.current = null
      setComparing(false)
    }
  }

  return <>
    {soundNote?.(details?.videoAudio)}
    <div className="output-note">
      <button type="button" className="media-link-button" disabled={disabled || checking || comparing || waiting} onClick={() => void check(options)}>
        {checking ? '正在核对…' : (current ? '重新核对' : '核对') + purpose}
      </button>
      {soundNote && picture && <span role="status">{picture}</span>}
      {audio && <span role="status">{audio}</span>}
      {details && <span role="status">{sourceSize(details)}</span>}
      {details?.formatCheck && <span role="status">{planFormatCheckLabels[details.formatCheck]}</span>}
      {warning && <span role={current?.state === 'failed' ? 'alert' : 'status'}>{warning}</span>}
      {waiting && <span role="status"><RetryTime until={until} /></span>}
    </div>
    {onQuality && (alternatives.length > 0 || comparisons.length > 1) && <details className="source-quality-comparison">
      <summary>比较画质</summary>
      {alternatives.length > 0 && <div className="fields source-quality-form">
        <label>对比档位
          <select value={alternative ? comparisonChoice : ''} disabled={disabled || comparing}
            onChange={event => setComparisonChoice(event.currentTarget.value)}>
            <option value="">选择另一档画质</option>
            {alternatives.map(choice => <option key={choiceKey(choice)} value={choiceKey(choice)}>{choice.label}</option>)}
          </select>
          <Icon name="chevron" tiny />
        </label>
        <button type="button" className="secondary-button" disabled={disabled || checkingAny || comparing || waiting || !pending.length}
          onClick={() => void compare()}>{comparing ? '正在比较…' : '核对两档'}</button>
      </div>}
      {alternative && alternateWarning && <p role="status">{alternative.label} · {alternateWarning}</p>}
      {(comparisons.length > 1 || comparisons.some(entry => entry.key !== key)) && <ul aria-label="已核对的画质">
        {comparisons.map(entry => {
          const { quality, qualityBasis } = entry.choice
          const duplicate = comparisons.some(other => other.key !== entry.key && other.choice.quality === quality)
          const title = quality === null ? qualityLabel(null) :
            '最高 ' + qualityLabel(quality, qualityBasis === 'shortEdge' ? undefined : item) +
            (duplicate ? (qualityBasis === 'shortEdge' ? '（短边）' : '（画面高度）') : '')
          const description = [sourcePicture(entry.row), videoAudioSummary(entry.row.videoAudio), sourceSound(entry.row), sourceSize(entry.row),
            entry.row.formatCheck && planFormatCheckLabels[entry.row.formatCheck]]
            .filter(Boolean).join(' · ')
          return <li key={entry.key}>
            <div><strong>{title}</strong><p>{description}</p></div>
            {entry.key === key ? <span>当前选择</span> :
              <button type="button" className="media-link-button" disabled={disabled}
                aria-label={`使用 ${title}`} onClick={() => onQuality(quality, qualityBasis)}>使用</button>}
          </li>
        })}
      </ul>}
    </details>}
  </>
}
