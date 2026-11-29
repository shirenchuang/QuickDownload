import { useEffect, useRef, useState } from 'react'
import { api, message } from './api'
import type { BatchFileProgress, Chapter, ClipRange, HistoryClipsReceipt, HistoryVideoFormat, OutputReview, OutputTrack, PreviewedSubtitleTrack } from './api'
import { AudioEncodingSelect } from './AudioEncodingSelect'
import { AudioLoudnessSelect } from './AudioLoudnessSelect'
import { audioExportFormats, supportsAudioQuality } from './audio-formats'
import type { AudioExportFormat, LoudnessTarget } from './audio-formats'
import { ClipRangeFields } from './ClipEditor'
import { draftRanges, isValidRange, MAX_CLIP_RANGES } from './clips'
import type { ClipDraft } from './clips'
import { historyJobId } from './history-operation'
import { formatClipTime } from './MediaDetails'
import { extensionOf } from './subtitle-formats'
import { Icon, Modal } from './ui'

export function HistoryClips({ taskId, name, duration, chapters, video, audioTracks, preferMkv, hasTextSubtitles,
  locked, initialRange, transcriptionVersion, embeddedTrack, onBusyChange }: {
  taskId: string
  name: string
  duration: number | null
  chapters: Chapter[]
  video: boolean
  audioTracks: OutputTrack[]
  preferMkv: boolean
  hasTextSubtitles: boolean
  locked: boolean
  initialRange?: ClipRange
  transcriptionVersion?: string
  embeddedTrack?: PreviewedSubtitleTrack
  onBusyChange: (busy: boolean) => void
}) {
  const [drafts, setDrafts] = useState<ClipDraft[]>(() => [{
    id: 0,
    start: initialRange ? formatClipTime(initialRange.start) : '',
    end: initialRange ? formatClipTime(initialRange.end) : '',
  }])
  const nextId = useRef(1)
  const [audio, setAudio] = useState(!video)
  const [format, setFormat] = useState<HistoryVideoFormat>(preferMkv ? 'mkv' : 'mp4')
  const [audioFormat, setAudioFormat] = useState<AudioExportFormat>('editingWav')
  const [audioTrack, setAudioTrack] = useState(() => (audioTracks.find(track => track.default) ?? audioTracks[0])?.index)
  const [encoding, setEncoding] = useState<{ bitrate: number; audioQuality?: number }>({ bitrate: 192 })
  const [loudness, setLoudness] = useState<LoudnessTarget>()
  const [subtitles, setSubtitles] = useState(hasTextSubtitles)
  const [includeTranscription, setIncludeTranscription] = useState(true)
  const [jobId, setJobId] = useState<string>()
  const [cancelling, setCancelling] = useState(false)
  const [progress, setProgress] = useState<BatchFileProgress>()
  const [receipt, setReceipt] = useState<(HistoryClipsReceipt & { jobId: string })>()
  const [error, setError] = useState('')
  const busy = locked || jobId !== undefined
  const fast = format === 'mkv'
  const canAlignTranscription = audio ? audioFormat !== 'original' : !fast
  const transcriptionExtension = transcriptionVersion && extensionOf(transcriptionVersion)
  const alignedExtension = embeddedTrack || transcriptionExtension === 'LRC' ? 'SRT' :
    transcriptionExtension && ['SRT', 'VTT', 'ASS'].includes(transcriptionExtension) ? transcriptionExtension : undefined
  const ranges = draftRanges(drafts)
  const invalid = ranges.some(range => !isValidRange(range) ||
    range.end - range.start < 0.000999999 || (duration !== null && range.end > duration + 0.001))

  function add(start = '', end = '') {
    if (busy) return
    const draft = { id: nextId.current++, start, end }
    setDrafts(previous => {
      const blank = previous.findIndex(item => !item.start.trim() && !item.end.trim())
      if ((start || end) && blank >= 0) return previous.map((item, index) => index === blank ? draft : item)
      return previous.length < MAX_CLIP_RANGES ? [...previous, draft] : previous
    })
    setError('')
  }

  async function exportClips() {
    if (busy || invalid || !ranges.length || (audio && audioTrack === undefined)) return
    const id = historyJobId()
    setError('')
    setProgress(undefined)
    setJobId(id)
    onBusyChange(true)
    try {
      const include = Boolean(alignedExtension && canAlignTranscription && includeTranscription)
      const subtitle = embeddedTrack ? { embeddedSubtitle: { track: embeddedTrack, include } } :
        transcriptionVersion ? { transcriptionVersion, includeTranscription: include } : undefined
      const result = audio && audioTrack !== undefined
        ? await api.exportHistoryAudioClips(taskId, name, ranges, { track: audioTrack, format: audioFormat, ...encoding, loudness }, id, setProgress, subtitle)
        : await api.exportHistoryClips(taskId, name, ranges, format, hasTextSubtitles && subtitles && !fast && !embeddedTrack, id, setProgress, subtitle)
      if (result) setReceipt({ ...result, jobId: id })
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

  async function access(index: number, play: boolean) {
    if (!receipt) return
    setError('')
    try {
      await (play ? api.openHistoryVideo(receipt.jobId, index) : api.revealHistoryVideo(receipt.jobId, index))
    } catch (failure) {
      setError(message(failure))
    }
  }

  return <details className="embedded-track-export history-clips" open={initialRange ? true : undefined}>
    <summary onClick={event => { if (jobId) event.preventDefault() }}><Icon name="clock" tiny />从成品截取片段</summary>
    <div className="embedded-track-body clip-editor">
      {video && audioTracks.length > 0 && <div className="mode-tabs history-clip-modes" role="group" aria-label="片段类型">
        {[false, true].map(value => <button className="mode-tab" type="button" key={String(value)}
          disabled={busy} aria-pressed={audio === value} onClick={() => {
            if (audio === value) return
            setAudio(value)
            setError('')
            setReceipt(undefined)
          }}><Icon name={value ? 'audio' : 'play'} tiny />{value ? '音频片段' : '视频片段'}</button>)}
      </div>}
      {chapters.length > 0 && <details className="history-clip-chapters">
        <summary>从章节添加范围</summary>
        <ol className="chapter-list media-detail-list" aria-label="可截取的章节">
          {chapters.map((chapter, index) => {
            const end = chapter.end ?? chapters[index + 1]?.start ?? duration
            const usable = end !== null && end > chapter.start
            const selected = usable && ranges.some(range => Math.abs(range.start - chapter.start) < 0.001 && Math.abs(range.end - end) < 0.001)
            return <li className="chapter-row" key={index}>
              <div><p title={chapter.title}>{chapter.title}</p><small>{formatClipTime(chapter.start)}{usable && ' – ' + formatClipTime(end)}</small></div>
              <button type="button" className="track-action" aria-label={'加入章节 ' + chapter.title} disabled={busy || !usable || selected || ranges.length >= MAX_CLIP_RANGES}
                onClick={() => { if (usable) add(formatClipTime(chapter.start), formatClipTime(end)) }}>{selected ? '已加入' : '加入'}</button>
            </li>
          })}
        </ol>
      </details>}
      <ClipRangeFields drafts={drafts} disabled={busy} onAdd={() => add()}
        onUpdate={(id, update) => setDrafts(previous => previous.map(draft => draft.id === id ? { ...draft, ...update } : draft))}
        onRemove={id => setDrafts(previous => previous.length === 1 ? [{ id, start: '', end: '' }] : previous.filter(draft => draft.id !== id))} />
      {audio ? <>
        <div className="embedded-track-controls history-clip-audio-controls">
          {audioTracks.length > 1 && <label>片段音轨
            <select aria-label="片段音轨" value={audioTrack} disabled={busy} onChange={event => setAudioTrack(Number(event.currentTarget.value))}>
              {audioTracks.map(track => <option key={track.index} value={track.index}>
                {['轨道 ' + (track.index + 1), track.language, track.title, track.default ? '默认' : null].filter(Boolean).join(' · ')}
              </option>)}
            </select>
          </label>}
          <label>音频格式
            <select aria-label="音频格式" value={audioFormat} disabled={busy} onChange={event => {
              const next = event.currentTarget.value as AudioExportFormat
              setAudioFormat(next)
              if (!supportsAudioQuality(next)) setEncoding(previous => ({ bitrate: previous.bitrate }))
              if (next === 'original') setLoudness(undefined)
            }}>
              {audioExportFormats.map(option => <option key={option.id} value={option.id}>{option.label}</option>)}
            </select>
          </label>
          <AudioEncodingSelect format={audioFormat} encoding={encoding} onChange={setEncoding} disabled={busy} />
          <AudioLoudnessSelect value={loudness} disabled={busy} onChange={value => {
            if (value && audioFormat === 'original') setAudioFormat('editingWav')
            setLoudness(value)
          }} />
        </div>
        <p className="field-hint">{audioFormat === 'original' ? '按音频帧快速截取，实际起止可能略有偏移。' :
          '按所填时间精确截取，并编码为选定格式。'}</p>
      </> : <>
        <label className="clip-edge-mode">片段格式
          <select value={format} disabled={busy} onChange={event => setFormat(event.currentTarget.value as HistoryVideoFormat)}>
            <option value="mp4">精确 · MP4（H.264 / AAC）</option>
            <option value="prores">精确 · ProRes MOV</option>
            <option value="mkv">快速 · MKV（保留编码）</option>
          </select>
        </label>
        <p className="field-hint">{fast ? '按关键帧截取，实际起止可能偏移。适合保留 HDR。' : '按输入时间截取并重新编码，适合 SDR 素材。'}</p>
      </>}
      {alignedExtension && <>
        <label className="checkline">
          <input type="checkbox" checked={includeTranscription && canAlignTranscription}
            disabled={busy || !canAlignTranscription} onChange={event => setIncludeTranscription(event.currentTarget.checked)} />
          <span>{embeddedTrack ? `同时保存第 ${embeddedTrack.index + 1} 轨字幕（SRT）` : `同时保存这版字幕（${alignedExtension}）`}</span>
        </label>
        {!canAlignTranscription && <p className="field-hint">切换到精确截取格式即可保存对齐字幕。</p>}
      </>}
      {!audio && hasTextSubtitles && !fast && !embeddedTrack && <label className="checkline">
        <input type="checkbox" checked={subtitles} disabled={busy} onChange={event => setSubtitles(event.currentTarget.checked)} />
        <span>{alignedExtension ? '另存原视频内嵌字幕（SRT）' : '为每个片段另存对齐的 SRT 字幕'}</span>
      </label>}
      {invalid && <p className="dialog-error" role="alert">请填写至少 0.001 秒且位于成品时长内的起止时间。</p>}
      {jobId && <p className="field-hint" role="status">{progress ? `正在处理${progress.current}（${progress.finished + 1} / ${progress.total}）` : '正在准备片段…'}</p>}
      <div className="embedded-track-actions">
        {jobId && <button className="secondary-button" type="button" disabled={cancelling} onClick={() => void cancel()}>
          {cancelling ? '正在取消…' : '取消截取'}
        </button>}
        <button className="secondary-button" type="button" disabled={busy || invalid || !ranges.length || (audio && audioTrack === undefined)} onClick={() => void exportClips()}>
          <Icon name="tray" tiny />{ranges.length ? `保存 ${ranges.length} 个片段` : '保存片段'}
        </button>
      </div>
      {receipt && <div className="embedded-track-result">
        <p role="status" title={receipt.directory ?? undefined}>
          已保存 {receipt.results.filter(result => result.name).length} 个片段{receipt.cancelled ? ' · 已取消剩余片段' : ''}
        </p>
        {receipt.warnings.map(warning => <p className="field-hint" key={warning}>{warning}</p>)}
        <ol className="history-clip-results" aria-label="片段导出结果">
          {receipt.results.map(result => {
            const index = result.openIndex
            return <li key={result.number}>
              <span title={result.name ?? undefined}>{result.name ?? `片段 ${result.number}`}{result.subtitles.length > 0 && ` · ${result.subtitles.length} 份字幕`}</span>
              {result.transcriptionMissing && <p className="field-hint">这段时间内没有所选字幕。</p>}
              {result.error && <p className="dialog-error">{result.error}</p>}
              {index !== null && <div className="embedded-track-actions">
                <button type="button" className="media-link-button" aria-label={`播放片段 ${result.number}`} disabled={busy}
                  onClick={() => void access(index, true)}><Icon name="play" tiny />播放</button>
                <button type="button" className="media-link-button" aria-label={`定位片段 ${result.number}`} disabled={busy}
                  onClick={() => void access(index, false)}><Icon name="folder" tiny />定位</button>
              </div>}
            </li>
          })}
        </ol>
      </div>}
      {error && <p className="dialog-error" role="alert">{error}</p>}
    </div>
  </details>
}

type ReviewedMedia = Extract<OutputReview, { kind: 'media' }>

export function SubtitleClipDialog({ taskId, name, source, range, onClose }: {
  taskId: string
  name: string
  source: { subtitle: string } | { media: ReviewedMedia; track: PreviewedSubtitleTrack }
  range: ClipRange
  onClose: () => void
}) {
  const reviewedMedia = 'media' in source ? source.media : undefined
  const [loadedMedia, setMedia] = useState<ReviewedMedia>()
  const media = reviewedMedia ?? loadedMedia
  const [error, setError] = useState('')
  const [busy, setBusy] = useState(false)
  useEffect(() => {
    if (reviewedMedia) return
    let current = true
    api.reviewTaskOutput(taskId, name).then(result => {
      if (!current) return
      if (result.kind === 'media') setMedia(result)
      else setError('无法读取字幕对应的音视频。')
    }, failure => { if (current) setError(message(failure)) })
    return () => { current = false }
  }, [taskId, name, reviewedMedia])
  const audio = media?.tracks.filter(track => track.kind === 'audio') ?? []
  const video = media?.tracks.filter(track => track.kind === 'video') ?? []
  return <Modal title="截取字幕对应片段" closeDisabled={busy} onClose={onClose}>
    <p className="detail-name output-review-name">{name}</p>
    {error ? <p className="dialog-error" role="alert">{error}</p> : !media ?
      <p className="detail-text" role="status">正在读取原文件…</p> :
      audio.length || video.length ? <HistoryClips taskId={taskId} name={name} duration={media.duration}
        chapters={media.chapters ?? []} video={video.length > 0} audioTracks={audio}
        preferMkv={video.some(track => track.dynamicRange != null && track.dynamicRange !== 'SDR')}
        hasTextSubtitles={media.tracks.some(track => track.kind === 'subtitle' && track.subtitleExport?.text === true)}
        initialRange={range} transcriptionVersion={'subtitle' in source ? source.subtitle : undefined}
        embeddedTrack={'track' in source ? source.track : undefined} locked={false} onBusyChange={setBusy} /> :
        <p className="dialog-error" role="alert">原文件中没有可截取的音视频轨道。</p>}
    <div className="dialog-actions">
      <button type="button" className="secondary-button" disabled={busy} onClick={onClose}>返回字幕</button>
    </div>
  </Modal>
}
