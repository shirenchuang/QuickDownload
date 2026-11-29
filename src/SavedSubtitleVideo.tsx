import { useState } from 'react'
import { api, message } from './api'
import type { HistoryMergeOutput, SubtitleAttachContainer } from './api'
import { historyJobId } from './history-operation'
import { Icon } from './ui'
import './embedded-track-export.css'

export function SavedSubtitleVideo({ taskId, original, subtitle, locked, onBusyChange, onPlay }: {
  taskId: string
  original: string
  subtitle: string
  locked: boolean
  onBusyChange: (busy: boolean) => void
  onPlay: (name: string) => Promise<void>
}) {
  const [container, setContainer] = useState<SubtitleAttachContainer>('mp4')
  const [job, setJob] = useState<string>()
  const [cancelling, setCancelling] = useState(false)
  const [saved, setSaved] = useState<HistoryMergeOutput>()
  const [error, setError] = useState('')

  async function save() {
    if (job || locked) return
    const jobId = historyJobId()
    setError('')
    setJob(jobId)
    onBusyChange(true)
    try {
      const result = await api.saveTranscriptionSubtitleVideo(taskId, original, subtitle, container, jobId)
      if (result) setSaved(result)
    } catch (failure) {
      setError(message(failure))
    } finally {
      setJob(undefined)
      setCancelling(false)
      onBusyChange(false)
    }
  }

  async function cancel() {
    if (!job || cancelling) return
    setCancelling(true)
    try {
      await api.cancelHistoryOperation(job)
    } catch (failure) {
      setError(message(failure))
      setCancelling(false)
    }
  }

  async function access(action: 'play' | 'locate') {
    if (!saved) return
    setError('')
    try {
      const name = original.slice(0, original.lastIndexOf('/') + 1) + saved.name
      await (action === 'play' ? onPlay(name) : api.revealTaskFile(taskId, name))
    } catch (failure) {
      setError(message(failure))
    }
  }

  return <details className="embedded-track-export">
    <summary onClick={event => { if (job) event.preventDefault() }}><Icon name="video" tiny />另存软字幕视频</summary>
    <div className="embedded-track-body">
      <p className="field-hint">用这份字幕和原视频另存一份，播放时可开关字幕。副本会保存在原视频旁，并出现在「转写版本」。</p>
      <div className="embedded-track-controls">
        <label>保存格式
          <select value={container} disabled={locked} onChange={event => setContainer(event.currentTarget.value as SubtitleAttachContainer)}>
            <option value="mp4">MP4 · 兼容播放</option>
            <option value="mkv">MKV · 保留原轨道和字幕样式</option>
          </select>
        </label>
      </div>
      {container === 'mp4' && <p className="field-hint">MP4 可能需要转换音视频，并会简化 ASS 或 SSA 字幕样式。</p>}
      <div className="embedded-track-actions">
        <button className="secondary-button" type="button" disabled={locked} onClick={() => void save()}>
          <Icon name="tray" tiny />{job ? '正在保存软字幕视频…' : '保存软字幕视频'}
        </button>
        {job && <button className="secondary-button" type="button" disabled={cancelling} onClick={() => void cancel()}>
          {cancelling ? '正在取消…' : '取消保存'}
        </button>}
      </div>
      {saved && <div className="embedded-track-result">
        <p role="status">已保存 {saved.name}</p>
        <div className="embedded-track-actions">
          <button className="media-link-button" type="button" disabled={locked} onClick={() => void access('play')}>播放副本</button>
          <button className="media-link-button" type="button" disabled={locked} onClick={() => void access('locate')}>定位副本</button>
        </div>
      </div>}
      {error && <p className="dialog-error" role="alert">{error}</p>}
    </div>
  </details>
}
