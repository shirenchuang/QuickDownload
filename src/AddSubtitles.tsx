import { useState } from 'react'
import { api, message } from './api'
import type { HistoryMergeOutput, OutputTrack, SubtitleAttachContainer, SubtitleAttachmentFile } from './api'
import { historyJobId } from './history-operation'
import { Icon } from './ui'
import './embedded-track-export.css'
import './add-subtitles.css'

const maxFiles = 12
const maxTimingSeconds = 24 * 60 * 60
const languages = [
  ['zho', '中文'], ['eng', '英语'], ['jpn', '日语'], ['kor', '韩语'], ['fra', '法语'],
  ['deu', '德语'], ['spa', '西班牙语'], ['por', '葡萄牙语'], ['rus', '俄语'], ['ita', '意大利语'],
  ['ara', '阿拉伯语'], ['tha', '泰语'], ['vie', '越南语'],
]

type TimingDirection = 'original' | 'earlier' | 'later'
type SubtitleTrack = SubtitleAttachmentFile & {
  language: string
  title: string
  customLanguage: boolean
  timingDirection: TimingDirection
  timingSeconds: string
}

function timingOffset(track: SubtitleTrack): number | null {
  if (track.timingDirection === 'original') return 0
  const seconds = Number(track.timingSeconds)
  if (!/^(?:\d+(?:\.\d{1,3})?|\.\d{1,3})$/.test(track.timingSeconds) || seconds <= 0 || seconds > maxTimingSeconds) {
    return null
  }
  return Math.round(seconds * 1000) * (track.timingDirection === 'earlier' ? -1 : 1)
}

