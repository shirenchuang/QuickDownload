import { useState } from 'react'
import { api, message } from './api'
import type { HistoryMergeOutput } from './api'
import { historyJobId } from './history-operation'
import { mediaTagFields, mediaTagsError } from './media-tags'
import type { MediaTags } from './media-tags'
import { Icon } from './ui'

export function HistoryTagEditor({ taskId, name, original, locked, onBusyChange }: {
  taskId: string
  name: string
  original?: MediaTags
  locked: boolean
  onBusyChange: (busy: boolean) => void
}) {
  const [edits, setEdits] = useState<MediaTags>({})
  const [jobId, setJobId] = useState<string>()
  const [cancelling, setCancelling] = useState(false)
  const [saved, setSaved] = useState<(HistoryMergeOutput & { jobId: string })>()
  const [error, setError] = useState('')
  const busy = locked || jobId !== undefined
  const isWav = name.toLowerCase().endsWith('.wav')
  const fields = mediaTagFields.filter(field => !isWav || field.id !== 'albumArtist')
  const changes: MediaTags = Object.fromEntries(fields.flatMap(({ id }) => {
    const value = edits[id]
    return value !== undefined && value.trim() !== (original?.[id] ?? '') ? [[id, value]] : []
  }))
  const invalid = mediaTagsError(changes)

  async function save() {
    if (busy || invalid || Object.keys(changes).length === 0) return
    const job = historyJobId()
    setJobId(job)
    setError('')
    onBusyChange(true)
    try {
      const result = await api.exportHistoryTags(taskId, name, changes, job)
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
      setError(message(failure))
      setCancelling(false)
    }
  }

  async function access(play: boolean) {
    if (!saved) return
    setError('')
    try {
      await (play ? api.openHistoryVideo(saved.jobId) : api.revealHistoryVideo(saved.jobId))
    } catch (failure) {
      setError(message(failure))
    }
  }

  return <details className="embedded-track-export history-tag-editor">
    <summary onClick={event => { if (jobId) event.preventDefault() }}><Icon name="list" tiny />编辑媒体标签</summary>
    <form className="embedded-track-body" onSubmit={event => { event.preventDefault(); void save() }}>
      <p className="field-hint">清空某一项可移除该标签。另存副本时保留原音视频编码。</p>
      <fieldset className="embedded-track-controls history-tag-fields" aria-label="媒体标签" disabled={busy}>
        {fields.map(({ id, label }) => <label key={id}>{label}
          <input value={edits[id] ?? original?.[id] ?? ''} inputMode={id === 'track' || id === 'date' ? 'numeric' : 'text'}
            onChange={event => { setEdits({ ...edits, [id]: event.target.value }); setError('') }} />
        </label>)}
      </fieldset>
      {jobId && <p className="field-hint" role="status">正在保存标签副本…</p>}
      <div className="embedded-track-actions">
        {jobId && <button type="button" className="secondary-button" disabled={cancelling} onClick={() => void cancel()}>
          {cancelling ? '正在取消…' : '取消保存'}
        </button>}
        <button type="submit" className="secondary-button" disabled={busy || Boolean(invalid) || !Object.keys(changes).length}>
          <Icon name="tray" tiny />另存标签副本
        </button>
      </div>
      {(invalid || error) && <p className="dialog-error" role="alert">{invalid || error}</p>}
      {saved && <div className="embedded-track-result">
        <p role="status" title={saved.path}>已保存 {saved.name}</p>
        <div className="embedded-track-actions">
          <button type="button" className="media-link-button" disabled={busy} onClick={() => void access(true)}><Icon name="play" tiny />播放副本</button>
          <button type="button" className="media-link-button" disabled={busy} onClick={() => void access(false)}><Icon name="folder" tiny />定位副本</button>
        </div>
      </div>}
    </form>
  </details>
}
