import { useState } from 'react'
import { api, message } from './api'
import type { HistoryMergeOutput, HistoryVideoFormat } from './api'
import { historyJobId } from './history-operation'
import { Icon } from './ui'
import './embedded-track-export.css'

const formats = {
  mp4: { label: '剪辑兼容 MP4', description: 'H.264 与 AAC，适合大多数播放器和剪辑软件。' },
  prores: { label: 'ProRes MOV', description: 'ProRes 422 LT 与 48 kHz／24 位 PCM，适合剪辑。内嵌封面留在原成品。' },
  mkv: { label: '快速 MKV', description: '保留音视频编码，包括 HDR。MP4 文本字幕会转为 SRT 轨。' },
} satisfies Record<HistoryVideoFormat, { label: string; description: string }>

export function VideoConversionFormatPicker({ format, disabled, onChange }: {
  format: HistoryVideoFormat
  disabled: boolean
  onChange: (format: HistoryVideoFormat) => void
}) {
  return <>
    <div className="embedded-track-controls">
      <label>转换格式
        <select aria-label="转换格式" value={format} disabled={disabled}
          onChange={event => onChange(event.currentTarget.value as HistoryVideoFormat)}>
          {(Object.keys(formats) as HistoryVideoFormat[]).map(key => <option key={key} value={key}>{formats[key].label}</option>)}
        </select>
      </label>
    </div>
    <p className="field-hint">{formats[format].description} 转换结果另存为新文件。</p>
  </>
}

export function ConvertHistoryVideo({ taskId, name, preferMkv, locked, onBusyChange }: {
  taskId: string
  name: string
  preferMkv: boolean
  locked: boolean
  onBusyChange: (busy: boolean) => void
}) {
  const [format, setFormat] = useState<HistoryVideoFormat>(preferMkv ? 'mkv' : 'mp4')
  const [jobId, setJobId] = useState<string>()
  const [cancelling, setCancelling] = useState(false)
  const [saved, setSaved] = useState<(HistoryMergeOutput & { jobId: string })>()
  const [error, setError] = useState('')
  const busy = locked || jobId !== undefined

  async function convert() {
    const job = historyJobId()
    setJobId(job)
    setError('')
    onBusyChange(true)
    try {
      const result = await api.convertHistoryVideo(taskId, name, format, job)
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

  return <details className="embedded-track-export">
    <summary onClick={event => { if (jobId) event.preventDefault() }}><Icon name="video" tiny />转换视频</summary>
    <div className="embedded-track-body">
      <VideoConversionFormatPicker format={format} disabled={busy} onChange={setFormat} />
      {jobId && <p className="field-hint" role="status">正在准备或保存转换后的视频…</p>}
      <div className="embedded-track-actions">
        {jobId && <button type="button" className="secondary-button" disabled={cancelling} onClick={() => void cancel()}>
          {cancelling ? '正在取消…' : '取消转换'}
        </button>}
        <button type="button" className="secondary-button" disabled={busy} onClick={() => void convert()}>
          <Icon name="tray" tiny />选择位置并转换
        </button>
      </div>
      {saved && <div className="embedded-track-result">
        <p role="status" title={saved.path}>已保存 {saved.name}</p>
        <div className="embedded-track-actions">
          <button type="button" className="media-link-button" disabled={busy} onClick={() => void access(true)}>
            <Icon name="play" tiny />播放转换后的视频
          </button>
          <button type="button" className="media-link-button" disabled={busy} onClick={() => void access(false)}>
            <Icon name="folder" tiny />定位转换后的视频
          </button>
        </div>
      </div>}
      {error && <p className="dialog-error" role="alert">{error}</p>}
    </div>
  </details>
}
