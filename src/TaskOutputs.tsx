import { Fragment, lazy, Suspense, useEffect, useRef, useState } from 'react'
import { api, mediaIdentity, message, safeWebUrl } from './api'
import type { AttachmentRecoveryStatus, ClipRange, EnqueueResult, MediaItem, OutputFile, OutputReview, OutputTrack, PlaybackCompatibility, PreviewedSubtitleTrack, Task, TaskOutputs as Inventory } from './api'
import type { DownloadEditorContext } from './Inspector'
import { formatClipTime, matchRecordedSourceTracks } from './MediaDetails'
import { mediaTagFields } from './media-tags'
import { formatSize } from './size-limits'
import { extensionOf } from './subtitle-formats'
import { Icon, Modal } from './ui'
import { EmbeddedTrackExport } from './EmbeddedTrackExport'
import { EmbeddedSubtitlePreview } from './EmbeddedSubtitlePreview'
import { AddSubtitles } from './AddSubtitles'
import { SavedSubtitleVideo } from './SavedSubtitleVideo'
import { ChapterExport } from './ChapterExport'
import { EmbeddedSourceOutputReview, SourceOutputReview, type RestoreSourceTracks } from './SourceOutputReview'
import { SubtitleOutputReview } from './SubtitleOutputReview'
import { SubtitleTranslation } from './SubtitleTranslation'
import { SavedComments } from './SavedComments'
import { ReplayChatPanel } from './ReplayChatPanel'
import { ConvertHistoryVideo, PlaybackCompatibilityDialog } from './ConvertHistoryVideo'
import { HistoryClips, SubtitleClipDialog } from './HistoryClips'
import { HistoryTagEditor } from './HistoryTagEditor'
import { RelinkOutputs } from './RelinkOutputs'
import RecoverDownloadAttachments, { canRecoverDownloadAttachments } from './RecoverDownloadAttachments'
import { TaskDownloadVersions } from './TaskDownloadVersions'
import { describeAttachments, missingAttachmentNotice, taskDownloadSpec, taskStatuses } from './task-download-summary'
import { captionVersionTitles } from './transcription'
import type { CaptionVersionsView, TranscriptionSettingsValue } from './transcription'
import { fpsLabel } from './video-picture'
import type { RestoredSourceSelection } from './HistoryDownloadAgain'
import './task-outputs.css'

const HistoryTranscription = lazy(() => import('./HistoryTranscription'))
const HistoryFrames = lazy(() => import('./HistoryFrames'))
const HistoryDownloadAgain = lazy(() => import('./HistoryDownloadAgain'))

export type DownloadHistoryContext = {
  editorContext: DownloadEditorContext
  tasks: Task[]
  onOpenTask: (id: string) => void
  onPlanAdded: (result: EnqueueResult, planned: boolean) => void
}

const compatibilityIssues: Record<NonNullable<Task['mediaIssues']>[number], string> = {
  aspectRatio: '画面比例异常',
  dashAudio: '部分播放器可能无法打开此 DASH 音频',
  hlsContainer: 'HLS 容器或 AAC 时间戳可能异常',
  duplicateMoov: 'MP4 容器可能有重复的索引',
  timestamps: '媒体时间戳异常',
  duration: '媒体时长异常',
}

const kinds = {
  video: { label: '视频', icon: 'video' },
  audio: { label: '音频', icon: 'audio' },
  subtitle: { label: '字幕', icon: 'subs' },
  cover: { label: '封面', icon: 'pack' },
  details: { label: '来源信息', icon: 'link' },
  replayChat: { label: '回放聊天 · JSON', icon: 'list' },
  sourceFragments: { label: '原始分片 ZIP', icon: 'pack' },
  other: { label: '其他', icon: 'list' },
} as const

const reviews = {
  media: { title: '成品规格', action: '规格', aria: '查看规格 ' },
  subtitle: { title: '字幕预览', action: '预览', aria: '预览字幕 ' },
  source: { title: '来源资料', action: '查看资料', aria: '查看来源资料 ' },
  description: { title: '简介预览', action: '查看简介', aria: '查看简介 ' },
  replayChat: { title: '回放聊天', action: '查看聊天', aria: '查看聊天 ' },
} as const

const localFileTime = new Intl.DateTimeFormat('zh-CN', { dateStyle: 'medium', timeStyle: 'short' })

