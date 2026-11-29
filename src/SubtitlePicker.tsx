import { lazy, Suspense, useState } from 'react'
import type { DownloadOptions, MediaItem, Subtitle, SubtitleChoice } from './api'
import type { SourceSubtitleClip } from './SourceSubtitlePreview'
import { SubtitlePreferencePicker } from './LanguagePreferencePicker'
import { normalizedSubtitlePreference, preferredSubtitles, subtitleLanguageCode } from './subtitle-preference'
import { Icon } from './ui'
import './subtitle-picker.css'

export type SubtitleOptions = Pick<DownloadOptions, 'subtitleLanguage' | 'subtitleTracks' | 'subtitlePreference'>
const SourceSubtitlePreview = lazy(() => import('./SourceSubtitlePreview'))
const previewFormats = new Set(['vtt', 'srt', 'ass', 'ssa', 'lrc'])

function trackKey(track: SubtitleChoice) {
  return JSON.stringify([track.id, track.automatic])
}

export function hasSelectedSubtitles(item: MediaItem, options: SubtitleOptions) {
  if (item.isFlat && !item.subtitles.length) return true
  if (!options.subtitleTracks?.length && options.subtitleLanguage == null && options.subtitlePreference) {
    return preferredSubtitles(item.subtitles, options.subtitlePreference).length > 0
  }
  return item.subtitles.some(track => {
    if (track.id === 'live_chat') return false
    if (options.subtitleTracks?.length) return options.subtitleTracks.some(choice =>
      choice.id === track.id && choice.automatic === track.automatic)
    if (options.subtitleLanguage === '@manual') return !track.automatic
    return options.subtitleLanguage == null || track.id === options.subtitleLanguage
  })
}

