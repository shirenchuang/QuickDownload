import { lazy, Suspense, useEffect, useMemo, useState } from 'react'
import type { ReactNode, Ref } from 'react'
import { api, message } from './api'
import { isActiveTranscriptionJob, useBackgroundTranscription } from './BackgroundTranscription'
import type { DownloadBatch, GuidedRetryRequest, GuidedRetryResult, PlaybackCompatibility, QueueSelectionAction, Task, TaskAction } from './api'
import { formatSize } from './size-limits'
import { HistoryExport } from './HistoryExport'
import { displaySchedule, EditSchedule } from './SchedulePicker'
import { RestartDownloadDialog } from './RestartDownloadDialog'
import { TaskOutputs } from './TaskOutputs'
import type { DownloadHistoryContext } from './TaskOutputs'
import { SavedDownloadVersionsDialog, TaskDownloadVersions } from './TaskDownloadVersions'
import { missingAttachmentNotice, taskDownloadSpec, taskStatuses } from './task-download-summary'
import { PlaybackCompatibilityDialog } from './ConvertHistoryVideo'
import { RelinkOutputs } from './RelinkOutputs'
import { TaskPages } from './TaskPages'
import { automaticTranscriptionLabel, captionVersionTitles, hardCaptionProgressLabel, isAutomaticTranscriptionResumable, isTranscribableTask, taskCaptionView } from './transcription'
import type { CaptionVersionsView, TranscriptionSettingsValue } from './transcription'
import { clipRanges } from './clips'
import { ActionMenu, formatDuration, formatSpeed, Icon, MediaThumbnail, Modal, Platform } from './ui'
import { belongsToSubscription, canMoveTask, canRestartTask, indexCompletedDownloads, needsTaskAttention } from './task-origin'
import { isLiveCandidate, mayWaitForLiveStart, scheduledBroadcastTime } from './live-recording'
import type { DownloadPreset } from './Presets'

const HistoryMerge = lazy(() => import('./HistoryMerge').then(module => ({ default: module.HistoryMerge })))
const BatchTranscriptionDialog = lazy(() => import('./BatchTranscriptionDialog'))
const BatchSubtitleTranslation = lazy(() => import('./BatchSubtitleTranslation'))
const BatchVideoConversion = lazy(() => import('./BatchVideoConversion'))
const BatchTrackExport = lazy(() => import('./BatchTrackExport'))
const BatchMediaTags = lazy(() => import('./BatchMediaTags'))
const HistoryDelivery = lazy(() => import('./HistoryDelivery'))
const HistoryPlaylist = lazy(() => import('./HistoryPlaylist'))
const BatchRetryDialog = lazy(() => import('./BatchRetryDialog'))
const PendingPresetDialog = lazy(() => import('./PendingPresetDialog'))
const QueuedTranscriptionDialog = lazy(() => import('./QueuedTranscriptionDialog'))

export function activeSiteLimit(task: Task, now: number) {
  return !task.publishPending && task.rateLimitedUntil != null && task.rateLimitedUntil > now ? task.rateLimitedUntil : undefined
}

function activeNetworkRetry(task: Task, now: number) {
  return !task.publishPending && task.status === 'waiting' && task.networkRetry && task.networkRetry.at > now ? task.networkRetry : undefined
}

const filters = [
  { id: 'all', label: '全部', matches: (_task: Task) => true },
  { id: 'active', label: '进行中', matches: (task: Task) => task.status === 'downloading' || task.status === 'processing' },
  { id: 'waiting', label: '待下载', matches: (task: Task) => task.status === 'waiting' || task.status === 'paused' },
  { id: 'recovery', label: '等待恢复', matches: (task: Task, now: number) => task.status === 'waiting' && Boolean(
    task.waitingForDestination || task.waitingForSiteRecovery || activeSiteLimit(task, now) || activeNetworkRetry(task, now),
  ) },
  { id: 'attention', label: '需处理', matches: needsTaskAttention },
  { id: 'archived', label: '归档跳过', matches: (task: Task) => task.status === 'archived' },
  { id: 'done', label: '已完成', matches: (task: Task) => task.status === 'done' },
] as const

export type Filter = typeof filters[number]['id']

type Props = {
  tasks: Task[]
  busy: ReadonlySet<string>
  onAction: (id: string, action: TaskAction) => void
  onError: (task: Task) => void
  onRestart?: (task: Task) => void
  onReveal: (id: string) => void
}

type SearchProps = { query: string; onQuery: (query: string) => void; searchRef: Ref<HTMLInputElement> }

type CompletionProps = {
  transcription?: TranscriptionSettingsValue
  transcriptionAvailable: boolean
  onTranscriptionConfigured: (settings: TranscriptionSettingsValue) => void
  onPlayError: (error: string) => void
  downloadHistory?: DownloadHistoryContext
}

export function batchPauseReason(batch: DownloadBatch) {
  if (batch.archiveBoundary !== undefined) return `遇到归档「${batch.archiveBoundary}」`
  if (batch.filterBoundary !== undefined) return `「${batch.filterBoundary}」未通过下载筛选`
  if (batch.successLimit !== undefined && (batch.completed ?? 0) >= batch.successLimit) return `已完成 ${batch.completed} 项，达到本轮上限`
  if (batch.failureLimit !== undefined && batch.failures >= batch.failureLimit) return `累计失败 ${batch.failures} 次`
}

function taskSearchMatcher(query: string) {
  const normalized = (text: string) => text.normalize('NFKC').toLocaleLowerCase()
  const terms = normalized(query).trim().split(/\s+/).filter(Boolean)
  return (task: Task) => {
    if (!terms.length) return true
    const fields = [task.item.title, task.item.author, task.item.source, task.item.url, task.item.license, task.outputPath, taskDownloadSpec(task),
      ...(task.subscriptionOrigins ?? []).map(origin => origin.name)]
    const text = normalized(fields.filter(Boolean).join(' '))
    return terms.every(term => text.includes(term))
  }
}

function useQueueClock(tasks: Task[]) {
  const [, tick] = useState(0)
  const now = Date.now() / 1000
  useEffect(() => {
    let next = Infinity
    for (const task of tasks) {
      const deadlines = task.status === 'waiting' ? [task.scheduledAt, task.rateLimitedUntil, task.networkRetry?.at] :
        task.status === 'paused' || task.siteLimitRetryAvailable ? [task.rateLimitedUntil] : []
      for (const at of deadlines) {
        if (at != null && at > now) next = Math.min(next, at)
      }
    }
    if (!Number.isFinite(next)) return
    const timer = window.setTimeout(() => tick(value => value + 1), Math.min(60_000, Math.ceil(next * 1000 - Date.now())))
    return () => window.clearTimeout(timer)
  }, [tasks, now])
  return now
}

function completedFirst(tasks: Task[]) {
  return tasks.slice().reverse().sort((a, b) => (b.completedAt ?? 0) - (a.completedAt ?? 0))
}

function TaskSearch({ label, query, onQuery, searchRef }: SearchProps & { label: string }) {
  return <label className="task-search">
    <Icon name="search" />
    <input ref={searchRef} type="search" aria-label={label} aria-keyshortcuts="Meta+K Control+K" placeholder={label} value={query}
      onChange={event => onQuery(event.target.value)} autoComplete="off" />
  </label>
}

function TaskEmpty({ view, intakeActive = false }: { view: 'queue' | 'history'; intakeActive?: boolean }) {
  const queue = view === 'queue'
  return <div className="task-empty-state">
    <span className="task-empty-icon"><Icon name={queue ? 'tray' : 'history'} /></span>
    <strong>{queue ? '还没有下载任务' : '还没有下载记录'}</strong>
    {(!queue || !intakeActive) && <p>{queue ? '粘贴链接或分享文字，解析后选择下载内容。' : '下载完成后，可以在这里播放、定位或导出成品。'}</p>}
  </div>
}