function MergeSources({ inputs, tasks, disabled, onOpen }: {
  inputs: string[]
  tasks: Task[]
  disabled: boolean
  onOpen: (id: string) => void
}) {
  return <details className="task-download-versions">
    <summary>查看合并来源 <span>{inputs.length} 项</span></summary>
    <ol className="task-download-version-list" aria-label="合并来源顺序">
      {inputs.map((id, index) => {
        const source = tasks.find(task => task.id === id)
        const position = `第 ${index + 1} 项`
        return <li className="task-download-version" key={id}>
          <div className="output-file-info">
            <strong>{source?.item.title ?? '找不到来源任务记录'}</strong>
            <small>{position}{source && <> · {source.status === 'done' ? taskDownloadSpec(source) : taskStatuses[source.status].label}
              {source.skippedFragments && <> · <span className="task-media-warning">有缺段提示</span></>}
            </>}</small>
          </div>
          {source && <button type="button" className="secondary-button" disabled={disabled}
            aria-label={`查看${position}来源 ${source.item.title}`} onClick={() => onOpen(id)}>查看来源</button>}
        </li>
      })}
    </ol>
  </details>
}

function ModifiedTime({ seconds }: { seconds?: number }) {
  if (seconds === undefined) return null
  const date = new Date(seconds * 1000)
  return Number.isFinite(date.getTime()) && <time dateTime={date.toISOString()}>修改时间 {localFileTime.format(date)}</time>
}

function transcriptionLabel(file: OutputFile) {
  if (!file.transcription) return
  if (file.kind === 'subtitle') return extensionOf(file.name) === 'TXT' ? '纯文字稿' : '独立字幕文件'
  if (isSoftSubtitleVideo(file)) return '软字幕视频 · 播放时可开关字幕'
  if (/ - 硬字幕(?: \(\d+\))?\.mp4$/i.test(file.name)) return '硬字幕视频 · 字幕固定在画面上'
  return '转写视频'
}

function isSoftSubtitleVideo(file: OutputFile) {
  return file.transcription === true && file.kind === 'video' && / - 软字幕(?: \(\d+\))*\.(?:mkv|mp4)$/i.test(file.name)
}

const outputSections = [
  ['primary', '主成品'],
  ['captions', '字幕与转写版本'],
  ['originals', '保留的原件'],
  ['other', '其他文件'],
] as const

function outputSection(file: OutputFile): typeof outputSections[number][0] {
  if (file.primary) return 'primary'
  if (file.transcription || file.kind === 'subtitle') return 'captions'
  if (file.editingSource || file.sourceTrack) return 'originals'
  return 'other'
}

function translationOrigin(file: OutputFile) {
  if (!file.translationSource) return
  return file.translationTrack === undefined ? `原字幕 · ${file.translationSource}` :
    `原视频 · ${file.translationSource} · 第 ${file.translationTrack + 1} 轨`
}

function FileRow({ file, disabled, showTime, showPrimary, onLocate, onReview, onPlay, onOpenCover }: {
  file: OutputFile
  disabled: boolean
  showTime: boolean
  showPrimary: boolean
  onLocate: () => void
  onReview: (button: HTMLButtonElement) => void
  onPlay: () => void
  onOpenCover?: () => void
}) {
  const { label, icon } = kinds[file.kind]
  const extension = file.kind === 'subtitle' || file.kind === 'audio' ? extensionOf(file.name) : undefined
  const review = file.review && reviews[file.review]
  const subtitleVideo = isSoftSubtitleVideo(file)
  const filename = file.name.slice(file.name.lastIndexOf('/') + 1)
  const translationLabel = file.bilingualTranslation ? '双语译文' : '简体中文译文'
  const translationSource = translationOrigin(file)
  return <li className="output-file">
    <span className="output-file-icon"><Icon name={icon} /></span>
    <div className="output-file-info">
      <strong title={file.name}>{filename}</strong>
      <small>{(file.translationSource ? translationLabel : transcriptionLabel(file)) ?? (file.editingSource ? '转换前媒体' : file.sourceTrack ?
        (file.kind === 'audio' ? '原始音轨' : '原始画面轨') : file.review === 'description' ? '简介' : label)}{extension && ' · ' + extension} · {formatSize(file.bytes)}
        {file.videoAudioTracks !== undefined && <> · <span className={file.videoAudioTracks === 0 ? 'task-media-warning' : undefined}>
          {file.videoAudioTracks === 0 ? '无音轨' : `${file.videoAudioTracks} 条音轨`}
        </span></>}{showPrimary && file.primary && ' · 主成品'}</small>
      {file.transcriptionOrigin && <small className="output-transcription-source">原文件 · {file.transcriptionOrigin.name}</small>}
      {translationSource && <small className="output-transcription-source">{translationSource}</small>}
      {showTime && file.modifiedAt !== undefined && <small><ModifiedTime seconds={file.modifiedAt} /></small>}
    </div>
    <div className="output-file-actions">
      {file.review === 'media' && <button className="secondary-button output-play-button" type="button"
        aria-label={'播放 ' + file.name} disabled={disabled} onClick={onPlay}><Icon name="play" tiny />播放</button>}
      {review && <button className="secondary-button" type="button"
        aria-label={(subtitleVideo ? '查看字幕与规格 ' : review.aria) + file.name} disabled={disabled}
        onClick={event => onReview(event.currentTarget)}>{subtitleVideo ? '字幕与规格' : review.action}</button>}
      {file.kind === 'cover' && onOpenCover && <button type="button" className="secondary-button"
        aria-label={'打开封面 ' + file.name} disabled={disabled} onClick={onOpenCover}>打开</button>}
      <button className="secondary-button" type="button" aria-label={'定位 ' + file.name} disabled={disabled} onClick={onLocate}>
        <Icon name="folder" tiny />定位
      </button>
    </div>
  </li>
}

