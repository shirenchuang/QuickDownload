import { useRef, useState } from 'react'
import { api, message } from './api'
import type { BatchFileProgress, Chapter, HistoryFrameFormat, HistoryFramesReceipt, OutputTrack } from './api'
import { MAX_CLIP_RANGES, parseClipTime } from './clips'
import { historyJobId } from './history-operation'
import { formatClipTime } from './MediaDetails'
import { Icon } from './ui'
import './history-frames.css'

function previewUrl(bytes: ArrayBuffer) {
  return new Promise<string>((resolve, reject) => {
    const reader = new FileReader()
    reader.onload = () => {
      if (typeof reader.result === 'string') resolve(reader.result)
      else reject(new Error('无法显示画面预览。'))
    }
    reader.onerror = () => reject(new Error('无法显示画面预览。'))
    reader.readAsDataURL(new Blob([bytes], { type: 'image/png' }))
  })
}

export default function HistoryFrames({ taskId, name, duration, chapters, tracks, locked, onBusyChange }: {
  taskId: string
  name: string
  duration: number | null
  chapters: Chapter[]
  tracks: OutputTrack[]
  locked: boolean
  onBusyChange: (busy: boolean) => void
}) {
  const [drafts, setDrafts] = useState([{ id: 0, value: '0:00' }])
  const nextId = useRef(1)
  const [track, setTrack] = useState(() => (tracks.find(track => track.default) ?? tracks[0]).index)
  const [format, setFormat] = useState<HistoryFrameFormat>('png')
  const [size, setSize] = useState('')
  const [preview, setPreview] = useState<{ src: string; time: number; track: number }>()
  const [operation, setOperation] = useState<{ id: string; kind: 'preview' | 'export' }>()
  const [cancelling, setCancelling] = useState(false)
  const [progress, setProgress] = useState<BatchFileProgress>()
  const [receipt, setReceipt] = useState<(HistoryFramesReceipt & { jobId: string })>()
  const [error, setError] = useState('')
  const busy = locked || operation !== undefined
  const times = drafts.map(draft => parseClipTime(draft.value))
  const validTime = (time: number) => Number.isSafeInteger(Math.round(time * 1000)) &&
    time >= 0 && (duration === null || time < duration)
  const invalidTimes = times.some(time => !validTime(time))
  const duplicateTimes = times.length !== new Set(times.map(time => Math.round(time * 1000))).size
  const hdr = tracks.find(item => item.index === track)?.dynamicRange?.startsWith('HDR') === true
  const usablePreview = preview?.track === track && times.includes(preview.time) ? preview : undefined

  function addTimes(values: number[]) {
    const current = new Set(times)
    const additions = values
      .map(time => Math.round(time * 1000) / 1000)
      .filter(time => {
        if (!validTime(time) || current.has(time)) return false
        current.add(time)
        return true
      })
      .map(time => ({ id: nextId.current++, value: formatClipTime(time) }))
    const active = drafts.filter(draft => draft.value.trim())
    setDrafts([...active, ...additions].slice(0, MAX_CLIP_RANGES))
    setError('')
  }

  async function run(kind: 'preview' | 'export', perform: (id: string) => Promise<void>) {
    if (busy) return
    const id = historyJobId()
    setError('')
    setProgress(undefined)
    setOperation({ id, kind })
    onBusyChange(true)
    try {
      await perform(id)
    } catch (failure) {
      setError(message(failure))
    } finally {
      setOperation(undefined)
      setCancelling(false)
      onBusyChange(false)
    }
  }

  function showPreview(time: number) {
    return run('preview', async id => {
      const bytes = await api.previewHistoryFrame(taskId, name, track, time, id)
      if (bytes.byteLength) setPreview({ src: await previewUrl(bytes), time, track })
    })
  }

  function saveFrames() {
    return run('export', async id => {
      const result = await api.exportHistoryFrames(taskId, name, times,
        { track, format, maxEdge: size ? Number(size) : undefined }, id, setProgress)
      if (result) setReceipt({ ...result, jobId: id })
    })
  }

  async function cancel() {
    if (!operation) return
    setCancelling(true)
    try {
      await api.cancelHistoryOperation(operation.id)
    } catch (failure) {
      setError(message(failure))
      setCancelling(false)
    }
  }

  async function access(index: number, open: boolean) {
    if (!receipt) return
    setError('')
    try {
      await (open ? api.openHistoryFrame(receipt.jobId, index) : api.revealHistoryVideo(receipt.jobId, index))
    } catch (failure) {
      setError(message(failure))
    }
  }

  return <details className="embedded-track-export history-frames">
    <summary onClick={event => { if (operation) event.preventDefault() }}><Icon name="video" tiny />导出视频画面</summary>
    <div className="embedded-track-body">
      {tracks.length > 1 && <label className="clip-edge-mode">视频轨道
        <select value={track} disabled={busy} onChange={event => { setTrack(Number(event.currentTarget.value)); setError('') }}>
          {tracks.map(item => <option key={item.index} value={item.index}>
            {item.title || '视频轨道 ' + (item.index + 1)}{item.width && item.height ? ` · ${item.width}×${item.height}` : ''}
          </option>)}
        </select>
      </label>}
      <ol className="history-frame-times" aria-label="画面时间点">
        {drafts.map((draft, index) => <li key={draft.id}>
          <label>时间点 {index + 1}
            <input type="text" placeholder="0:05.500" value={draft.value} disabled={busy}
              aria-invalid={Boolean(draft.value.trim() && !validTime(times[index]))}
              onChange={event => {
                const value = event.currentTarget.value
                setDrafts(previous => previous.map(item => item.id === draft.id ? { ...item, value } : item))
                setError('')
              }} />
          </label>
          <button className="secondary-button" type="button" aria-label={'预览时间点 ' + (index + 1)} disabled={busy || !validTime(times[index])}
            onClick={() => void showPreview(times[index])}>预览</button>
          <button className="icon-button" type="button" aria-label={'移除时间点 ' + (index + 1)} title="移除时间点" disabled={busy || drafts.length === 1}
            onClick={() => { setDrafts(previous => previous.filter(item => item.id !== draft.id)); setError('') }}><Icon name="x" tiny /></button>
        </li>)}
      </ol>
      {usablePreview && <figure className="history-frame-preview">
        <img src={usablePreview.src} alt={`视频在 ${formatClipTime(usablePreview.time)} 的画面`} />
        <figcaption>{formatClipTime(usablePreview.time)}</figcaption>
      </figure>}
      <div className="history-frame-tools">
        <button className="media-link-button" type="button" disabled={busy || drafts.length >= MAX_CLIP_RANGES} onClick={() => {
          setDrafts([...drafts, { id: nextId.current++, value: '' }])
          setError('')
        }}><Icon name="plus" tiny />添加时间点</button>
        {duration !== null && duration >= 0.006 && <button className="media-link-button" type="button"
          disabled={busy || drafts.length >= MAX_CLIP_RANGES} onClick={() =>
            addTimes(Array.from({ length: 6 }, (_, index) => duration * (index + 0.5) / 6))}>均匀添加 6 个点</button>}
      </div>
      {chapters.some(chapter => validTime(chapter.start)) && <details className="history-frame-chapters">
        <summary>从章节添加</summary>
        <ol className="chapter-list media-detail-list" aria-label="可添加画面的章节">
          {chapters.filter(chapter => validTime(chapter.start)).map((chapter, index) => {
            const selected = times.some(time => Math.round(time * 1000) === Math.round(chapter.start * 1000))
            return <li className="chapter-row" key={index}>
              <div><p title={chapter.title}>{chapter.title}</p><small>{formatClipTime(chapter.start)}</small></div>
              <button className="track-action" type="button" aria-label={'加入章节画面 ' + chapter.title}
                disabled={busy || selected || drafts.length >= MAX_CLIP_RANGES}
                onClick={() => addTimes([chapter.start])}>{selected ? '已加入' : '加入'}</button>
            </li>
          })}
        </ol>
      </details>}
      <div className="history-frame-options">
        <label className="clip-edge-mode">图片格式
          <select value={format} disabled={busy} onChange={event => setFormat(event.currentTarget.value as HistoryFrameFormat)}>
            <option value="png">PNG · 无损</option>
            <option value="jpg">JPG · 高质量</option>
            <option value="webp">WebP · 较小</option>
          </select>
        </label>
        <label className="clip-edge-mode">画面尺寸
          <select value={size} disabled={busy} onChange={event => setSize(event.currentTarget.value)}>
            <option value="">原尺寸</option>
            <option value="1920">长边最多 1920 像素</option>
            <option value="1280">长边最多 1280 像素</option>
            <option value="640">长边最多 640 像素</option>
          </select>
        </label>
      </div>
      {hdr && <p className="field-hint">这条轨道的 HDR 画面会转换为 SDR 图片。</p>}
      {invalidTimes && <p className="dialog-error" role="status">请填写视频结束前的时间，例如 0:05.500。</p>}
      {!invalidTimes && duplicateTimes && <p className="dialog-error" role="status">请去掉重复的时间点。</p>}
      {operation && <p className="field-hint" role="status">{operation.kind === 'preview' ? '正在预览画面…' : progress ?
        `正在保存${progress.current}（${progress.finished + 1} / ${progress.total}）` : '正在准备画面…'}</p>}
      <div className="embedded-track-actions">
        {operation && <button className="secondary-button" type="button" disabled={cancelling} onClick={() => void cancel()}>
          {cancelling ? '正在取消…' : operation.kind === 'preview' ? '取消预览' : '取消导出'}
        </button>}
        <button className="secondary-button" type="button" disabled={busy || invalidTimes || duplicateTimes || !times.length} onClick={() => void saveFrames()}>
          <Icon name="tray" tiny />保存 {times.length} 张画面
        </button>
      </div>
      {receipt && <div className="embedded-track-result">
        <p role="status" title={receipt.directory ?? undefined}>已保存 {receipt.results.filter(result => result.name).length} 张画面
          {receipt.cancelled && ' · 已停止剩余画面'}</p>
        <ol className="history-clip-results" aria-label="画面导出结果">
          {receipt.results.map(result => {
            const index = result.openIndex
            return <li key={result.time}>{formatClipTime(result.time)}{result.name && ' · ' + result.name}
              {result.error && <p className="dialog-error">{result.error}</p>}
              {index !== null && <div className="embedded-track-actions">
                <button type="button" className="media-link-button" disabled={busy} onClick={() => void access(index, true)}>打开图片</button>
                <button type="button" className="media-link-button" disabled={busy} onClick={() => void access(index, false)}>定位图片</button>
              </div>}
            </li>
          })}
        </ol>
      </div>}
      {error && <p className="dialog-error" role="alert">{error}</p>}
    </div>
  </details>
}