function processingLabel(task: Task) {
  if (task.batchMerge) return '合并中'
  if (task.recordingSeconds != null) return '正在保存录制'
  if (task.downloadStep?.kind === 'merging') return '正在合并音画'
  switch (task.options.mode) {
    case 'video': return '处理视频'
    case 'audio': return '处理音频'
    case 'subs': return '处理字幕'
    case 'pack': return '整理素材'
  }
}

function canPauseSelection(task: Task) {
  if (task.status === 'waiting') return true
  if (task.batchMerge && (task.status === 'processing' || task.status === 'downloading')) return true
  if (task.status !== 'downloading' || task.recordingSeconds != null) return false
  const { options, item } = task
  const live = options.recordLive || isLiveCandidate(item) ||
    (options.advanced?.waitForVideo != null && mayWaitForLiveStart(item))
  const hasMedia = options.mode === 'video' || options.mode === 'audio' || (options.mode === 'pack' && options.packVideo)
  return !(live && hasMedia && clipRanges(options).length === 0)
}

const selectionActions: { kind: QueueSelectionAction['kind']; label: string; matches: (task: Task) => boolean }[] = [
  { kind: 'pause', label: '暂停', matches: canPauseSelection },
  { kind: 'resume', label: '继续', matches: task => task.status === 'paused' },
  { kind: 'retry', label: '重试', matches: task => task.status === 'failed' },
  { kind: 'restartFromStart', label: '从头下载', matches: canRestartTask },
  { kind: 'schedule', label: '设置开始时间', matches: task => task.status === 'waiting' },
  { kind: 'clearSchedule', label: '取消定时', matches: task => task.status === 'waiting' && task.scheduledAt != null },
]

function canChangePreset(task: Task) {
  return task.status !== 'failed' && canMoveTask(task) && !task.batchMerge && !task.publishPending && task.recordingSeconds == null
}

function canConfigureQueuedTranscription(task: Task) {
  return (!task.automaticTranscription || task.automaticTranscription.kind === 'cancelled') &&
    (task.options.mode === 'video' || task.options.mode === 'audio' || (task.options.mode === 'pack' && task.options.packVideo)) &&
    ['waiting', 'paused', 'downloading', 'processing', 'limited'].includes(task.status)
}

const networkRetryLabels = { connection: '连接中断', timeout: '连接超时', serviceUnavailable: '服务暂不可用' }
const downloadParts = { video: '画面', audio: '声音', subtitle: '字幕', track: '分轨' }

