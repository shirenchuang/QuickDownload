import { useState } from 'react'
import { api, message } from './api'
import type { EmbeddedSubtitleFormat, OutputTrack, TrackExportOptions, TrackExportReceipt as Receipt } from './api'
import { audioExportFormats, audioFormats, isAudioFormat, supportsAudioQuality } from './audio-formats'
import type { AudioExportFormat, LoudnessTarget } from './audio-formats'
import { AudioLoudnessSelect } from './AudioLoudnessSelect'
import { AudioEncodingSelect } from './AudioEncodingSelect'
import { Icon } from './ui'
import { historyJobId } from './history-operation'
import { embeddedSubtitleFormats } from './subtitle-formats'
import './embedded-track-export.css'

type ExportFormat = TrackExportOptions['format']
const limit = 32

export function EmbeddedTrackExport({ taskId, name, tracks, kind, locked, onBusyChange }: {
  taskId: string
  name: string
  tracks: OutputTrack[]
  kind: 'audio' | 'subtitle'
  locked: boolean
  onBusyChange: (busy: boolean) => void
}) {
  const subtitle = kind === 'subtitle'
  const label = subtitle ? '字幕' : '音轨'
  const entry = subtitle ? '导出内嵌字幕' : '导出音轨'
  const [format, setFormat] = useState<ExportFormat>('original')
  const [encoding, setEncoding] = useState<{ bitrate: number; audioQuality?: number }>({ bitrate: 192 })
  const [loudness, setLoudness] = useState<LoudnessTarget>()
  const [checked, setChecked] = useState(() => {
    const first = tracks.find(track => track.default && (!subtitle || track.subtitleExport)) ??
      tracks.find(track => !subtitle || track.subtitleExport)
    return new Set(first ? [first.index] : [])
  })
  const [jobId, setJobId] = useState<string>()
  const [cancelling, setCancelling] = useState(false)
  const [error, setError] = useState('')
  const [saved, setSaved] = useState<(Receipt & { jobId: string }) | null>(null)
  const supports = (track: OutputTrack) => !subtitle || Boolean(track.subtitleExport && (format === 'original' || track.subtitleExport.text))
  const busy = locked || Boolean(jobId)
  const available = tracks.filter(supports)
  const selected = available.filter(track => checked.has(track.index))
  const allSelected = selected.length > 0 && selected.length === available.length

  async function save() {
    const request = historyJobId()
    onBusyChange(true)
    setJobId(request)
    setError('')
    setSaved(null)
    try {
      const options: TrackExportOptions = subtitle ? { kind, format: format as EmbeddedSubtitleFormat } :
        { kind, format: format as AudioExportFormat, ...encoding, loudness }
      const result = await api.exportHistoryTracks(taskId, name, selected.map(track => track.index), options, request)
      if (result) setSaved({ ...result, jobId: request })
    } catch (failure) {
      setError(message(failure))
    } finally {
      setJobId(undefined)
      setCancelling(false)
      onBusyChange(false)
    }
  }

  async function cancel() {
    if (!jobId) return
    setCancelling(true)
    try {
      await api.cancelHistoryOperation(jobId)
    } catch (failure) {
      setCancelling(false)
      setError(message(failure))
    }
  }

  async function reveal() {
    if (!saved) return
    setError('')
    try {
      await api.revealHistoryTrackExport(saved.jobId)
    } catch (failure) {
      setError(message(failure))
    }
  }

  if (!tracks.length || (subtitle && !tracks.some(track => track.subtitleExport))) return null
  const hasBitmap = tracks.some(track => track.subtitleExport && !track.subtitleExport.text)
  const hasText = tracks.some(track => track.subtitleExport?.text)
  return <details className="embedded-track-export">
    <summary onClick={event => { if (jobId) event.preventDefault() }}><Icon name={subtitle ? 'subs' : 'audio'} tiny />{entry}</summary>
    <div className="embedded-track-body">
      <div className="embedded-track-controls">
        <label>导出格式
          <select aria-label={subtitle ? '内嵌字幕导出格式' : '音轨导出格式'} value={format} disabled={busy} onChange={event => {
            const next = event.currentTarget.value as ExportFormat
            setFormat(next)
            if (!supportsAudioQuality(next)) setEncoding(previous => ({ bitrate: previous.bitrate }))
            if (next === 'original') setLoudness(undefined)
            setError('')
          }}>
            {(subtitle ? embeddedSubtitleFormats : audioExportFormats).map(format =>
              <option key={format.id} value={format.id} disabled={subtitle && format.id !== 'original' && !hasText}>{format.label}</option>)}
          </select>
        </label>
        {!subtitle && <AudioEncodingSelect format={format} encoding={encoding} onChange={setEncoding} disabled={busy} />}
        {!subtitle && <AudioLoudnessSelect value={loudness} disabled={busy} onChange={next => {
          if (next && format === 'original') setFormat('editingWav')
          setLoudness(next)
          setError('')
        }} />}
        <button type="button" className="media-link-button" disabled={busy || !available.length || available.length > limit}
          onClick={() => setChecked(previous => {
            const next = new Set(previous)
            for (const track of available) {
              if (allSelected) next.delete(track.index)
              else next.add(track.index)
            }
            return next
          })}>{allSelected ? '取消全选' : '全选可导出的轨道'}</button>
      </div>
      <div className="embedded-track-choices" role="group" aria-label={subtitle ? '导出的字幕轨道' : '导出的音轨'}>
        {tracks.map(track => {
          const supported = supports(track)
          const description = [track.language || '未标注语言', track.title,
            !subtitle && track.codec?.toUpperCase(), !subtitle && track.channels && track.channels + ' 声道'].filter(Boolean).join(' · ')
          const extension = format === 'original' ? (subtitle ? track.subtitleExport?.original : track.audioExtension) :
            format === 'editingWav' ? 'wav' : !subtitle && isAudioFormat(format) ? audioFormats[format].extension : format
          return <label className="checkline" key={track.index} data-unavailable={!supported}>
            <input type="checkbox" checked={supported && checked.has(track.index)} disabled={!supported || busy ||
              (selected.length >= limit && !checked.has(track.index))} aria-label={`${subtitle ? '字幕轨' : label} ${track.index + 1} · ${description}`}
              onChange={event => {
                const checked = event.currentTarget.checked
                setChecked(previous => {
                  const next = new Set(previous)
                  if (checked) next.add(track.index)
                  else next.delete(track.index)
                  return next
                })
              }} />
            <span>{description} <small>#{track.index + 1}</small></span>
            <small>{supported ? extension?.toUpperCase() : track.subtitleExport ? '需按原轨格式' : '暂不可导出'}</small>
          </label>
        })}
      </div>
      {hasBitmap && <p className="field-hint">图形字幕可按原轨格式保存。转换为文本格式时仅选择文字字幕。</p>}
      {!subtitle && format === 'mp3' && selected.some(track => (track.channels ?? 0) > 2) &&
        <p className="field-hint">多声道音轨导出为 MP3 时会混合为立体声。</p>}
      {!subtitle && loudness && <p className="field-hint">先测量每条音轨，再以 48 kHz 重新编码。</p>}
      {available.length > limit && <p className="field-hint">每次可导出最多 {limit} 条{label}。</p>}
      <p className="field-hint" role="status">{jobId ? loudness ? '正在测量并导出音轨…' : `正在导出${label}…` : `所选轨道会分别保存到一个新的${label}文件夹。`}</p>
      <div className="embedded-track-actions">
        {jobId && <button className="secondary-button" type="button" disabled={cancelling} onClick={() => void cancel()}>
          {cancelling ? '正在取消…' : '取消导出'}
        </button>}
        <button className="secondary-button" type="button" disabled={busy || !selected.length} onClick={() => void save()}>
          <Icon name="tray" tiny />{selected.length ? `导出 ${selected.length} 条${label}` : `导出${label}`}
        </button>
      </div>
      {saved && <div className="embedded-track-result">
        <p role="status">已导出 {saved.files.length} 条{label}</p>
        <ul aria-label={`已导出的${label}`}>{saved.files.map(file => <li key={file}>{file}</li>)}</ul>
        <button type="button" className="media-link-button" title={saved.directory} onClick={() => void reveal()}>
          <Icon name="folder" tiny />打开{label}文件夹
        </button>
      </div>}
      {error && <p className="dialog-error" role="alert">{error}</p>}
    </div>
  </details>
}