function TrackRow({ track }: { track: OutputTrack }) {
  const fps = fpsLabel(track.averageFps)
  const summary = [
    track.codec?.toUpperCase(),
    track.width && track.height ? `${track.width} × ${track.height}` : null,
    fps && '平均 ' + fps,
    track.dynamicRange,
    track.channels ? track.channels + ' 声道' : null,
    track.language,
    track.title,
    track.default ? '默认' : null,
  ].filter(Boolean).join(' · ')
  return <li><strong>{kinds[track.kind].label} <small>#{track.index + 1}</small></strong>
    <span>{summary || '规格未知'}</span></li>
}

function ReviewContents({ taskId, item, file, onBack, locked, transcription, onTranscriptionConfigured, onExporting, onPlay, onRestoreTracks }: {
  taskId: string
  item: MediaItem
  file: OutputFile
  onBack: () => void
  locked: boolean
  transcription?: TranscriptionSettingsValue
  onTranscriptionConfigured: (settings: TranscriptionSettingsValue) => void
  onExporting: (busy: boolean) => void
  onPlay: (name: string) => Promise<void>
  onRestoreTracks?: RestoreSourceTracks
}) {
  const [result, setResult] = useState<OutputReview | null>(null)
  const [loading, setLoading] = useState(true)
  const [opening, setOpening] = useState<'play' | 'locate' | 'original'>()
  const [clipRange, setClipRange] = useState<ClipRange>()
  const [embeddedClip, setEmbeddedClip] = useState<{ range: ClipRange; track: PreviewedSubtitleTrack }>()
  const [readError, setReadError] = useState('')
  const [openError, setOpenError] = useState('')
  const back = useRef<HTMLButtonElement>(null)

  useEffect(() => {
    back.current?.focus()
    let current = true
    api.reviewTaskOutput(taskId, file.name).then(value => {
      if (current) setResult(value)
    }, failure => {
      if (current) setReadError(message(failure))
    }).finally(() => { if (current) setLoading(false) })
    return () => { current = false }
  }, [taskId, file.name])

  async function open(action: 'play' | 'locate' | 'original') {
    const name = action === 'original' ? file.transcriptionOrigin?.name : file.name
    if (!name) return
    setOpening(action)
    setOpenError('')
    try {
      if (action === 'locate') await api.revealTaskFile(taskId, name)
      else await onPlay(name)
    } catch (failure) {
      setOpenError(message(failure))
    } finally {
      setOpening(undefined)
    }
  }

  const audio = result?.kind === 'media' ? result.tracks.filter(track => track.kind === 'audio') : []
  const video = result?.kind === 'media' && file.kind === 'video' ? result.tracks.filter(track => track.kind === 'video') : []
  const subtitles = result?.kind === 'media' ? result.tracks.filter(track => track.kind === 'subtitle') : []
  const translationSource = translationOrigin(file)
  const origin = file.transcriptionOrigin
  return <>
    <p className="detail-name output-review-name">{file.name}</p>
    {file.modifiedAt !== undefined && <p className="detail-text"><ModifiedTime seconds={file.modifiedAt} /></p>}
    {loading && <p className="detail-text" role="status">正在读取成品…</p>}
    {readError && <p className="dialog-error" role="alert">{readError}</p>}
    {result?.kind === 'media' && <>
      <p className="output-review-summary">
        {result.duration !== null && `时长 ${formatClipTime(result.duration)} · `}
        {audio.length ? `${audio.length} 条音轨` : '无音轨'}
      </p>
      {subtitles.some(track => track.subtitleExport?.text) && <EmbeddedSubtitlePreview taskId={taskId}
        name={file.name} tracks={subtitles.filter(track => track.subtitleExport?.text)} locked={locked}
        expanded={isSoftSubtitleVideo(file)} onClip={audio.length || video.length ? (range, track) => setEmbeddedClip({ range, track }) : undefined} />}
      {embeddedClip && <SubtitleClipDialog taskId={taskId} name={file.name} range={embeddedClip.range}
        source={{ media: result, track: embeddedClip.track }} onClose={() => setEmbeddedClip(undefined)} />}
      <ul className="output-review-tracks" aria-label="成品轨道">
        {result.tracks.map(track => <TrackRow key={track.index} track={track} />)}
      </ul>
      {result.embeddedSource && <EmbeddedSourceOutputReview taskId={taskId} name={file.name}
        locked={locked} onBusyChange={onExporting} onRestoreTracks={onRestoreTracks} />}
      {result.canEditTags ? <HistoryTagEditor taskId={taskId} name={file.name} original={result.tags}
        locked={locked} onBusyChange={onExporting} /> : result.tags && <details className="output-review-tags">
        <summary>文件内的媒体标签</summary>
        <dl>{mediaTagFields.map(({ id, label }) => result.tags?.[id] && <Fragment key={id}>
          <dt>{id === 'date' ? '日期' : label}</dt>
          <dd>{result.tags[id]}</dd>
        </Fragment>)}</dl>
      </details>}
      {result.chapters && result.chapters.length > 0 && <details className="media-detail output-chapters">
        <summary><span><Icon name="list" tiny />成品章节 <small>{result.chapters.length}</small></span><Icon name="chevron" tiny /></summary>
        <ol className="chapter-list media-detail-list" aria-label="成品章节时间">
          {result.chapters.map((chapter, index) => <li className="chapter-row" key={`${chapter.start}:${index}`}><div>
            <p title={chapter.title}>{chapter.title}</p>
            <small>{formatClipTime(chapter.start)}{chapter.end !== null && ` – ${formatClipTime(chapter.end)}`}</small>
          </div></li>)}
        </ol>
        <ChapterExport chapters={result.chapters} duration={result.duration} source="file"
          name={(file.name.split(/[\\/]/).at(-1) ?? file.name).replace(/\.[^.]+$/, '')} locked={locked} onBusyChange={onExporting} />
      </details>}
      {video.length > 0 && <Suspense fallback={<p className="detail-text" role="status">正在加载画面工具…</p>}>
        <HistoryFrames taskId={taskId} name={file.name} duration={result.duration} chapters={result.chapters ?? []}
          tracks={video} locked={locked} onBusyChange={onExporting} />
      </Suspense>}
      {(video.length > 0 || audio.length > 0) &&
        <HistoryClips taskId={taskId} name={file.name} duration={result.duration} chapters={result.chapters ?? []}
          video={video.length > 0} audioTracks={audio}
          preferMkv={result.tracks.some(track => track.kind === 'video' && track.dynamicRange != null && track.dynamicRange !== 'SDR')}
          hasTextSubtitles={subtitles.some(track => track.subtitleExport?.text === true)}
          locked={locked} onBusyChange={onExporting} />}
      {file.kind === 'video' && result.tracks.some(track => track.kind === 'video') &&
        <ConvertHistoryVideo taskId={taskId} name={file.name} locked={locked} onBusyChange={onExporting}
          preferMkv={result.tracks.some(track => track.kind === 'video' && track.dynamicRange != null && track.dynamicRange !== 'SDR')} />}
      {audio.length > 0 && <Suspense fallback={<p className="detail-text" role="status">正在加载字幕工具…</p>}>
        <HistoryTranscription taskId={taskId} name={file.name} tracks={audio} hasVideo={video.length > 0} settings={transcription}
          locked={locked} onConfigured={onTranscriptionConfigured} onBusyChange={onExporting} />
      </Suspense>}
      <EmbeddedTrackExport taskId={taskId} name={file.name} kind="audio" tracks={audio}
        locked={locked} onBusyChange={onExporting} />
      <SubtitleTranslation taskId={taskId} name={file.name} locked={locked} tracks={subtitles} />
      <EmbeddedTrackExport taskId={taskId} name={file.name} kind="subtitle" tracks={subtitles}
        locked={locked} onBusyChange={onExporting} />
      {file.kind === 'video' && result.tracks.some(track => track.kind === 'video') && <AddSubtitles taskId={taskId}
        name={file.name} existing={subtitles}
        locked={locked} onBusyChange={onExporting} />}

    </>}
    {result?.kind === 'subtitle' && <>
      {translationSource && <p className="detail-text output-transcription-source" title={file.translationSource}>
        {file.bilingualTranslation && '双语译文 · '}{translationSource}
      </p>}
      {origin && <p className="detail-text output-transcription-source" title={origin.name}>
        原文件 · {origin.name}{!origin.verified && ' · 已变更或暂不可用'}
      </p>}
      <SubtitleOutputReview review={result} transcript={extensionOf(file.name) === 'TXT'}
        onClip={origin?.verified && !locked ? setClipRange : undefined} />
      {origin?.verified && origin.video && ['SRT', 'VTT', 'ASS', 'SSA'].includes(extensionOf(file.name) ?? '') &&
        <SavedSubtitleVideo taskId={taskId} original={origin.name} subtitle={file.name} locked={locked}
          hasTranscriptionAudio={origin.audioStream !== undefined} onPlay={onPlay} />}
      {!file.translationSource && ['SRT', 'VTT', 'ASS', 'SSA'].includes(extensionOf(file.name) ?? '') &&
        <SubtitleTranslation taskId={taskId} name={file.name} locked={locked} />}
      {origin?.verified && clipRange && <SubtitleClipDialog taskId={taskId} name={origin.name} source={{ subtitle: file.name }}
        range={clipRange} onClose={() => setClipRange(undefined)} />}
    </>}
    {(result?.kind === 'source' || result?.kind === 'description') && <SourceOutputReview review={result}
      locked={locked} onRestoreTracks={onRestoreTracks} />}
    {file.review === 'source' && !loading &&
      <SavedComments taskId={taskId} name={file.name} locked={locked} onBusyChange={onExporting} />}
    {result?.kind === 'replayChat' &&
      <ReplayChatPanel taskId={taskId} item={item} name={file.name} initialPage={result.page} locked={locked} onBusyChange={onExporting} />}
    {openError && <p className="dialog-error" role="alert">{openError}</p>}
    <div className="dialog-actions">
      <button ref={back} className="secondary-button" type="button" disabled={locked} onClick={onBack}>返回清单</button>
      {file.review === 'media' && <button className="primary-button" type="button" disabled={Boolean(opening) || locked} onClick={() => void open('play')}>
        <Icon name="play" tiny />{opening ? '正在打开…' : '用默认播放器打开'}
      </button>}
      {file.review === 'subtitle' && <button className="secondary-button" type="button" disabled={Boolean(opening) || locked} onClick={() => void open('locate')}>
        <Icon name="folder" tiny />{opening === 'locate' ? '正在定位…' : '定位文件'}
      </button>}
      {file.review === 'subtitle' && origin?.verified && <button className="secondary-button" type="button" disabled={Boolean(opening) || locked}
        onClick={() => void open('original')}><Icon name="play" tiny />{opening === 'original' ? '正在打开…' : '播放原文件'}</button>}
    </div>
  </>
}