export function TaskCard({ task, busy, onAction, onError, onRestart, onReveal, onOutputs, onPlay, onTranscribe, onMove, onChangePreset, onConfigureTranscription, opening, playDisabled, planned, canPrioritize, onEditSchedule, limitedUntil, retry, batchStopped, queuePaused, pendingMergeInputs = 0, selection, transcriptionStatus, onTranscriptionProgress, captionVersions, onSavedVersions }:
  Omit<Props, 'tasks' | 'busy'> & {
    task: Task; busy: boolean; planned?: boolean; canPrioritize?: boolean; onEditSchedule?: () => void;
    onOutputs?: () => void; onPlay?: () => void; onTranscribe?: () => void; opening?: boolean; playDisabled?: boolean; pendingMergeInputs?: number
    transcriptionStatus?: string; onTranscriptionProgress?: () => void; captionVersions?: { view: CaptionVersionsView; open: () => void }
    onSavedVersions?: () => void
    onMove?: () => void; onChangePreset?: () => void; onConfigureTranscription?: () => void
    limitedUntil?: number; selection?: { checked: boolean; onChange: (checked: boolean) => void }
    retry?: Task['networkRetry']
    batchStopped?: boolean
    queuePaused?: boolean
  }) {
  const { label, tint } = taskStatuses[task.status]
  const badge = taskStatuses[task.status]
  const transferring = task.status === 'downloading'
  const recording = transferring && task.recordingSeconds != null
  const nextLiveCheckAt = transferring && !recording ? task.nextLiveCheckAt : undefined
  const checkingLiveStart = nextLiveCheckAt != null || (transferring && !recording && !task.downloadStep &&
    task.item.liveStatus !== 'is_live' && mayWaitForLiveStart(task.item) && task.options.advanced?.waitForVideo != null)
  const scheduledLiveAt = scheduledBroadcastTime(task.item)
  const recordingLimit = task.options.liveLimitSeconds ? formatDuration(task.options.liveLimitSeconds) : undefined
  const merging = task.status === 'processing' && Boolean(task.batchMerge)
  const waitingForSite = task.status === 'waiting' && limitedUntil !== undefined
  const failed = task.status === 'failed'
  const siteRetry = failed && task.siteLimitRetryAvailable
  const moveFailed = failed && !selection && task.failureSummary?.storageRecovery && onMove
  const waitingForDestination = task.status === 'waiting' && task.waitingForDestination
  const waitingForSiteRecovery = task.status === 'waiting' && !waitingForSite && !waitingForDestination && task.waitingForSiteRecovery
  const waitingForSiteSlot = task.status === 'waiting' && !batchStopped && !planned && !waitingForSite && !waitingForSiteRecovery &&
    !waitingForDestination && !retry && task.waitingForSiteDownloadLimit
  const heldByQueue = task.status === 'waiting' && queuePaused && !batchStopped &&
    !waitingForDestination && !waitingForSite && !waitingForSiteRecovery && !retry
  const resumeScope = batchStopped && queuePaused ? '队列和批次' : batchStopped ? '批次' : queuePaused ? '队列' : null
  const retryAt = retry && Math.max(retry.at, task.scheduledAt ?? 0)
  const progress = task.progress === null ? null : Math.min(100, Math.max(0, task.progress))
  const step = task.downloadStep
  const part = step && step.kind !== 'merging' ? downloadParts[step.kind] : ''
  const track = part && step?.track ? `第 ${step.track.index}/${step.track.total} 轨` : ''
  const progressBeforeWait = task.publishPending ? '成品已暂存，等待保存' :
    progress != null && progress >= 1 ? `上次${part}下载进度 ${Math.floor(progress)}%${track ? ' · ' + track : ''}` : null
  const canRemove = task.status === 'waiting' || task.status === 'paused' || task.status === 'failed' || task.status === 'archived' || task.status === 'limited' || task.status === 'filtered'
  const proceed = task.sizeResult?.scope === 'output' ? '仍然保存成品' : '忽略大小限制并重试'
  const name = task.item.title
  const subscriptionNames = task.subscriptionOrigins?.map(origin => origin.name).join('、')
  const checkedAudio = task.status === 'done' ? Object.values(task.videoAudio ?? {}) : []
  const silentVideos = checkedAudio.filter(file => file.tracks === 0).length
  return (
    <article className={'task-card' + (transferring ? ' transferring' : '')} data-status={task.status}
      data-selected={selection?.checked}>
      <div className="task-picture">
        <MediaThumbnail item={task.item} />
        {selection && <label className="queue-task-select">
          <input type="checkbox" checked={selection.checked} disabled={busy} aria-label={'勾选 ' + name}
            onChange={event => selection.onChange(event.target.checked)} />
        </label>}
      </div>
      <div className="task-main">
        <h2 className="task-title" title={name}>{onOutputs ? <button className="task-details-button" type="button"
          aria-label={'查看详情 ' + name} onClick={onOutputs}>{name}</button> : name}</h2>
        <div className="task-meta">
          {!task.batchMerge && <><Platform source={task.item.source} /><span aria-hidden="true">·</span></>}
          <span className="outspec">{taskDownloadSpec(task)}</span>
          {silentVideos > 0 && <span className="task-media-warning" title="下载完成时检测的音轨">
            {checkedAudio.length === 1 ? '无音轨' : `${silentVideos} 个视频无音轨`}
          </span>}
          {task.status === 'done' && !!task.mediaIssues?.length && <span>有兼容性提示</span>}
          {task.status === 'done' && !!task.missingAttachments?.length && <span className="task-media-warning">
            {missingAttachmentNotice(task.missingAttachments, task.missingSubtitleTracks)}
          </span>}
          {task.status === 'done' && task.skippedFragments && <span className="task-media-warning">
            {task.batchMerge ? '合并来源有缺段提示' : '已跳过缺失分片'}
          </span>}
          {subscriptionNames && <span className="task-subscription-name" title={subscriptionNames}>订阅 · {subscriptionNames}</span>}
          {pendingMergeInputs > 0 && (task.status === 'waiting' || task.status === 'paused') &&
            <><span aria-hidden="true">·</span><span>待完成 {pendingMergeInputs} 项输入</span></>}
          {task.status === 'done' && task.completedAt != null && <>
            <span aria-hidden="true">·</span>
            <time dateTime={new Date(task.completedAt * 1000).toISOString()}>完成于 {displaySchedule(task.completedAt)}</time>
          </>}
          {transcriptionStatus && <button type="button" className="media-link-button task-transcription-link"
            aria-label={transcriptionStatus + ' ' + name} onClick={onTranscriptionProgress}>{transcriptionStatus}</button>}
          {captionVersions && <button type="button" className="media-link-button task-transcription-link" aria-haspopup="dialog"
            aria-label={captionVersionTitles[captionVersions.view] + ' ' + name}
            onClick={captionVersions.open}>{captionVersionTitles[captionVersions.view]}</button>}
          {onSavedVersions && <button type="button" className="media-link-button task-saved-versions-link"
            aria-haspopup="dialog" aria-label={'查看已下载版本 ' + name} onClick={onSavedVersions}>
            已下载版本
          </button>}
        </div>
      </div>
      <div className="task-actions">
        <span className="task-badge" data-color={checkingLiveStart || waitingForDestination || waitingForSite || siteRetry || waitingForSiteRecovery || retry || batchStopped || heldByQueue ? 'amber' : tint}>
          {checkingLiveStart ? <Icon name="clock" /> : batchStopped || heldByQueue ? <Icon name="pause" /> : waitingForDestination ? <Icon name="folder" /> : 'icon' in badge && <Icon name={badge.icon} />}
          {recording ? '录制中' : nextLiveCheckAt != null ? '等待下次检查' : checkingLiveStart ? '检查开播' : batchStopped ? '批次暂停' : waitingForDestination ? '等待保存位置' : waitingForSite || siteRetry ? '站点限流' :
            waitingForSiteRecovery ? '等待站点恢复' : retry ? '等待网络重试' : heldByQueue ? '队列已暂停' : planned ? '已计划' :
            waitingForSiteSlot ? '等待同站下载' : task.status === 'processing' ? processingLabel(task) :
            transferring && part ? '下载' + part :
            task.batchMerge && task.status === 'failed' ? '合并失败' : label}
        </span>
        {recording && <button type="button" className="secondary-button finish-recording" aria-label={'结束并保存 ' + name}
          disabled={busy} onClick={() => onAction(task.id, 'finish_recording')}>结束并保存</button>}
        {((transferring && !recording) || merging || task.status === 'waiting') && <button type="button" className="icon-button" title="暂停此任务" aria-label={'暂停 ' + name} disabled={busy} onClick={() => onAction(task.id, 'pause')}><Icon name="pause" /></button>}
        {task.status === 'paused' && <button type="button" className="icon-button" title="继续" aria-label={'继续 ' + name} disabled={busy} onClick={() => onAction(task.id, 'resume')}><Icon name="play" /></button>}
        {task.status === 'paused' && onRestart && canRestartTask(task) && <button type="button" className="icon-button"
          title="从头下载" aria-label={'从头下载 ' + name} disabled={busy} onClick={() => onRestart(task)}><Icon name="retry" /></button>}
        {planned && <button type="button" className="icon-button" title="立即排队" aria-label={'立即排队 ' + name} disabled={busy}
          onClick={() => onAction(task.id, 'start_now')}><Icon name="play" /></button>}
        {canPrioritize && <button type="button" className="icon-button prioritize-button" title="置顶等待任务" aria-label={'置顶 ' + name} disabled={busy}
          onClick={() => onAction(task.id, 'prioritize')}><Icon name="arrow" /></button>}
        {task.status === 'filtered' && <button type="button" className="icon-button" title="查看筛选结果" aria-label={'查看筛选结果 ' + name}
          disabled={busy} onClick={() => onError(task)}><Icon name="list" /></button>}
        {task.status === 'archived' && <button type="button" className="icon-button" title="忽略归档并重新下载" aria-label={'忽略归档并重新下载 ' + name}
          disabled={busy} onClick={() => onAction(task.id, 'retry_archived')}><Icon name="retry" /></button>}
        {task.status === 'limited' && <button type="button" className="icon-button" title={proceed} aria-label={proceed + ' ' + name}
          disabled={busy} onClick={() => onAction(task.id, 'retry_limited')}><Icon name={task.sizeResult?.scope === 'output' ? 'check' : 'retry'} /></button>}
        {onPlay && <button type="button" className="secondary-button task-play-button" title="播放下载成品"
          aria-label={'播放 ' + name} disabled={busy || playDisabled} onClick={onPlay}>
          <Icon name="play" />{opening ? '正在打开…' : '播放'}
        </button>}
        {onTranscribe && <button type="button" className="secondary-button task-transcribe-button"
          aria-label={'转写 ' + name} disabled={busy} onClick={onTranscribe}><Icon name="subs" />转写</button>}
        {task.status === 'done' && <button type="button" className="icon-button" title="在文件管理器中显示" aria-label={'查看文件 ' + name} disabled={busy} onClick={() => onReveal(task.id)}><Icon name="folder" /></button>}
        {onMove && !waitingForDestination && !moveFailed && <button type="button" className="icon-button" title="更换保存位置"
          aria-label={'更换保存位置 ' + name} disabled={busy} onClick={onMove}><Icon name="folder" /></button>}
        {onChangePreset && <button type="button" className="icon-button" title="更换下载方案"
          aria-label={'更换下载方案 ' + name} disabled={busy} onClick={onChangePreset}><Icon name="settings" /></button>}
        {onConfigureTranscription && <button type="button" className="icon-button" title="设置下载后转写"
          aria-label={'设置下载后转写 ' + name} disabled={busy} onClick={onConfigureTranscription}><Icon name="subs" /></button>}
        {canRemove && <button type="button" className="icon-button" title="移出队列" aria-label={'移出队列 ' + name} disabled={busy} onClick={() => onAction(task.id, 'remove')}><Icon name="x" /></button>}
      </div>
      {(recording || (task.status === 'done' && task.recordingSeconds != null)) &&
        <div className="recording-duration">{task.status === 'done' ? '录制时长 ' : '已录制 '}{formatDuration(task.recordingSeconds!)}
          {recording && recordingLimit && ` / ${recordingLimit}`}</div>}
      {!recording && (transferring || task.status === 'waiting') && recordingLimit &&
        <div className="recording-duration">录到 {recordingLimit} 自动保存</div>}
      {nextLiveCheckAt != null && <div className="task-schedule">
        <span>下次检查开播 <time dateTime={new Date(nextLiveCheckAt * 1000).toISOString()}>
          {displaySchedule(nextLiveCheckAt, true)}</time></span>
      </div>}
      {(task.status === 'waiting' || task.status === 'paused') && progressBeforeWait &&
        <div className="task-held-progress">{progressBeforeWait}</div>}
      {(task.status === 'waiting' || task.status === 'paused') && task.scheduledAt != null &&
        <div className="task-schedule">
          <span>计划开始 <time dateTime={new Date(task.scheduledAt * 1000).toISOString()}>{displaySchedule(task.scheduledAt)}</time>
            {task.status === 'paused' && ' · 继续任务后生效'}</span>
          {scheduledLiveAt !== undefined && <span>来源预计开播{' '}
            <time dateTime={new Date(scheduledLiveAt * 1000).toISOString()}>{displaySchedule(scheduledLiveAt)}</time></span>}
          {planned && <button type="button" className="media-link-button" disabled={busy} onClick={onEditSchedule}
            aria-label={'修改计划开始时间 ' + name}>修改时间</button>}
        </div>}
      {!failed && limitedUntil !== undefined && <div className="task-rate-limit">
        <Icon name="clock" tiny />
        <span>站点限流等待至 <time dateTime={new Date(limitedUntil * 1000).toISOString()}>{displaySchedule(limitedUntil)}</time>
          {waitingForSite && resumeScope ? `，还需继续${resumeScope}` : waitingForSite && task.rateLimitRetryUsed ? '，已安排自动重试' : ''}</span>
      </div>}
      {failed && <div className="task-failure">
        <span>{task.failureSummary?.reason ?? (siteRetry ? '网站限制请求频率' : '下载未完成')}
          {limitedUntil !== undefined && <> · 站点限流等待至 <time dateTime={new Date(limitedUntil * 1000).toISOString()}>{displaySchedule(limitedUntil)}</time></>}
          {siteRetry && limitedUntil === undefined && <> · <span>限流等待已结束</span></>}
        </span>
        {moveFailed && <button type="button" className="media-link-button" disabled={busy} onClick={moveFailed}
          aria-label={'更换位置并重试 ' + name}>更换位置并重试</button>}
        {!selection && (siteRetry || task.networkRetryAvailable) && <button type="button" className="media-link-button"
          aria-label={(siteRetry && limitedUntil !== undefined ? '到时重试 ' : '重试下载 ') + name} disabled={busy}
          onClick={() => onAction(task.id, siteRetry ? 'retry_site_once' : 'retry')}>
          {siteRetry && limitedUntil !== undefined ? '到时重试' : '重试下载'}
        </button>}
        <button type="button" className="media-link-button" aria-haspopup="dialog"
          aria-label={'查看处理办法 ' + name} disabled={busy} onClick={() => onError(task)}>查看处理办法</button>
      </div>}
      {waitingForSiteRecovery && <div className="task-rate-limit">
        <Icon name="clock" tiny /><span>同站正在检查是否恢复，检查结束后再安排此任务。</span>
      </div>}
      {retry && retryAt !== undefined && !waitingForSite && !waitingForSiteRecovery && !waitingForDestination && <div className="task-rate-limit">
        <Icon name="clock" tiny />
        {resumeScope ? <span>{networkRetryLabels[retry.reason]} · {resumeScope}继续后重试</span> : <>
          <span>{networkRetryLabels[retry.reason]} · 第 {retry.attempt} 次自动重试最早于{' '}
            <time dateTime={new Date(retryAt * 1000).toISOString()}>{displaySchedule(retryAt, true)}</time></span>
          {!planned && <button type="button" className="media-link-button" aria-label={'立即重试 ' + name} disabled={busy}
            onClick={() => onAction(task.id, 'retry_network_now')}>立即重试</button>}
        </>}
      </div>}
      {waitingForDestination && <div className="task-destination-wait">
        <span>{resumeScope ? '保存位置暂不可用' : '保存位置恢复后自动继续'}</span>
        <code title={task.destination}>{task.destination}</code>
        {onMove && <button type="button" className="media-link-button" aria-label={'更换保存位置 ' + name}
          disabled={busy} onClick={onMove}>更换保存位置</button>}
      </div>}
      {Boolean(waitingForSiteSlot) && <div className="task-schedule">
        <Icon name="clock" tiny />此网站同时下载上限为 {waitingForSiteSlot} 项，释放名额后自动开始。
      </div>}
      {task.status === 'limited' && task.sizeResult && <div className="task-size-summary">
        {task.sizeResult.scope === 'output' ? '成品合计' : '源文件大小'} {formatSize(task.sizeResult.bytes)}
        {task.sizeResult.direction === 'above' ? '，超过上限 ' : '，小于下限 '}{formatSize(task.sizeResult.limitBytes)}
      </div>}
      {transferring && !recording && (
        <div className="progress-group">
          <div className="rail" role="progressbar" aria-label={name + (part ? ' · ' + part + '下载进度' : '下载进度')}
            aria-valuenow={progress ?? undefined} data-indeterminate={progress === null}>
            <span style={progress !== null ? { width: progress + '%' } : undefined} />
          </div>
          <span className="progress-data">
            {[
              track,
              progress === null ? null : Math.floor(progress) + '%',
              task.speed === null ? null : formatSpeed(task.speed),
              task.eta === null ? null : '剩 ' + formatDuration(task.eta),
            ].filter(Boolean).join('　')}
          </span>
        </div>
      )}
    </article>
  )
}

