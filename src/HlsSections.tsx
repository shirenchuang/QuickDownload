import { useEffect, useRef, useState } from 'react'
import { api, message, rateLimitedUntil } from './api'
import type { HlsSection, MediaItem } from './api'
import { RetryTime, useRetryClock } from './RetryTime'
import { Icon, qualityLabel } from './ui'
import './hls-sections.css'

const maxSections = 24

export function isHlsItem(item: MediaItem) {
  if (item.formats?.some(format => format.protocol === 'm3u8' || format.protocol === 'm3u8_native')) return true
  try {
    return /\.m3u8$/i.test(new URL(item.url).pathname)
  } catch {
    return false
  }
}

export function hlsSectionLabel(indices: readonly number[] = []) {
  if (indices.length === 0) return ''
  return indices.length === 1 ? 'HLS 第 ' + (indices[0] + 1) + ' 段' : 'HLS ' + indices.length + ' 段'
}

type Props = {
  item: MediaItem
  identified?: HlsSection[]
  selected: readonly number[]
  disabled: boolean
  onIdentified: (sections: HlsSection[]) => void
  onSelection: (indices: number[]) => void
}

export function HlsSections({ item, identified, selected, disabled, onIdentified, onSelection }: Props) {
  const [expanded, setExpanded] = useState(selected.length > 0)
  const [loading, setLoading] = useState(false)
  const [error, setError] = useState('')
  const [retryAt, setRetryAt] = useState<number>()
  const now = useRetryClock([retryAt])
  const waiting = retryAt !== undefined && retryAt > now
  const request = useRef(0)
  const selectedSet = new Set(selected)
  const identifiedByIndex = new Map(identified?.map(section => [section.index, section]))
  const visible = [...new Set([...(identified?.map(section => section.index) ?? []), ...selected])].sort((a, b) => a - b)

  useEffect(() => () => { request.current++ }, [])

  async function identify() {
    if (waiting) return
    const id = ++request.current
    setError('')
    setRetryAt(undefined)
    setLoading(true)
    try {
      const next = await api.hlsSections(item)
      if (id === request.current) onIdentified(next)
    } catch (failure) {
      if (id === request.current) {
        setError(message(failure))
        setRetryAt(rateLimitedUntil(failure))
      }
    } finally {
      if (id === request.current) setLoading(false)
    }
  }

  function toggle(index: number) {
    if (selectedSet.has(index)) onSelection(selected.filter(value => value !== index))
    else if (selected.length < maxSections) onSelection([...selected, index].sort((left, right) => left - right))
  }

  return <details className="hls-sections" open={expanded} onToggle={event => setExpanded(event.currentTarget.open)}>
    <summary>
      <span>HLS 分段</span>
      <span className="hls-sections-summary">{selected.length ? '已选 ' + selected.length + ' 段' : '整条下载'}<Icon name="chevron" tiny /></span>
    </summary>
    <div className="hls-sections-body">
      <p>分段来自源播放列表。选定后用 yt-dlp 原生下载器自动选轨，每段单独保存并带 HLS 编号。</p>
      <div className="hls-sections-actions">
        <button className="secondary-button" type="button" disabled={disabled || loading || waiting} onClick={() => void identify()}>
          <Icon name="search" tiny />{loading ? '正在识别…' : identified ? '重新识别 HLS 分段' : '识别 HLS 分段'}
        </button>
        {selected.length > 0 && <button className="secondary-button" type="button" disabled={disabled}
          onClick={() => onSelection([])}>恢复整条下载</button>}
      </div>
      {loading && <p role="status">正在读取源播放列表…</p>}
      {error && <p className="hls-sections-error" role="alert">{error}</p>}
      {waiting && <p role="status"><RetryTime until={retryAt} /></p>}
      {identified?.length === 0 && !loading && !error && <p role="status">清单没有可单独选择的分段。</p>}
      {visible.length > 0 && <div className="hls-section-list" role="group" aria-label="选择 HLS 分段">
        {visible.map(index => {
          const section = identifiedByIndex.get(index)
          const heights = section?.heights
          const note = !section ? identified ? '本次未识别' : '已保存选择'
            : heights?.length ? [...heights].sort((left, right) => right - left).map(height => qualityLabel(height)).join(' / ') : '画质未知'
          return <label className="hls-section-choice" key={index} data-unavailable={identified !== undefined && !section}>
            <input type="checkbox" checked={selectedSet.has(index)}
              disabled={disabled || (!selectedSet.has(index) && selected.length >= maxSections)}
              onChange={() => toggle(index)} aria-label={'第 ' + (index + 1) + ' 段'} />
            <span>第 {index + 1} 段</span><small title={note}>{note}</small>
          </label>
        })}
      </div>}
      {selected.length >= maxSections && <p role="status">已选满 {maxSections} 段。</p>}
    </div>
  </details>
}
