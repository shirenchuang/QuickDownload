import { useState } from 'react'
import { api, message } from './api'
import type { HistoryMergeOutput, HistoryVideoFormat, PlaybackCompatibility } from './api'
import { historyJobId } from './history-operation'
import { Icon, Modal } from './ui'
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

function useVideoCopy(taskId: string, name: string, onBusyChange?: (busy: boolean) => void) {
  const [jobId, setJobId] = useState<string>()
  const [cancelling, setCancelling] = useState(false)
  const [saved, setSaved] = useState<(HistoryMergeOutput & { jobId: string })>()
  const [error, setError] = useState('')
  async function convert(format: HistoryVideoFormat, playOnSave = false) {
    const job = historyJobId()
    setJobId(job)
    setError('')
    onBusyChange?.(true)
    try {
      const result = await api.convertHistoryVideo(taskId, name, format, job, playOnSave)
      if (result) {
        setSaved({ ...result, jobId: job })
        if (playOnSave) await api.openHistoryVideo(job)
      }
    } catch (failure) {
      setError(message(failure))
    } finally {
      setJobId(undefined)
      setCancelling(false)
      onBusyChange?.(false)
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

  return { jobId, cancelling, saved, error, setError, convert, cancel, access }
}

export function ConvertHistoryVideo({ taskId, name, preferMkv, locked, onBusyChange }: {
  taskId: string
  name: string
  preferMkv: boolean
  locked: boolean
  onBusyChange: (busy: boolean) => void
}) {
  const [format, setFormat] = useState<HistoryVideoFormat>(preferMkv ? 'mkv' : 'mp4')
  const { jobId, cancelling, saved, error, convert, cancel, access } = useVideoCopy(taskId, name, onBusyChange)
  const busy = locked || jobId !== undefined

  return <details className="embedded-track-export">
    <summary onClick={event => { if (jobId) event.preventDefault() }}><Icon name="video" tiny />转换视频</summary>
    <div className="embedded-track-body">
      <VideoConversionFormatPicker format={format} disabled={busy} onChange={setFormat} />
      {jobId && <p className="field-hint" role="status">正在准备或保存转换后的视频…</p>}
      <div className="embedded-track-actions">
        {jobId && <button type="button" className="secondary-button" disabled={cancelling} onClick={() => void cancel()}>
          {cancelling ? '正在取消…' : '取消转换'}
        </button>}
        <button type="button" className="secondary-button" disabled={busy} onClick={() => void convert(format)}>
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

export function PlaybackCompatibilityDialog({ taskId, source, onClose }: {
  taskId: string
  source: PlaybackCompatibility
  onClose: () => void
}) {
  const { jobId, cancelling, saved, error, setError, convert, cancel, access } = useVideoCopy(taskId, source.name)
  const [opening, setOpening] = useState(false)
  const subtitleCopy = source.recommendation === 'saveSubtitleCopy'
  const canSave = subtitleCopy || source.recommendation === 'saveCopy'
  const playbackDetail = subtitleCopy
    ? 'MP4 副本会保留可开关的字幕，保存到原文件夹并加入「转写版本」。兼容音视频直接复制，其余 SDR 轨道按需转码。'
    : canSave ? '可以另存一份兼容 MP4 并播放，原文件会保留。'
      : source.recommendation === 'preserveSubtitleTracks'
        ? '这个视频的字幕样式或附加轨道需要原格式。可定位原文件并用支持该格式的播放器打开。'
        : '视频含 HDR 或透明画面。可定位原文件，再用支持该格式的播放器打开。'
  const busy = opening || jobId !== undefined

  async function openOriginal(play: boolean) {
    setOpening(true)
    setError('')
    try {
      if (play) {
        await api.openTaskMedia(taskId, source.name, true)
        onClose()
      } else {
        await api.revealTaskFile(taskId, source.name)
      }
    } catch (failure) {
      setError(message(failure))
    } finally {
      setOpening(false)
    }
  }

  return <Modal title="播放视频" onClose={onClose} closeDisabled={busy}>
    <p className="detail-name" title={source.name}>{source.name}</p>
    <p className="detail-text">默认播放器可能无法打开这个视频。{playbackDetail}</p>
    {jobId && <p className="detail-text" role="status">正在准备或保存兼容副本…</p>}
    {saved && <p className="detail-text" role="status" title={saved.path}>已保存 {saved.name}</p>}
    {error && <p className="dialog-error" role="alert">{error}</p>}
    <div className="dialog-actions playback-actions">
      {jobId ? <button type="button" className="secondary-button" disabled={cancelling} onClick={() => void cancel()}>
        {cancelling ? '正在取消…' : '取消转换'}
      </button> : <>
        <button type="button" className="secondary-button" disabled={busy} onClick={() => void openOriginal(true)}>
          尝试播放原文件
        </button>
        {saved && <button type="button" className="secondary-button" disabled={busy} onClick={() => void access(false)}>
          <Icon name="folder" tiny />定位副本
        </button>}
        {!canSave && <button type="button" className="primary-button" data-autofocus disabled={busy}
          onClick={() => void openOriginal(false)}><Icon name="folder" tiny />定位原文件</button>}
        {canSave && <button type="button" className="primary-button" data-autofocus disabled={busy}
          onClick={() => void (saved ? access(true) : convert('mp4', true))}>
          <Icon name="play" tiny />{saved ? '播放兼容副本' : '另存兼容副本并播放'}
        </button>}
      </>}
    </div>
  </Modal>
}