function useCompletionActions(props: Props, options: CompletionProps, media: Task[], allowNewTranscription = true) {
  const { transcription, transcriptionAvailable, onTranscriptionConfigured, onPlayError, downloadHistory } = options
  const [inspecting, setInspecting] = useState<{ task: Task; chooseFile?: boolean; captionView?: CaptionVersionsView } | null>(null)
  const [opening, setOpening] = useState<string | null>(null)
  const [compatibility, setCompatibility] = useState<{ taskId: string; source: PlaybackCompatibility }>()
  const [transcribing, setTranscribing] = useState<{ task?: Task } | null>(null)
  const background = useBackgroundTranscription()
  const inspectedTask = inspecting && (props.tasks.find(task => task.id === inspecting.task.id) ?? inspecting.task)

  async function play(task: Task) {
    if (opening) return
    setOpening(task.id)
    try {
      const outcome = await api.playCompletedTask(task.id)
      if (outcome.kind === 'chooseFile') setInspecting(current => current ?? { task, chooseFile: true })
      if (outcome.kind === 'compatibility') setCompatibility({ taskId: task.id, source: outcome })
    } catch (failure) {
      onPlayError(message(failure))
      setInspecting(current => current ?? { task, chooseFile: true })
    } finally {
      setOpening(null)
    }
  }

  const renderTask = (task: Task) => {
    const job = background.manualByTask.get(task.id)
    const captionView = taskCaptionView(task)
    const activeManual = job && isActiveTranscriptionJob(job) ? job : undefined
    const manual = activeManual ?? (task.automaticTranscription?.kind === 'running' ? undefined : job)
    let transcriptionStatus = automaticTranscriptionLabel(task)
    if (activeManual) {
      const activeTask = activeManual.progress?.source ?? activeManual.sources.find(source => !source.files.length)
      const current = activeTask && 'taskId' in activeTask && activeTask.taskId === task.id
      transcriptionStatus = activeManual.kind === 'savedSubtitleVideo' ?
        hardCaptionProgressLabel(activeManual.progress) ?? '正在生成字幕视频' :
        activeManual.kind === 'translation' ?
        (current ? '正在翻译字幕' : '本批翻译中') :
        (current ? hardCaptionProgressLabel(activeManual.progress) ?? '正在转写' : '本批转写中')
    } else if (manual) {
      transcriptionStatus = manual.kind === 'savedSubtitleVideo' ? '字幕视频待继续' :
        manual.kind === 'translation' ? '字幕翻译待继续' : '转写待继续'
    }
    return <TaskCard key={task.id} task={task} busy={props.busy.has(task.id)}
      onAction={props.onAction} onError={props.onError} onReveal={props.onReveal} onOutputs={() => setInspecting({ task })}
      onPlay={task.batchMerge || task.options.mode === 'video' || task.options.mode === 'audio' ||
        (task.options.mode === 'pack' && task.options.packVideo) ? () => void play(task) : undefined}
      onTranscribe={allowNewTranscription && transcriptionAvailable && isTranscribableTask(task) ? () => setTranscribing({ task }) : undefined}
      transcriptionStatus={transcriptionStatus}
      onTranscriptionProgress={manual ? () => background.showManual(manual.id) : () => background.showAutomatic(task.id)}
      captionVersions={captionView ? { view: captionView, open: () => setInspecting({ task, captionView }) } : undefined}
      opening={opening === task.id} playDisabled={opening !== null} />
  }

  const dialogs = <>
    {compatibility && <PlaybackCompatibilityDialog {...compatibility} onClose={() => setCompatibility(undefined)} />}
    {inspecting && inspectedTask && <TaskOutputs key={inspectedTask.id} task={inspectedTask} chooseFile={inspecting.chooseFile} captionView={inspecting.captionView}
      transcription={transcription} onTranscriptionConfigured={onTranscriptionConfigured} onClose={() => setInspecting(null)} downloadHistory={downloadHistory} />}
    {transcribing && <Suspense fallback={<p className="sr-only" role="status">正在打开转写工具…</p>}>
      <BatchTranscriptionDialog tasks={media} settings={transcription}
        historyTask={transcribing.task} title={transcribing.task ? '转写下载成品' : undefined}
        onConfigured={onTranscriptionConfigured} onClose={() => setTranscribing(null)} />
    </Suspense>}
  </>

  return { renderTask, dialogs, showAutomatic: background.showAutomatic, openBatchTranscription: () => setTranscribing({}) }
}