export function SubtitlePicker({ items, options, onChange, clip, disabled }: {
  items: MediaItem[]
  options: SubtitleOptions
  onChange: (options: SubtitleOptions) => void
  clip?: SourceSubtitleClip
  disabled?: boolean
}) {
  const [query, setQuery] = useState('')
  const [preview, setPreview] = useState<{ item: MediaItem; track: Subtitle }>()
  const previewItem = items.length === 1 ? items[0] : undefined
  const tracks = new Map<string, { track: Subtitle; count: number; formats: Set<string> }>()
  const unknown = items.filter(item => item.isFlat && !item.subtitles.length).length
  const known = items.length - unknown
  for (const item of items) {
    const counted = new Set<string>()
    for (const track of item.subtitles) {
      const key = trackKey(track)
      if (track.id === 'live_chat' || counted.has(key)) continue
      counted.add(key)
      const row = tracks.get(key)
      if (row) {
        row.count += 1
        track.formats?.forEach(format => row.formats.add(format))
      } else tracks.set(key, { track, count: 1, formats: new Set(track.formats) })
    }
  }
  const allManual = options.subtitleLanguage === '@manual' && !options.subtitleTracks?.length
  const preference = options.subtitleLanguage == null && !options.subtitleTracks?.length
    ? normalizedSubtitlePreference(options.subtitlePreference) : undefined
  const selected = options.subtitleTracks?.length ? options.subtitleTracks :
    options.subtitleLanguage && !allManual ?
      [...tracks.values()].filter(({ track }) => track.id === options.subtitleLanguage).map(({ track }) => track) : []
  const chosenKeys = new Set(selected.map(trackKey))
  for (const track of selected) {
    const key = trackKey(track)
    if (!tracks.has(key)) tracks.set(key, { track: { ...track, label: track.id }, count: 0, formats: new Set() })
  }
  const filter = query.trim().toLocaleLowerCase()
  const visible = [...tracks.values()].filter(({ track }) =>
    (track.label + ' ' + track.id).toLocaleLowerCase().includes(filter))
    .sort((left, right) => Number(left.track.automatic) - Number(right.track.automatic))
  const label = selected.length ? `已选 ${selected.length} 条` :
    allManual ? '全部人工字幕' : options.subtitleLanguage ||
      (preference ? preference.languages.join(preference.mode === 'each' || preference.mode === 'requireAll' ? '、' : ' → ') : '自动选择')
  const manuallyAvailable = unknown > 0 || [...tracks.values()].some(({ track, count }) => count && !track.automatic)
  const matched = preference && items.length === 1 ? preferredSubtitles(items[0].subtitles, preference) : []

  function toggle(track: Subtitle) {
    const key = trackKey(track)
    const next = chosenKeys.has(key) ? selected.filter(choice => trackKey(choice) !== key) : [...selected, track]
    onChange({ subtitleLanguage: null, subtitleTracks: next.map(({ id, automatic }) => ({ id, automatic })), subtitlePreference: undefined })
  }

  return <><details className="subtitle-picker">
    <summary>
      <span>字幕语言</span>
      <span className="subtitle-picker-value"><span className="subtitle-picker-label" title={label}>{label}</span><Icon name="chevron" tiny /></span>
    </summary>
    <div className="subtitle-picker-panel">
      <div className="subtitle-picker-actions">
        <button type="button" className="secondary-button" disabled={disabled} aria-pressed={!selected.length && !options.subtitleLanguage && !preference}
          onClick={() => onChange({ subtitleLanguage: null, subtitleTracks: [], subtitlePreference: undefined })}>自动选择</button>
        {(manuallyAvailable || allManual) && <button type="button" className="secondary-button"
          disabled={disabled} aria-pressed={allManual}
          onClick={() => onChange({ subtitleLanguage: '@manual', subtitleTracks: [], subtitlePreference: undefined })}>全部人工字幕</button>}
      </div>
      <SubtitlePreferencePicker value={preference} disabled={disabled}
        sourceLanguages={[...tracks.values()].flatMap(({ track }) => subtitleLanguageCode(track.id) ?? [])}
        onChange={subtitlePreference => onChange({ subtitleLanguage: null, subtitleTracks: [], subtitlePreference })} />
      {matched.length > 0 && <p>当前匹配 {matched.map(track => `${track.label || track.id}（${track.automatic ? '自动' : '人工'}）`).join('、')}</p>}
      {tracks.size > 8 && <input type="search" aria-label="搜索字幕语言" placeholder="搜索语言或代码"
        value={query} onChange={event => setQuery(event.target.value)} />}
      {visible.length > 0 && <div className="subtitle-picker-tracks" role="group" aria-label="选择要下载的字幕轨，可多选">
        {visible.map(({ track, count, formats }) => <div className="subtitle-picker-row" key={trackKey(track)}>
          <label className="subtitle-picker-track">
            <input type="checkbox" checked={chosenKeys.has(trackKey(track))} disabled={disabled} onChange={() => toggle(track)} />
            <span className="subtitle-picker-name">{track.label || track.id}
              {track.label && track.label !== track.id && <small>{track.id}</small>}
              {formats.size > 0 && <small className="subtitle-track-formats"
                title={[...formats].map(format => format.toUpperCase()).join(' · ')}>
                {[...formats].slice(0, 5).map(format => format.toUpperCase()).join(' · ')}{formats.size > 5 ? ` +${formats.size - 5}` : ''}
              </small>}
            </span>
            <small>{track.automatic ? '自动' : '人工'}</small>
            {items.length > 1 && known > 0 &&
              <small aria-label={`已解析的 ${known} 项中有 ${count} 项可用`}>{count}/{known}</small>}
          </label>
          {previewItem && count > 0 && (!formats.size || [...formats].some(format => previewFormats.has(format))) &&
            <button type="button" className="media-link-button" aria-haspopup="dialog"
              aria-label={`预览 ${track.label || track.id}（${track.automatic ? '自动' : '人工'}）字幕`}
              disabled={disabled} onClick={() => setPreview({ item: previewItem, track })}>预览</button>}
        </div>)}
      </div>}
      {!visible.length && (filter || tracks.size > 0) && <p>没有匹配的字幕语言。</p>}
      {unknown > 0 && <p>{unknown} 项会在下载前检查字幕语言。</p>}
    </div>
  </details>
  {preview && <Suspense fallback={<p className="sr-only" role="status">正在打开字幕预览…</p>}>
    <SourceSubtitlePreview {...preview} clip={clip} onClose={() => setPreview(undefined)} />
  </Suspense>}
  </>
}