export function TaskOutputs({ task, chooseFile, captionView, transcription, onTranscriptionConfigured, onClose, downloadHistory }: {
  task: Task
  chooseFile?: boolean
  captionView?: CaptionVersionsView
  transcription?: TranscriptionSettingsValue
  onTranscriptionConfigured: (settings: TranscriptionSettingsValue) => void
  onClose: () => void
  downloadHistory?: DownloadHistoryContext
}) {
  const [inventory, setInventory] = useState<Inventory | null>(null)
  const [refreshKey, setRefreshKey] = useState(0)
  const [loading, setLoading] = useState(true)
  const [working, setWorking] = useState(false)
  const [error, setError] = useState('')
  const [reviewing, setReviewing] = useState<{ file: OutputFile; id: string; item: MediaItem } | null>(null)
  const [compatibility, setCompatibility] = useState<{ id: string; source: PlaybackCompatibility }>()
  const [exporting, setExporting] = useState(false)
  const [showRelink, setShowRelink] = useState(false)
  const [relinking, setRelinking] = useState(false)
  const [repeating, setRepeating] = useState<{ restored?: RestoredSourceSelection }>()
  const [recoveringAttachments, setRecoveringAttachments] = useState(false)
  const [checkedRecovery, setCheckedRecovery] = useState<{ key: string; status: AttachmentRecoveryStatus }>()
  const reviewOrigin = useRef<HTMLButtonElement>(null)
  const translationCount = Object.keys(task.subtitleTranslations ?? {}).length
  const recoveryKey = !chooseFile && !captionView && !!task.missingAttachments?.length
    ? downloadHistory?.tasks.filter(candidate => candidate.status === 'done' &&
      candidate.attachmentRecoverySources?.includes(task.id))
      .map(candidate => JSON.stringify([candidate.id, candidate.outputPath, candidate.completedAt])).join('\n')
    : undefined
  const recoveryRequest = recoveryKey ? JSON.stringify([task.id, refreshKey, recoveryKey]) : undefined

  useEffect(() => {
    if (!reviewing) reviewOrigin.current?.focus()
  }, [reviewing])

  useEffect(() => {
    let current = true
    api.taskOutputs(task.id).then(result => {
      if (current) setInventory(result)
    }, failure => {
      if (current) {
        setInventory(null)
        setError(message(failure))
      }
    }).finally(() => { if (current) setLoading(false) })
    return () => { current = false }
  }, [task.id, task.transcriptionFiles?.length, translationCount, refreshKey])

  useEffect(() => {
    if (!recoveryRequest) return
    let current = true
    api.taskAttachmentRecoveryStatus(task.id).then(status => {
      if (current) setCheckedRecovery({ key: recoveryRequest, status })
    }, () => { if (current) setCheckedRecovery(undefined) })
    return () => { current = false }
  }, [task.id, recoveryRequest])

  function refresh(reason = '') {
    setError(reason)
    setLoading(true)
    setRefreshKey(previous => previous + 1)
  }

  async function runFileAction(action: () => Promise<void>) {
    setWorking(true)
    setError('')
    try {
      await action()
    } catch (failure) {
      refresh(message(failure))
    } finally {
      setWorking(false)
    }
  }

  async function play(name: string, id = task.id) {
    const outcome = await api.openTaskMedia(id, name)
    if (outcome.kind === 'compatibility') setCompatibility({ id, source: outcome })
  }

  const versionTitle = captionView && captionVersionTitles[captionView]
  const files = captionView ? inventory?.files.filter(file =>
    (captionView !== 'translation' && file.transcription) || (captionView !== 'transcription' && Boolean(file.translationSource))) :
    chooseFile ? inventory?.files.filter(file => file.review === 'media') : inventory?.files
  const sections = outputSections.flatMap(([id, label]) => {
    const matching = files?.filter(file => outputSection(file) === id)
    return matching?.length ? [{ id, label: chooseFile && id === 'captions' ? '转写版本' : label, files: matching }] : []
  })
  const showSections = !captionView && (sections.length > 1 || Boolean(chooseFile && inventory?.missingPrimary))
  const locked = exporting
  const canRelink = !loading && Boolean(inventory?.missingPrimary || (!inventory && error) || inventory?.files.length === 0)
  const canRepeat = downloadHistory && !chooseFile && !captionView && !task.batchMerge && safeWebUrl(task.item.url)
  const canRestoreTracks = canRepeat && reviewing?.id === task.id && (task.options.mode === 'video' ||
    task.options.mode === 'audio' || (task.options.mode === 'pack' && task.options.packVideo))
  const recovery = recoveryRequest && checkedRecovery?.key === recoveryRequest ? checkedRecovery.status : undefined
  const attachments = task.missingAttachments ?? []
  const remaining = attachments.filter(kind => !recovery?.complete.includes(kind))
  const recovered = attachments.filter(kind => recovery?.complete.includes(kind) ||
    (kind === 'subtitle' && recovery?.recoveredSubtitleTracks.length))
  const remainingTracks = remaining.includes('subtitle')
    ? recovery?.remainingSubtitleTracks.length ? recovery.remainingSubtitleTracks : task.missingSubtitleTracks
    : task.missingSubtitleTracks
  const remainingDescription = remaining.map(kind => describeAttachments(
    [kind], kind === 'embeddedSubtitles' ? task.missingSubtitleTracks : remainingTracks,
  )).join('、')
  const recoveryTask = recovered.length
    ? { ...task, missingAttachments: remaining, missingSubtitleTracks: remainingTracks }
    : task
  const canRecoverAttachments = canRepeat && canRecoverDownloadAttachments(recoveryTask)
  const showDownloadHistory = downloadHistory && !chooseFile && !captionView
  const inputs = task.batchMerge?.inputs

  const restoreTracks: RestoreSourceTracks = async (tracks, signal) => {
    if (tracks.some(track => track.kind === 'unknown')) {
      throw new Error('原记录缺少可核对的轨道信息。可返回成品清单，另存时重新选轨。')
    }
    const key = mediaIdentity(task.item)
    const report = await api.batchMediaDetails([{ ...task.item, isFlat: true }])
    if (signal.aborted) return
    const item = report.items.find(entry => mediaIdentity(entry) === key)
    if (!item) throw { message: report.warnings.join('\n') || '暂时无法读取当前来源的轨道。',
      rateLimitedUntil: report.rateLimited?.find(entry => entry.key === key)?.until }
    if (task.item.mediaId && task.item.mediaId !== item.mediaId) {
      throw new Error('来源返回了不同的作品，请核对原链接。')
    }
    const recipe = matchRecordedSourceTracks(item, tracks, task.options.mode === 'audio' ? 'audio' : 'video')
    setRepeating({ restored: { item, recipe, tracks } })
  }

  return <><Modal title={reviewing?.file.review ? reviews[reviewing.file.review].title : versionTitle ?? (chooseFile ? '选择播放文件' : '成品文件')}
    className="task-output-dialog" onClose={onClose} closeDisabled={locked || relinking}>
    {reviewing && <ReviewContents key={JSON.stringify([reviewing.id, reviewing.file.name])}
      file={reviewing.file} taskId={reviewing.id} item={reviewing.item} onBack={() => setReviewing(null)}
      locked={locked} transcription={transcription} onTranscriptionConfigured={onTranscriptionConfigured}
      onExporting={setExporting} onPlay={name => play(name, reviewing.id)}
      onRestoreTracks={canRestoreTracks ? restoreTracks : undefined} />}
    <div hidden={reviewing !== null}>
      <p className="detail-name">{task.item.title}</p>
      {task.skippedFragments && <p className="output-notice">{task.batchMerge
        ? '合并来源曾跳过缺失分片，成品可能缺少部分内容。'
        : '下载时跳过了无法取得的分片，成品可能缺少部分内容。'}</p>}
      {!!task.mediaIssues?.length && <p className="output-notice">媒体兼容性提示 · {task.mediaIssues.map(issue => compatibilityIssues[issue]).join('；')}</p>}
      {recovered.length > 0 ? <>
        <p className="output-recovered" role="status">已补齐{describeAttachments(recovered, recovery?.recoveredSubtitleTracks)}。</p>
        {!!recovery?.files?.length && <div className="output-list output-section recovered-output-list" aria-busy={working}>
          <ul aria-label="已补下载的文件">
            {recovery.files.map(({ taskId, file }) => <FileRow key={JSON.stringify([taskId, file.name])}
              file={file} disabled={working || relinking || locked} showTime={false} showPrimary={false}
              onPlay={() => void runFileAction(() => play(file.name, taskId))}
              onOpenCover={() => void runFileAction(() => api.openTaskCover(taskId, file.name))}
              onLocate={() => void runFileAction(() => api.revealTaskFile(taskId, file.name))}
              onReview={button => {
                reviewOrigin.current = button
                const item = downloadHistory?.tasks.find(candidate => candidate.id === taskId)?.item ?? task.item
                setReviewing({ file, id: taskId, item })
              }} />)}
          </ul>
        </div>}
        {remaining.length > 0 && <p className="output-notice">仍缺{remainingDescription}。</p>}
      </> : attachments.length > 0 && <p className="output-notice">
        {missingAttachmentNotice(attachments, task.missingSubtitleTracks)}。
      </p>}
      {canRecoverAttachments && <button type="button" className="media-link-button attachment-recovery-link"
        aria-haspopup="dialog" disabled={working || relinking || locked}
        onClick={() => setRecoveringAttachments(true)}>补下载附件</button>}
      {task.publicationTime?.issue === 'unavailable' && <p className="output-notice">未取得来源发布日期，文件采用保存时间。</p>}
      {task.publicationTime?.issue === 'couldNotSet' && <p className="output-notice">部分文件或目录未能设置发布日期。</p>}
      {inventory && <p className="output-directory" title={inventory.directory}>{inventory.directory}</p>}
      {inventory?.missingPrimary && <p className="output-notice">
        主成品有缺失。{chooseFile && !!files?.length && '可以播放下方仍可访问的文件。'}
      </p>}
      {chooseFile && files?.length === 0 && <p className="output-notice">没有可播放的音频或视频文件。</p>}
      {versionTitle && files?.length === 0 && <p className="output-notice">找不到{versionTitle}。请检查原文件夹。</p>}
      <div className="output-list" aria-busy={loading || working || relinking}>
        {sections.map(section => <section className="output-section" key={section.id}>
          {showSections && <h3>{section.label}</h3>}
          <ul aria-label={showSections ? section.label : versionTitle ?? '任务成品'}>
            {section.files.map(file => <FileRow key={file.name} file={file} disabled={working || loading || relinking}
              showTime={Boolean(task.options.advanced?.fileTime)} showPrimary={!showSections}
              onPlay={() => void runFileAction(() => play(file.name))}
              onOpenCover={() => void runFileAction(() => api.openTaskCover(task.id, file.name))}
              onLocate={() => void runFileAction(() => api.revealTaskFile(task.id, file.name))} onReview={button => {
                reviewOrigin.current = button
                setReviewing({ file, id: task.id, item: task.item })
              }} />)}
          </ul>
        </section>)}
      </div>
      {error && <p className="dialog-error" role="alert">{error}</p>}
      {showDownloadHistory && (inputs?.length
        ? <MergeSources inputs={inputs} tasks={downloadHistory.tasks} disabled={working || relinking || locked}
          onOpen={id => { onClose(); downloadHistory.onOpenTask(id) }} />
        : <TaskDownloadVersions task={task} tasks={downloadHistory.tasks} disabled={working || relinking || locked}
          onOpen={id => { onClose(); downloadHistory.onOpenTask(id) }} />)}
      {showRelink && <RelinkOutputs ids={[task.id]} single onBusy={setRelinking} onComplete={refresh} />}
      <div className="dialog-actions output-actions">
        <span role="status">{loading ? '正在读取成品…' : files ? `${files.length} 个文件` : ''}</span>
        {canRepeat && <button className="secondary-button" type="button" aria-haspopup="dialog"
          disabled={working || relinking || locked} onClick={() => setRepeating({})}>
          <Icon name="tray" tiny />{task.skippedFragments ? '尝试下载完整版本' : '另存下载版本'}
        </button>}
        {(canRelink || showRelink) && <button className="secondary-button" type="button" disabled={working || relinking}
          aria-expanded={showRelink} onClick={() => setShowRelink(previous => !previous)}>
          <Icon name="folder" tiny />{showRelink ? '收起关联选项' : '重新关联成品'}
        </button>}
        <button className="secondary-button" type="button" disabled={loading || working || relinking} onClick={() => refresh()}>
          <Icon name="retry" tiny />刷新
        </button>
      </div>
    </div>
  </Modal>
    {compatibility && <PlaybackCompatibilityDialog taskId={compatibility.id} source={compatibility.source} onClose={() => setCompatibility(undefined)} />}
    {recoveringAttachments && downloadHistory && <RecoverDownloadAttachments task={recoveryTask}
      onClose={() => setRecoveringAttachments(false)} onAdded={result => {
        downloadHistory.onPlanAdded(result, false)
        onClose()
      }} onOpenTask={id => {
        onClose()
        downloadHistory.onOpenTask(id)
      }} />}
    {repeating && downloadHistory && <Suspense fallback={<Modal title="另存下载版本" onClose={() => setRepeating(undefined)}>
      <p className="detail-text" role="status">正在打开下载选项…</p>
    </Modal>}>
      <HistoryDownloadAgain task={task} editorContext={downloadHistory.editorContext} restoredSelection={repeating.restored}
        onClose={() => setRepeating(undefined)} onPlanAdded={(result, planned) => {
          downloadHistory.onPlanAdded(result, planned)
          onClose()
        }} />
    </Suspense>}
  </>
}