export function LibraryTaskDialog({ task, transcription, onTranscriptionConfigured, onClose, children, downloadHistory }:
  Pick<CompletionProps, 'transcription' | 'onTranscriptionConfigured' | 'downloadHistory'> & { task?: Task; onClose: () => void; children?: ReactNode }) {
  if (task?.status === 'done') return <TaskOutputs key={task.id} task={task} transcription={transcription}
    onTranscriptionConfigured={onTranscriptionConfigured} onClose={onClose} downloadHistory={downloadHistory} />
  return <Modal title="下载任务" className="library-task-dialog" onClose={onClose}>
    {task ? children : <p className="field-hint" role="status">此任务已从队列或历史记录移除。请重新核对下载记录。</p>}
    {task && downloadHistory && <TaskDownloadVersions key={task.id} task={task} tasks={downloadHistory.tasks}
      onOpen={id => { onClose(); downloadHistory.onOpenTask(id) }} />}
  </Modal>
}

export function Queue({ filter, onFilter, query, onQuery, searchRef, onReschedule, downloadBatches, onResumeBatch, batchScope, onBatchScope, intakeActive, queuePaused,
  subscriptionId, libraryTaskId, onCloseLibraryTask, onApplySelection, onApplyGuidedRetries, selectionLocked, onMoveTasks, onPendingUpdated, presets,
  transcription, transcriptionAvailable, onTranscriptionConfigured, onPlayError, downloadHistory, ...props }:
  Props & SearchProps & CompletionProps & { filter: Filter; onFilter: (filter: Filter) => void; onReschedule: (id: string, at: number) => Promise<void>
    downloadBatches?: Record<string, DownloadBatch>; onResumeBatch: (id: string) => Promise<void>
    batchScope?: string; onBatchScope: (id?: string) => void;
    subscriptionId?: string;
    libraryTaskId?: string; onCloseLibraryTask: () => void;
    onApplySelection: (ids: string[], action: QueueSelectionAction) => Promise<void>
    onApplyGuidedRetries: (requests: GuidedRetryRequest[]) => Promise<GuidedRetryResult>; selectionLocked: boolean;
    onMoveTasks: (tasks: Task[]) => void; onPendingUpdated: () => Promise<void>; presets: DownloadPreset[]; intakeActive: boolean; queuePaused: boolean }) {
  const [editing, setEditing] = useState<Task | null>(null)
  const [resuming, setResuming] = useState<string>()
  const [selection, setSelection] = useState<Set<string> | null>(null)
  const [selectionError, setSelectionError] = useState('')
  const [priorityMoves, setPriorityMoves] = useState(0)
  const [scheduleSelection, setScheduleSelection] = useState<{ ids: string[]; time?: number }>()
  const [restartSelection, setRestartSelection] = useState<Task[]>()
  const [restartError, setRestartError] = useState('')
  const [guidedIds, setGuidedIds] = useState<string[]>()
  const [presetTasks, setPresetTasks] = useState<Task[]>()
  const [transcriptionTasks, setTranscriptionTasks] = useState<Task[]>()
  const [savedSourceId, setSavedSourceId] = useState<string>()
  const queued = useMemo(() => props.tasks.filter(task => task.status !== 'done'), [props.tasks])
  const lookupCompleted = useMemo(() => indexCompletedDownloads(downloadHistory?.tasks ?? []), [downloadHistory?.tasks])
  const savedSource = savedSourceId ? props.tasks.find(task => task.id === savedSourceId) : undefined
  const now = useQueueClock(queued)
  const scopedQueue = queued.filter(task => belongsToSubscription(task, subscriptionId))
  const batchWaiting = new Map<string, number>()
  for (const task of queued) {
    if ((task.status === 'waiting' || task.status === 'limited') && task.batchId) batchWaiting.set(task.batchId, (batchWaiting.get(task.batchId) ?? 0) + 1)
  }
  const pausedBatches = Object.entries(downloadBatches ?? {}).flatMap(([id, batch]) => {
    const reason = batchPauseReason(batch)
    return reason && batchWaiting.has(id) ? [{ id, batch, reason }] : []
  })
  const held = new Set(pausedBatches.map(({ id }) => id))
  const batchStopped = (task: Task) => Boolean(task.status === 'waiting' && task.batchId && held.has(task.batchId))
  const scopedBatch = batchScope ? downloadBatches?.[batchScope] : undefined
  const finishedIds = new Set(props.tasks.filter(task => task.status === 'done').map(task => task.id))
  const pending = (task: Task) => task.batchMerge?.inputs.filter(id => !finishedIds.has(id)).length ?? 0
  const firstWaiting = queued.find(task => task.status === 'waiting')
  const canPrioritizeWaiting = (task: Task) => {
    const batch = task.batchId ? downloadBatches?.[task.batchId] : undefined
    return task.status === 'waiting' && !batch?.stopOnArchive && !batch?.stopOnFiltered &&
      !batchStopped(task) && pending(task) === 0 && !activeSiteLimit(task, now) && !activeNetworkRetry(task, now) &&
      !task.waitingForDestination && !task.waitingForSiteRecovery && (task.scheduledAt == null || task.scheduledAt <= now)
  }
  const matchesSearch = taskSearchMatcher(query)
  const matching = scopedQueue.filter(task => (!scopedBatch || task.batchId === batchScope) && matchesSearch(task))
  const completed = useMemo(() => {
    const matches = taskSearchMatcher(query)
    return completedFirst(props.tasks.filter(task => task.status === 'done' &&
      (!scopedBatch || task.batchId === batchScope) && belongsToSubscription(task, subscriptionId) && matches(task)))
  }, [props.tasks, scopedBatch, batchScope, subscriptionId, query])
  const completion = useCompletionActions(props, {
    transcription, transcriptionAvailable, onTranscriptionConfigured, onPlayError, downloadHistory,
  }, [])
  const recent = filter === 'all' ? completed[0] : undefined
  const visiblePausedBatches = pausedBatches.filter(({ id }) =>
    (!scopedBatch || id === batchScope) && (!subscriptionId || scopedQueue.some(task => task.batchId === id)))
  const currentFilter = filters.find(item => item.id === filter)!
  const shown = filter === 'done' ? [] : matching.filter(task => currentFilter.matches(task, now))
  const selectable = shown.filter(task => selectionActions.some(action => action.matches(task)) ||
    (transcriptionAvailable && canConfigureQueuedTranscription(task)))
  const selectableIds = new Set(selectable.map(task => task.id))
  const available = selectable.filter(task => !props.busy.has(task.id))
  const selected = selectable.filter(task => selection?.has(task.id))
  const selectedForPriority = selected.filter(task => canPrioritizeWaiting(task) && !props.busy.has(task.id))
  const lastPriorityTask = selectedForPriority.at(-1)
  const priorityIds = new Set(selectedForPriority.map(task => task.id))
  const canPrioritizeSelection = lastPriorityTask && queued.slice(0, queued.indexOf(lastPriorityTask))
    .some(task => task.status === 'waiting' && !priorityIds.has(task.id))
  const selectedMovable = selected.filter(task => canMoveTask(task) && !props.busy.has(task.id))
  const selectedForPreset = selectedMovable.filter(canChangePreset)
  const selectedForTranscription = transcriptionAvailable ?
    selected.filter(task => canConfigureQueuedTranscription(task) && !props.busy.has(task.id)) : []
  const allSelected = available.length > 0 && available.every(task => selection?.has(task.id))
  const matchedTask = libraryTaskId ? props.tasks.find(task => task.id === libraryTaskId) : undefined
  const matchedBatch = matchedTask?.status === 'waiting' && pausedBatches.find(({ id }) => id === matchedTask.batchId)
  const guidedCandidates = (selection ? selected : shown).filter(task => task.status === 'failed' && !task.batchMerge && !props.busy.has(task.id))
  const actions = selectionActions.map(action => ({
    ...action,
    tasks: selected.filter(task => action.matches(task) && !props.busy.has(task.id)),
  }))

  function resetSelection() {
    setSelection(current => current ? new Set() : null)
    setSelectionError('')
  }

  function changeSelection(id: string, checked: boolean) {
    setSelection(current => {
      if (!current) return null
      const next = new Set(current)
      if (checked) next.add(id)
      else next.delete(id)
      return next
    })
    setSelectionError('')
  }

  async function applySelection(kind: QueueSelectionAction['kind'], tasks: Task[]) {
    if (selectionLocked || !tasks.length) return
    setSelectionError('')
    const ids = tasks.map(task => task.id)
    if (kind === 'schedule') {
      const first = tasks[0].scheduledAt
      setScheduleSelection({ ids, time: first != null && first > now &&
        tasks.every(task => task.scheduledAt === first) ? first : undefined })
      return
    }
    if (kind === 'restartFromStart') {
      setRestartError('')
      setRestartSelection(tasks)
      return
    }
    try {
      await onApplySelection(ids, { kind })
      if (kind === 'prioritize') setPriorityMoves(count => count + 1)
    } catch (failure) {
      setSelectionError(message(failure))
    }
  }

  async function restartSelected() {
    if (!restartSelection || selectionLocked) return
    setRestartError('')
    try {
      await onApplySelection(restartSelection.map(task => task.id), { kind: 'restartFromStart' })
      setRestartSelection(undefined)
    } catch (failure) {
      setRestartError(message(failure))
    }
  }

  async function resume(id: string) {
    if (resuming) return
    setResuming(id)
    try {
      await onResumeBatch(id)
    } finally {
      setResuming(undefined)
    }
  }

  function renderQueuedTask(task: Task, inLibrary = false) {
    const taskSelection = inLibrary ? null : selection
    const saved = inLibrary ? [] : lookupCompleted(task)
    const stopped = batchStopped(task)
    const planned = task.status === 'waiting' && task.scheduledAt != null && task.scheduledAt > now && !stopped
    const configureTranscription = !taskSelection && transcriptionAvailable && canConfigureQueuedTranscription(task)
      ? () => setTranscriptionTasks([task]) : undefined
    return <TaskCard key={task.id} task={task} busy={props.busy.has(task.id) || selectionLocked} onAction={props.onAction}
      onError={() => {
        if (inLibrary) onCloseLibraryTask()
        props.onError(task)
      }} onRestart={props.onRestart && (() => {
        if (inLibrary) onCloseLibraryTask()
        props.onRestart?.(task)
      })} onReveal={props.onReveal} planned={planned} limitedUntil={activeSiteLimit(task, now)} retry={activeNetworkRetry(task, now)} batchStopped={stopped} queuePaused={queuePaused}
      pendingMergeInputs={pending(task)} canPrioritize={!taskSelection && firstWaiting?.id !== task.id && canPrioritizeWaiting(task)}
      onEditSchedule={() => setEditing(task)} onMove={canMoveTask(task) ? () => {
        if (inLibrary) onCloseLibraryTask()
        onMoveTasks([task])
      } : undefined}
      onChangePreset={!taskSelection && canChangePreset(task) ? () => setPresetTasks([task]) : undefined}
      onConfigureTranscription={configureTranscription}
      onSavedVersions={saved.length ? () => {
        if (saved.length === 1) downloadHistory?.onOpenTask(saved[0].id)
        else setSavedSourceId(task.id)
      } : undefined}
      transcriptionStatus={automaticTranscriptionLabel(task)} onTranscriptionProgress={() => completion.showAutomatic(task.id)}
      selection={taskSelection && selectableIds.has(task.id)
        ? { checked: taskSelection.has(task.id), onChange: checked => changeSelection(task.id, checked) } : undefined} />
  }

  return <>
    <div className="queue-toolbar">
      <div className="filters" aria-label="筛选下载任务">
        {filters.map(item => (
          <button className="filter" type="button" key={item.id} aria-pressed={item.id === filter} onClick={() => {
            if (item.id !== filter) resetSelection()
            onFilter(item.id)
          }}>
            {item.label} <span className="count">{item.id === 'done' ? completed.length :
              item.id === 'all' ? matching.length + completed.length : matching.filter(task => item.matches(task, now)).length}</span>
          </button>
        ))}
      </div>
      <TaskSearch label="搜索队列" query={query} onQuery={value => { resetSelection(); onQuery(value) }} searchRef={searchRef} />
    </div>
    {scopedBatch && <div className="queue-batch-scope">
      <span>正在查看 {scopedBatch.title}{scopedBatch.successLimit !== undefined && ` · 本轮已完成 ${scopedBatch.completed ?? 0}/${scopedBatch.successLimit} 项`}</span>
      <button type="button" className="media-link-button" onClick={() => { resetSelection(); onBatchScope() }}>查看全部</button>
    </div>}
    {filter !== 'done' && visiblePausedBatches.length > 0 && <section className="queue-batch-list" aria-label="已暂停的批次">
      {visiblePausedBatches.map(({ id, batch, reason }) => <div className="queue-batch-panel" key={id}>
        <Icon name="pause" />
        <div><strong title={batch.title}>批次暂停 · {batch.title}</strong>
          <p>{reason}，{batchWaiting.get(id)} 项等待继续。</p></div>
        <div className="queue-batch-actions">
          {id !== batchScope && <button type="button" className="secondary-button" onClick={() => {
            resetSelection()
            onBatchScope(id)
            onFilter('all')
            onQuery('')
          }}>查看本批</button>}
          <button type="button" className="secondary-button" disabled={resuming !== undefined}
            onClick={() => void resume(id)}>{resuming === id ? '正在继续…' : '继续批次'}</button>
        </div>
      </div>)}
    </section>}
    {filter !== 'done' && (selectable.length > 0 || selection !== null) && <div className="queue-management" data-selecting={selection !== null}>
      {selection && <>
        <button type="button" className="secondary-button" disabled={selectionLocked || !available.length}
          onClick={() => {
            setSelection(allSelected ? new Set() : new Set(available.map(task => task.id)))
            setSelectionError('')
          }}>{allSelected ? '取消全选' : '全选当前结果'}</button>
        <span role="status">已选 {selected.length} 项</span>
        <div className="queue-selection-actions" role="group" aria-label="已选任务操作">
          {canPrioritizeSelection && <button type="button" className="secondary-button" disabled={selectionLocked}
            title="将所选待下载任务移到队列前面"
            onClick={() => void applySelection('prioritize', selectedForPriority)}>置顶 {selectedForPriority.length} 项</button>}
          {actions.filter(action => action.tasks.length > 0).map(action => <button key={action.kind} type="button"
            className="secondary-button" disabled={selectionLocked}
            onClick={() => void applySelection(action.kind, action.tasks)}>{action.label} {action.tasks.length} 项</button>)}
          {selectedMovable.length > 0 && <button className="secondary-button" type="button" disabled={selectionLocked}
            onClick={() => onMoveTasks(selectedMovable)}><Icon name="folder" tiny />更换 {selectedMovable.length} 项保存位置</button>}
          {selectedForPreset.length > 0 && <button className="secondary-button" type="button" disabled={selectionLocked}
            onClick={() => setPresetTasks(selectedForPreset)}><Icon name="settings" tiny />更换 {selectedForPreset.length} 项下载方案</button>}
          {selectedForTranscription.length > 0 && <button className="secondary-button" type="button" disabled={selectionLocked}
            onClick={() => setTranscriptionTasks(selectedForTranscription)}><Icon name="subs" tiny />设置 {selectedForTranscription.length} 项下载后转写</button>}
        </div>
      </>}
      {guidedCandidates.length > 0 && <button type="button" className="secondary-button" disabled={selectionLocked}
        onClick={() => setGuidedIds(guidedCandidates.map(task => task.id))}>
        <Icon name="settings" tiny />{selection ? `核对修复 ${guidedCandidates.length} 项` : '批量修复失败任务'}
      </button>}
      <button type="button" className="secondary-button queue-management-toggle" disabled={selectionLocked}
        aria-pressed={selection !== null} onClick={() => {
          setSelection(selection ? null : new Set())
          setSelectionError('')
        }}>{selection ? '完成' : '批量管理'}</button>
      {selectionError && <p className="dialog-error" role="alert">{selectionError}</p>}
    </div>}
    {recent && <section className="queue-recent" aria-label="最近完成">
      <div className="queue-recent-heading">
        <h2>最近完成</h2>
        {completed.length > 1 && <button type="button" className="media-link-button"
          onClick={() => { resetSelection(); onFilter('done') }}>查看全部 {completed.length} 项</button>}
      </div>
      <div className="task-list" data-populated="true">{completion.renderTask(recent)}</div>
    </section>}
    {filter === 'done' ? <TaskPages key={JSON.stringify(['done', query, batchScope])} tasks={completed}
      label="已完成任务" empty={query.trim() ? '没有符合搜索条件的已完成任务。' : '完成下载后，成品会显示在这里。'}
      renderTask={completion.renderTask} /> :
      (shown.length > 0 || !recent) && <TaskPages key={JSON.stringify([filter, query, scopedBatch ? batchScope : null, priorityMoves])} tasks={shown}
      empty={query.trim() ? '没有符合搜索条件的任务。' : filter === 'recovery' ? '当前范围没有等待恢复的任务。' : filter === 'all' ? scopedBatch ? '这批任务已处理完毕。' :
        subscriptionId ? '此订阅暂无排队任务。' : <TaskEmpty view="queue" intakeActive={intakeActive} /> : '这个筛选下没有任务。'}
      renderTask={task => renderQueuedTask(task)} />}
    {savedSourceId && <SavedDownloadVersionsDialog title={savedSource?.item.title} versions={savedSource ? lookupCompleted(savedSource) : []}
      onClose={() => setSavedSourceId(undefined)} onOpen={id => { setSavedSourceId(undefined); downloadHistory?.onOpenTask(id) }} />}
    {libraryTaskId && <LibraryTaskDialog task={matchedTask} transcription={transcription}
      onTranscriptionConfigured={onTranscriptionConfigured} onClose={onCloseLibraryTask} downloadHistory={downloadHistory}>
        {matchedTask && matchedTask.status !== 'done' && <div className="task-list" data-populated="true">
          {renderQueuedTask(matchedTask, true)}
        </div>}
        {matchedBatch && <div className="queue-batch-scope library-task-batch">
          <span>{matchedBatch.batch.title} · {matchedBatch.reason}</span>
          <button type="button" className="secondary-button" disabled={resuming !== undefined || selectionLocked}
            onClick={() => void resume(matchedBatch.id)}>{resuming ? '正在继续…' : '继续整个批次'}</button>
        </div>}
    </LibraryTaskDialog>}
    {completion.dialogs}
    {editing?.scheduledAt != null && <EditSchedule timestamp={editing.scheduledAt}
      onClose={() => setEditing(null)} onSave={at => onReschedule(editing.id, at)} />}
    {scheduleSelection && <EditSchedule title={`为 ${scheduleSelection.ids.length} 项设置开始时间`} timestamp={scheduleSelection.time}
      onClose={() => setScheduleSelection(undefined)}
      onSave={scheduledAt => onApplySelection(scheduleSelection.ids, { kind: 'schedule', scheduledAt })} />}
    {restartSelection && <RestartDownloadDialog tasks={restartSelection} working={selectionLocked} error={restartError}
      onClose={() => setRestartSelection(undefined)} onConfirm={() => void restartSelected()} />}
    {guidedIds && <Suspense fallback={<p className="sr-only" role="status">正在打开批量修复…</p>}>
      <BatchRetryDialog ids={guidedIds} onApply={onApplyGuidedRetries} onClose={() => setGuidedIds(undefined)} />
    </Suspense>}
    {presetTasks && <Suspense fallback={<p className="sr-only" role="status">正在打开下载方案…</p>}>
      <PendingPresetDialog tasks={presetTasks} presets={presets} describe={options => taskDownloadSpec({ options })}
        onApplied={onPendingUpdated} onClose={() => setPresetTasks(undefined)} />
    </Suspense>}
    {transcriptionTasks && <Suspense fallback={<p className="sr-only" role="status">正在打开转写设置…</p>}>
      <QueuedTranscriptionDialog tasks={transcriptionTasks} transcription={transcription} onConfigured={onTranscriptionConfigured}
        onApplied={onPendingUpdated} onClose={() => setTranscriptionTasks(undefined)} />
    </Suspense>}
  </>
}