export function AddSubtitles({ taskId, name, existing, locked, onBusyChange }: {
  taskId: string
  name: string
  existing: OutputTrack[]
  locked: boolean
  onBusyChange: (busy: boolean) => void
}) {
  const [tracks, setTracks] = useState<SubtitleTrack[]>([])
  const [container, setContainer] = useState<SubtitleAttachContainer>('mkv')
  const [keepSubtitles, setKeepSubtitles] = useState(true)
  const [preferred, setPreferred] = useState('')
  const [picking, setPicking] = useState(false)
  const [jobId, setJobId] = useState<string>()
  const [cancelling, setCancelling] = useState(false)
  const [saved, setSaved] = useState<(HistoryMergeOutput & { jobId: string }) | null>(null)
  const [error, setError] = useState('')
  const busy = locked || picking || Boolean(jobId)
  const incompatible = container === 'mp4' && keepSubtitles && existing.some(track => track.subtitleExport?.text === false)
  const invalidLanguage = tracks.some(track => track.language.trim() && !/^[a-z]{3}$/i.test(track.language.trim()))
  const offsets = tracks.map(timingOffset)
  const invalidTiming = offsets.includes(null)

  async function pick() {
    setError('')
    setPicking(true)
    onBusyChange(true)
    try {
      const candidates = await api.pickHistorySubtitleFiles(taskId, name)
      const known = new Set(tracks.map(track => track.id))
      const selected = candidates.filter(file => {
        if (known.has(file.id)) return false
        known.add(file.id)
        return true
      })
      if (tracks.length + selected.length > maxFiles) {
        setError(`每次最多添加 ${maxFiles} 份字幕，请减少本次选择的文件。`)
        return
      }
      const additions: SubtitleTrack[] = selected.map(file => ({
        ...file, language: '', title: '', customLanguage: false, timingDirection: 'original', timingSeconds: '',
      }))
      setTracks(previous => [...previous, ...additions])
    } catch (failure) {
      setError(message(failure))
    } finally {
      setPicking(false)
      onBusyChange(false)
    }
  }

  function edit(id: string, changes: Partial<Omit<SubtitleTrack, keyof SubtitleAttachmentFile>>) {
    setTracks(previous => previous.map(track => track.id === id ? { ...track, ...changes } : track))
  }

  function remove(id: string) {
    setTracks(previous => previous.filter(track => track.id !== id))
    if (preferred === id) setPreferred('')
  }

  async function save() {
    if (invalidTiming) return
    const job = historyJobId()
    const index = tracks.findIndex(track => track.id === preferred)
    setError('')
    setJobId(job)
    onBusyChange(true)
    try {
      const result = await api.attachHistorySubtitles(taskId, name, {
        container, keepSubtitles, defaultTrack: index >= 0 ? index : null,
        files: tracks.map(({ id, language, title }, index) => ({
          id, language, title, offsetMillis: offsets[index] || undefined,
        })),
      }, job)
      if (result) setSaved({ ...result, jobId: job })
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

  async function accessResult(play: boolean) {
    if (!saved) return
    setError('')
    try {
      await (play ? api.openHistoryVideo(saved.jobId) : api.revealHistoryVideo(saved.jobId))
    } catch (failure) {
      setError(message(failure))
    }
  }

  return <details className="embedded-track-export subtitle-attach">
    <summary onClick={event => { if (picking || jobId) event.preventDefault() }}><Icon name="subs" tiny />添加字幕文件</summary>
    <div className="embedded-track-body">
      <div className="subtitle-attach-picker">
        <button className="secondary-button" type="button" disabled={busy || tracks.length >= maxFiles} onClick={() => void pick()}>
          <Icon name="folder" tiny />{picking ? '正在选择…' : '选择字幕文件'}
        </button>
        <small>{tracks.length ? `${tracks.length} / ${maxFiles} 条` : 'SRT、VTT、ASS、SSA · 可多选'}</small>
      </div>
      {tracks.length > 0 && <>
        <ol className="subtitle-attach-tracks" aria-label="添加的字幕轨道">
          {tracks.map((track, index) => <li key={track.id} data-preferred={preferred === track.id}>
            <div className="subtitle-attach-track-name">
              <span className="subtitle-attach-number" aria-hidden="true">{index + 1}</span>
              <strong title={track.name}>{track.name}</strong>
              {preferred === track.id && <small className="subtitle-attach-default">默认</small>}
              <button type="button" className="media-link-button" aria-label={`移除 ${track.name}`} disabled={busy} onClick={() => remove(track.id)}>移除</button>
            </div>
            <div className="subtitle-attach-fields">
              <label>语言<select aria-label={`字幕语言 ${track.name}`} disabled={busy} value={track.customLanguage ? 'custom' : track.language}
                onChange={event => {
                  const code = event.currentTarget.value
                  edit(track.id, { language: code === 'custom' ? '' : code, customLanguage: code === 'custom' })
                }}>
                <option value="">未指定</option>
                {languages.map(([code, label]) => <option key={code} value={code}>{label}</option>)}
                <option value="custom">自定义代码</option>
              </select></label>
              <label>播放时显示的名称<input type="text" aria-label={`轨道名称 ${track.name}`} maxLength={120} placeholder="选填"
                value={track.title} disabled={busy} onChange={event => edit(track.id, { title: event.currentTarget.value })} /></label>
              {track.customLanguage && <label>三位语言代码<input type="text" className="subtitle-attach-code" aria-label={`语言代码 ${track.name}`} maxLength={3}
                placeholder="如 zho" value={track.language} disabled={busy} onChange={event => edit(track.id, { language: event.currentTarget.value })} /></label>}
            </div>
            <details className="subtitle-attach-timing">
              <summary>时间校准{offsets[index] ? ` · ${track.timingDirection === 'earlier' ? '提前' : '延后'} ${Math.abs(offsets[index] ?? 0) / 1000} 秒` : ''}</summary>
              <div className="subtitle-attach-fields">
                <label>出现时间
                  <select aria-label={`出现时间 ${track.name}`} disabled={busy} value={track.timingDirection}
                    onChange={event => edit(track.id, { timingDirection: event.currentTarget.value as TimingDirection })}>
                    <option value="original">保持原时间</option>
                    <option value="earlier">提前</option>
                    <option value="later">延后</option>
                  </select>
                </label>
                {track.timingDirection !== 'original' && <label>秒数
                  <input type="number" inputMode="decimal" aria-label={`校准秒数 ${track.name}`} min={0.001} max={maxTimingSeconds} step={0.001}
                    placeholder="如 1.5" value={track.timingSeconds} disabled={busy} aria-invalid={offsets[index] === null}
                    onChange={event => edit(track.id, { timingSeconds: event.currentTarget.value })} />
                </label>}
              </div>
              {track.timingDirection !== 'original' && /\.(ass|ssa)$/i.test(track.name) &&
                <p className="field-hint">ASS 和 SSA 字幕以 0.01 秒为单位调整。</p>}
            </details>
          </li>)}
        </ol>
        <div className="embedded-track-controls subtitle-attach-options">
          <label>保存为<select aria-label="保存容器" value={container} disabled={busy} onChange={event => setContainer(event.currentTarget.value as SubtitleAttachContainer)}>
            <option value="mkv">MKV · 保留字幕样式</option><option value="mp4">MP4 · 文本字幕</option>
          </select></label>
          <label>默认字幕<select value={preferred} disabled={busy} onChange={event => setPreferred(event.currentTarget.value)}>
            <option value="">{keepSubtitles && existing.length ? '沿用原视频设置' : '由播放器选择'}</option>
            {tracks.map(track => <option value={track.id} key={track.id}>{track.title || track.name}</option>)}
          </select></label>
        </div>
        {existing.length > 0 && <label className="checkline">
          <input type="checkbox" checked={keepSubtitles} disabled={busy} onChange={event => setKeepSubtitles(event.currentTarget.checked)} />
          <span>保留原视频的 {existing.length} 条字幕</span>
        </label>}
        {invalidLanguage && <p className="field-hint">语言代码可留空，或填写三个英文字母。</p>}
        {invalidTiming && <p className="field-hint">请填入 0.001 到 86400 秒，最多三位小数。</p>}
        {incompatible && <p className="field-hint">原视频含图形字幕。保留图形字幕时请选择 MKV。</p>}
        {!incompatible && container === 'mp4' && <p className="field-hint">字幕将转换为 MP4 文本轨。ASS 和 SSA 的特效与排版可能简化。</p>}
        <p className="field-hint" role="status">{jobId ? '正在保存带字幕的视频…' : '保存为新视频，字幕可在播放器里切换。'}</p>
        <div className="embedded-track-actions">
          {jobId && <button className="secondary-button" type="button" disabled={cancelling} onClick={() => void cancel()}>
            {cancelling ? '正在取消…' : '取消保存'}
          </button>}
          <button className="secondary-button" type="button" disabled={busy || incompatible || invalidLanguage || invalidTiming} onClick={() => void save()}>
            <Icon name="tray" tiny />另存带字幕的视频
          </button>
        </div>
      </>}
      {saved && <div className="embedded-track-result">
        <p role="status">已保存 {saved.name}</p>
        <div className="embedded-track-actions">
          <button className="media-link-button" type="button" disabled={busy} onClick={() => void accessResult(true)}>
            <Icon name="play" tiny />播放带字幕的视频
          </button>
          <button className="media-link-button" type="button" disabled={busy} onClick={() => void accessResult(false)} title={saved.path}>
            <Icon name="folder" tiny />定位带字幕的视频
          </button>
        </div>
      </div>}
      {error && <p className="dialog-error" role="alert">{error}</p>}
    </div>
  </details>
}