const transcriptionFilters = {
  all: '全部历史',
  todo: '待转写',
  working: '排队或处理中',
  resume: '待继续',
  versions: '有转写或译文',
} as const
type TranscriptionFilter = keyof typeof transcriptionFilters

export function History({ query, onQuery, searchRef, onExported, onPlayError, transcription, transcriptionAvailable,
  onTranscriptionConfigured, subscriptionScoped, batchScoped, downloadHistory, ...props }: Props & SearchProps & CompletionProps & {
  onExported: (count: number) => void
  subscriptionScoped?: boolean
  batchScoped?: boolean
}) {
  const [convertingBatch, setConvertingBatch] = useState(false)
  const [exportingTracks, setExportingTracks] = useState(false)
  const [translatingSubtitles, setTranslatingSubtitles] = useState(false)
  const [editingTags, setEditingTags] = useState(false)
  const [delivering, setDelivering] = useState(false)
  const [editingPlaylist, setEditingPlaylist] = useState(false)
  const [relinkingTasks, setRelinkingTasks] = useState<string[] | null>(null)
  const [relinkingBusy, setRelinkingBusy] = useState(false)
  const [transcriptionFilter, setTranscriptionFilter] = useState<TranscriptionFilter>('all')
  const { manualByTask } = useBackgroundTranscription()
  const finished = useMemo(() => props.tasks.filter(task => task.status === 'done'), [props.tasks])
  const searched = useMemo(() => completedFirst(finished.filter(taskSearchMatcher(query))), [finished, query])
  const matches = useMemo(() => {
    const todo: Task[] = []
    const working: Task[] = []
    const resume: Task[] = []
    const versions: Task[] = []
    for (const task of searched) {
      const manual = manualByTask.get(task.id)
      const automatic = task.automaticTranscription?.kind
      if (taskCaptionView(task)) versions.push(task)
      if (automatic === 'running' || (manual && isActiveTranscriptionJob(manual))) working.push(task)
      else if (manual || isAutomaticTranscriptionResumable(task)) resume.push(task)
      else if (!automatic && task.options.afterDownloadTranscription) working.push(task)
      else if (!task.transcriptionFiles?.length && isTranscribableTask(task)) todo.push(task)
    }
    return { all: searched, todo, working, resume, versions }
  }, [searched, manualByTask])
  const complete = matches[transcriptionFilter]
  const videos = useMemo(() => complete.filter(task => task.outputPath &&
    (task.batchMerge || task.options.mode === 'video' || (task.options.mode === 'pack' && task.options.packVideo))), [complete])
  const media = useMemo(() => complete.filter(isTranscribableTask), [complete])
  const resuming = transcriptionFilter === 'resume'

  const completion = useCompletionActions(props, {
    transcription, transcriptionAvailable, onTranscriptionConfigured, onPlayError, downloadHistory,
  }, media, !resuming)

  return (
    <>
      <div className="history-toolbar">
        <TaskSearch label="搜索历史记录" query={query} onQuery={onQuery} searchRef={searchRef} />
        <div className="history-toolbar-actions">
          <Suspense fallback={<button className="secondary-button" type="button" disabled><Icon name="video" />合并视频</button>}>
            <HistoryMerge tasks={transcriptionFilter === 'all' ? finished : complete} />
          </Suspense>
          {!resuming && <button className="secondary-button" type="button" disabled={!transcriptionAvailable}
            onClick={completion.openBatchTranscription}><Icon name="subs" />生成字幕</button>}
          <ActionMenu label="更多操作">
            <button className="secondary-button" type="button" disabled={!transcriptionAvailable || !videos.length}
              onClick={() => setConvertingBatch(true)}><Icon name="retry" />批量转换</button>
            <button className="secondary-button" type="button" disabled={!transcriptionAvailable}
              onClick={() => setExportingTracks(true)}><Icon name="audio" />批量导出轨道</button>
            <button className="secondary-button" type="button" disabled={!transcriptionAvailable || !complete.length}
              onClick={() => setTranslatingSubtitles(true)}><Icon name="subs" />批量翻译字幕</button>
            <button className="secondary-button" type="button" disabled={!transcriptionAvailable}
              onClick={() => setEditingTags(true)}><Icon name="list" />批量编辑标签</button>
            <button className="secondary-button" type="button" disabled={!transcriptionAvailable || !media.length}
              onClick={() => setEditingPlaylist(true)}><Icon name="play" />导出播放清单</button>
            <button className="secondary-button" type="button" disabled={!transcriptionAvailable}
              onClick={() => setDelivering(true)}><Icon name="pack" />{complete.length ? '导出成品 ZIP' : '校验成品 ZIP'}</button>
            <button className="secondary-button" type="button" disabled={!transcriptionAvailable || !complete.length}
              onClick={() => setRelinkingTasks(complete.map(task => task.id))}><Icon name="folder" />重新关联成品</button>
            <HistoryExport total={finished.length} filteredIds={query.trim() || transcriptionFilter !== 'all' ? complete.map(task => task.id) : null}
              scope={batchScoped || subscriptionScoped ? { label: batchScoped ? '当前批次' : '当前订阅', ids: finished.map(task => task.id) } : undefined}
              onExported={onExported} />
          </ActionMenu>
        </div>
      </div>
      {!!finished.length && <div className="filters history-transcription-filters" role="group" aria-label="按转写和翻译状态筛选">
        {(Object.keys(transcriptionFilters) as TranscriptionFilter[]).filter(filter =>
          filter !== 'resume' || resuming || matches.resume.length > 0).map(filter =>
          <button className="filter" type="button" key={filter} aria-pressed={transcriptionFilter === filter}
            onClick={() => setTranscriptionFilter(filter)}>
            {transcriptionFilters[filter]} <span className="count">{matches[filter].length}</span>
          </button>)}
      </div>}
      <TaskPages key={JSON.stringify([query, transcriptionFilter])} tasks={complete}
        empty={transcriptionFilter !== 'all' ? <div className="empty-list">
          <p>{resuming ? '当前范围没有待继续的转写或字幕任务。' : '当前范围没有这个转写状态的任务。'}</p>
          <button className="secondary-button" type="button" onClick={() => setTranscriptionFilter('all')}>查看当前范围全部历史</button>
        </div> : query.trim() ? '没有符合搜索条件的历史记录。' :
          batchScoped ? '此批次暂无已完成任务。' : subscriptionScoped ? '此订阅暂无已完成任务。' : <TaskEmpty view="history" />}
        renderTask={completion.renderTask} />
      {completion.dialogs}
      {convertingBatch && <Suspense fallback={<p className="sr-only" role="status">正在打开转换工具…</p>}>
        <BatchVideoConversion tasks={videos} onClose={() => setConvertingBatch(false)} />
      </Suspense>}
      {exportingTracks && <Suspense fallback={<p className="sr-only" role="status">正在打开轨道导出工具…</p>}>
        <BatchTrackExport tasks={media} onClose={() => setExportingTracks(false)} />
      </Suspense>}
      {translatingSubtitles && <Suspense fallback={<p className="sr-only" role="status">正在查找历史字幕…</p>}>
        <BatchSubtitleTranslation tasks={complete} onClose={() => setTranslatingSubtitles(false)} />
      </Suspense>}
      {editingTags && <Suspense fallback={<p className="sr-only" role="status">正在打开标签编辑器…</p>}>
        <BatchMediaTags tasks={media} onClose={() => setEditingTags(false)} />
      </Suspense>}
      {delivering && <Suspense fallback={<p className="sr-only" role="status">正在读取下载历史…</p>}>
        <HistoryDelivery tasks={complete} onClose={() => setDelivering(false)} />
      </Suspense>}
      {editingPlaylist && <Suspense fallback={<p className="sr-only" role="status">正在打开播放清单…</p>}>
        <HistoryPlaylist tasks={media} onClose={() => setEditingPlaylist(false)} />
      </Suspense>}
      {relinkingTasks && <Modal title="重新关联成品" onClose={() => setRelinkingTasks(null)} closeDisabled={relinkingBusy}>
        <RelinkOutputs ids={relinkingTasks} onBusy={setRelinkingBusy} />
      </Modal>}
    </>
  )
}
