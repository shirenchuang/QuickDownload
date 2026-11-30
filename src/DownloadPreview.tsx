import { useEffect, useMemo, useRef, useState } from 'react'
import { open } from '@tauri-apps/plugin-dialog'
import { api, mediaIdentity, message } from './api'
import { fileTimeChoices, mediaFixupModes } from './advanced'
import type { DownloadOptions, EnqueuePreferences, EnqueuePreview, MediaItem, PlanExportFormat, PlanReviewRow, SimulatedPlanRow, SimulatedProcessingStep, SourceTrackDescription } from './api'
import { clipRanges } from './clips'
import { retryDelayLabel } from './connection'
import { formatClipTime } from './MediaDetails'
import { scheduledBroadcastTime } from './live-recording'
import { normalizeRemoval, removalDuration } from './segment-removal'
import { describeContent } from './download-content'
import { displaySchedule, EditSchedule } from './SchedulePicker'
import { useRetryClock } from './RetryTime'
import { describeSelectionRules } from './SelectionRules'
import { mediaTagSummary } from './media-tags'
import { formatSize } from './size-limits'
import { hlsSectionLabel } from './HlsSections'
import { mergeModes } from './merge-modes'
import { subtitleSelectionModes } from './subtitle-preference'
import { describeFormatSort } from './format-sort'
import { formatDuration, Icon, Modal, Platform } from './ui'
import { videoCodecLabels } from './video-codecs'
import { loudnessLabels, activeAudioLoudness } from './audio-formats'
import { audioPreferenceLabel, normalizedAudioPreference } from './audio-preference'
import { videoPictureLabel } from './video-picture'
import { storageCoverage, storageGroups, storageLabel, storageNeedsAttention, storageWarning } from './download-storage'
import { automaticTranscriptionOutputs, transcriptionOutputLanguage, transcriptionOutputLanguages } from './transcription'
import type { TranscriptionSettingsValue } from './transcription'
import { automaticTranscriptionReady, useDeepSeekReadiness, useTranscriptionReadiness } from './useTranscriptionReadiness'
import { TaskPages } from './TaskPages'
import { SavedDownloadVersionsDialog } from './TaskDownloadVersions'
import { TaskOutputs } from './TaskOutputs'
import { taskDownloadSpec } from './task-download-summary'
import { indexCompletedDownloads } from './task-origin'
import type { DownloadEditorContext } from './Inspector'
import { planFormatCheckLabels, trackDescription, videoAudioLabels, videoAudioSummary } from './plan-media'
import { missingPlanDetails, planOutcome, planOutcomeLabels, planReviewAction, planReviewStatus, type PlanOutcome } from './plan-results'
import './download-preview.css'

export type EnqueueDraft = { items: MediaItem[]; options: DownloadOptions; preferences: EnqueuePreferences; orderLabel?: string }
export type PlanItemsChange = 'order' | { key: string; selected: boolean }
type ExportChoice = PlanExportFormat | 'review'
type EnqueuePreviewRow = EnqueuePreview['rows'][number]
type RemovedPlanItem = { item: MediaItem; index: number; report: PlanReviewRow }
type SelectionPreview = { draft: EnqueueDraft; revision: number; key: string; value: EnqueuePreview | string }
const maxExportItems = 1000
// Keep each frontend request within the native simulation limit.
const simulationPageSize = 12

const sidecarLabel = {
  subtitle: '字幕',
  cover: '封面',
  description: '简介',
  infoJson: '来源信息',
  link: '来源快捷方式',
  chapters: '来源章节',
  replayChat: '回放聊天',
  sourceFragments: '原始分片 ZIP',
  sourceTracks: '原始分轨目录',
  conversionSource: '转换前媒体目录（按需）',
} as const

const processingLabels: Record<SimulatedProcessingStep, string> = {
  save: '直接保存', stream: '流媒体封装', mergeTracks: '合并音视频轨道', remux: '更换容器', videoEncode: '视频转码',
  editingCheck: 'H.264 / AAC 兼容检查', proResCheck: 'ProRes 规格检查', extractAudio: '提取原编码音轨',
  keepEditingSource: '按需另存转换前视频',
  audioEncode: '音频转码', audioCheck: '按源轨道处理音频', fastClip: '快速截取片段', preciseClip: '精确截取片段',
  splitChapters: '按章节另存', removeSegments: '裁剪匹配段落', embedSubtitles: '嵌入字幕', writeMediaInfo: '写入媒体信息',
  exportPackAudio: '另存独立音轨', normalizeAudio: '测量并统一响度', transcribe: '本地转写字幕', sidecars: '仅导出附属文件', unconfirmed: '下载时确认',
}

const encodingSteps = new Set<SimulatedProcessingStep>(['videoEncode', 'audioEncode', 'normalizeAudio', 'preciseClip', 'transcribe'])
const actionsWithNotice = new Set<PlanReviewRow['action']>([
  'pauseOnArchive', 'pauseOnFilter', 'afterPause', 'excluded', 'excludedNoAudio', 'archived', 'duplicate', 'saveAgain', 'filtered',
])
const actionBadges: Partial<Record<PlanReviewRow['action'], { color: string; label: string }>> = {
  pauseOnArchive: { color: 'amber', label: '预计暂停点' },
  pauseOnFilter: { color: 'amber', label: '预计暂停点' },
  afterPause: { color: 'neutral', label: planOutcomeLabels.paused },
  excluded: { color: 'neutral', label: planOutcomeLabels.excluded },
  excludedNoAudio: { color: 'neutral', label: '已排除 · 预计无音轨' },
  archived: { color: 'neutral', label: planOutcomeLabels.archived },
  filtered: { color: 'amber', label: planOutcomeLabels.filtered },
  duplicate: { color: 'amber', label: planOutcomeLabels.duplicate },
  reuse: { color: 'green', label: '复用' },
}

function normalizeSearch(text: string) {
  return text.normalize('NFKC').toLocaleLowerCase()
}

function sidecarDescription(file: NonNullable<SimulatedPlanRow['sidecars']>[number]) {
  return [sidecarLabel[file.kind], file.language].filter(Boolean).join(' · ')
}

function ProcessingSteps({ steps }: { steps: SimulatedProcessingStep[] }) {
  return <div className="download-processing-steps">
    {steps.map(step => <span className="download-processing-chip" key={step}
      data-encoding={encodingSteps.has(step)}>{processingLabels[step]}</span>)}
  </div>
}

function PlannedFiles({ row }: { row: SimulatedPlanRow }) {
  const steps = row.processing ?? []
  const differsByFile = new Set(row.files.map(file => file.processing?.join('/') ?? '')).size > 1
  const audio = videoAudioSummary(row.videoAudio)
  const showFileAudio = (row.videoAudio?.length ?? 0) > 1
  return <div className="download-plan-files">
    {row.formatCheck && <p>{planFormatCheckLabels[row.formatCheck]}</p>}
    {audio && <p className="download-plan-audio" data-no-audio={row.videoAudio?.includes('silent')}>
      <Icon name="audio" tiny />{audio}
    </p>}
    {steps.length > 0 && <div className="download-processing">
      <span>预计处理</span>
      <ProcessingSteps steps={steps} />
      {(steps.includes('editingCheck') || steps.includes('proResCheck')) && <p>下载后检查轨道规格，按需转码。</p>}
    </div>}
    {row.files.map(file => <div className="download-plan-file" key={file.name}>
      <span>预计文件名</span>
      <code>{file.name}</code>
      {file.bytes !== null && <span>{file.approximate ? '约 ' : ''}{formatSize(file.bytes)}</span>}
      {showFileAudio && file.videoAudio && <span className={file.videoAudio === 'silent' ? 'download-plan-warning' : undefined}>
        {videoAudioLabels[file.videoAudio]}
      </span>}
      {differsByFile && file.processing?.length ? <ProcessingSteps steps={file.processing} /> : null}
    </div>)}
    {row.sidecars?.length ? <details className="download-plan-sidecars" open={row.sidecars.length <= 6}>
      <summary>预计附属文件 <small>{row.sidecars.length} 项</small></summary>
      <ul aria-label="预计附属文件">
        {row.sidecars.map(file => <li className="download-plan-file" key={file.name}>
          <span>{sidecarDescription(file)}</span>
          <code>{file.name}</code>
        </li>)}
      </ul>
    </details> : null}
    {row.tracks?.length ? <ul className="download-plan-tracks" aria-label="所选轨道">
      {row.tracks.map(track => <li key={track.id}>{trackDescription(track)}</li>)}
    </ul> : row.formatIds.length > 0 && <p>格式 ID {row.formatIds.join(' + ')}</p>}
    {row.subtitleFormats?.length ? <p>选中的来源字幕格式 · {row.subtitleFormats.map(format => format.toUpperCase()).join(' / ')}</p> : null}
    {row.sourceBytes !== null ? <p>{row.sourceSizeIncomplete ? '已知轨道大小' : '源媒体大小'}{' '}
      {row.approximate ? '约 ' : ''}{formatSize(row.sourceBytes)}
      {row.sourceSizeIncomplete && '，其余轨道大小未知。'}</p>
      : row.formatIds.length > 0 && <p>源媒体大小未知</p>}
    {row.warning && <p className="download-plan-warning">{row.warning}</p>}
    {row.rateLimitedUntil !== undefined && <p className="download-plan-warning">最早可重试时间{' '}
      <time dateTime={new Date(row.rateLimitedUntil * 1000).toISOString()}>{displaySchedule(row.rateLimitedUntil)}</time></p>}
  </div>
}

export default function DownloadPreview({ draft, context, onClose, onConfirm, onItemsChange, onPreferencesChange, onAdjustAudio, onOpenLibraryTask, restored, saveCopy, sourceRestore }: {
  draft: EnqueueDraft
  context: Pick<DownloadEditorContext, 'defaultDestination' | 'libraryTasks' | 'transcription' | 'onTranscriptionInstalled'>
  onClose: () => void
  onConfirm: (allowDuplicate?: true, excluded?: ReadonlySet<string>) => Promise<boolean>
  onItemsChange: (items: MediaItem[], change: PlanItemsChange) => void
  onPreferencesChange: (preferences: EnqueuePreferences) => void
  onAdjustAudio: (excluded?: ReadonlySet<string>) => void
  onOpenLibraryTask?: (id: string) => void
  saveCopy?: true
  sourceRestore?: { tracks?: SourceTrackDescription[]; onEdit: () => void }
  restored?: {
    filename: string
    transcription?: TranscriptionSettingsValue
    editing: boolean
    onEdit: (excluded?: ReadonlySet<string>, focus?: 'transcription') => void
  }
}) {
  const { defaultDestination, libraryTasks, transcription, onTranscriptionInstalled } = context
  const [plan, setPlan] = useState<EnqueuePreview | null>(null)
  const [revision, setRevision] = useState(0)
  const [selectedPreview, setSelectedPreview] = useState<SelectionPreview>()
  const [loading, setLoading] = useState(true)
  const [simulatedRows, setSimulatedRows] = useState(() => new Map<string, SimulatedPlanRow>())
  const [omitFiltered, setOmitFiltered] = useState(false)
  const [omitSilent, setOmitSilent] = useState(false)
  const [removedItems, setRemovedItems] = useState<RemovedPlanItem[]>([])
  const [simulationRun, setSimulationRun] = useState<{ continuous: boolean; stopping: boolean; singleKey?: string }>()
  const activeSimulation = useRef<AbortController | null>(null)
  const [simulationError, setSimulationError] = useState('')
  const [committing, setCommitting] = useState(false)
  const [editingOrder, setEditingOrder] = useState(false)
  const [search, setSearch] = useState('')
  const [onlyNotices, setOnlyNotices] = useState(false)
  const [outcomeFilter, setOutcomeFilter] = useState<PlanOutcome | 'all'>('all')
  const [error, setError] = useState('')
  const [exporting, setExporting] = useState<ExportChoice>()
  const [exportNotice, setExportNotice] = useState('')
  const [exportError, setExportError] = useState('')
  const [pickingFolder, setPickingFolder] = useState(false)
  const [editingSchedule, setEditingSchedule] = useState(false)
  const [savedSourceKey, setSavedSourceKey] = useState<string>()
  const [savedVersionId, setSavedVersionId] = useState<string>()
  const findSavedVersions = useMemo(() => indexCompletedDownloads(libraryTasks ?? []), [libraryTasks])
  const savedVersion = savedVersionId ? libraryTasks?.find(task => task.id === savedVersionId && task.status === 'done') : undefined
  const restoredTranscription = restored ? draft.options.afterDownloadTranscription : undefined
  const checkingTranscription = Boolean(restoredTranscription && !restored?.editing)
  const { state: transcriptionModel } = useTranscriptionReadiness(restored?.transcription, checkingTranscription)
  const { configured: translationKey } = useDeepSeekReadiness(checkingTranscription && restoredTranscription?.translateToChinese === true)
  const readyToTranscribe = automaticTranscriptionReady(restoredTranscription, transcriptionModel, translationKey)
  const transcriptionChecking = transcriptionModel === 'checking' || (restoredTranscription?.translateToChinese && translationKey === undefined)

  useEffect(() => () => {
    activeSimulation.current?.abort()
    activeSimulation.current = null
  }, [])

  useEffect(() => {
    let current = true
    const preferences = saveCopy ? { ...draft.preferences, allowDuplicate: saveCopy } : draft.preferences
    api.previewEnqueue(draft.items, draft.options, preferences).then(result => {
      if (current) setPlan(result)
    }, failure => {
      if (current) {
        setPlan(null)
        setError(message(failure))
      }
    }).finally(() => { if (current) setLoading(false) })
    return () => { current = false }
  }, [draft, revision, saveCopy])

  const positions = new Map(draft.items.map((item, index) => [mediaIdentity(item), index]))
  const savedSource = savedSourceKey ? draft.items[positions.get(savedSourceKey) ?? -1] : undefined
  const rows = plan?.rows ? (loading ? plan.rows.filter(row => positions.has(row.key)).sort((left, right) =>
    (positions.get(left.key) ?? Infinity) - (positions.get(right.key) ?? Infinity)) : plan.rows) : []
  const busy = committing || exporting !== undefined || pickingFolder
  const canReorder = !loading && !busy && !simulationRun
  const mergeRequested = Boolean(draft.preferences.batchMerge || plan?.batchMerge)
  const merge = plan?.batchMerge
  const allowsRemoval = rows.length > (mergeRequested ? 2 : 1)
  const lastRemoved = removedItems.at(-1)
  const reportCount = rows.length + removedItems.length
  const ready = rows.filter(row => !row.duplicate).length
  const duplicates = rows.length - ready
  const duplicateOnly = !mergeRequested && ready === 0 && duplicates > 0
  const scheduledAt = draft.preferences.scheduledAt
  const liveCheckInterval = draft.options.advanced?.waitForVideo
  const scheduledLiveAt = draft.items.length === 1 ? scheduledBroadcastTime(draft.items[0]) : undefined
  const expired = scheduledAt !== undefined && scheduledAt * 1000 <= Date.now()
  const failureLimit = draft.preferences.batchFailureLimit
  const successLimit = draft.preferences.batchSuccessLimit
  const stopOnArchive = draft.preferences.batchStopOnArchive === true && !duplicateOnly && !saveCopy
  const firstArchive = stopOnArchive ? rows.findIndex(row => row.archived) : -1
  const previewable = rows.filter((row, index) => (duplicateOnly || (!row.duplicate && !row.archived)) &&
    (firstArchive < 0 || index < firstArchive))
  const reviewKeys = new Set(previewable.filter(row => positions.has(row.key)).map(row => row.key))
  const reviewItems = [...reviewKeys].flatMap(key => {
    const index = positions.get(key)
    return index === undefined ? [] : [draft.items[index]]
  })
  const checkedRows = [...reviewKeys].flatMap(key => {
    const details = simulatedRows.get(key)
    return details ? [details] : []
  })
  const incomplete = checkedRows.filter(missingPlanDetails)
  const now = useRetryClock(incomplete.map(row => row.rateLimitedUntil))
  const retryKeys = new Set(incomplete.filter(row => (row.rateLimitedUntil ?? 0) <= now).map(row => row.key))
  const clipCount = clipRanges(draft.options).length
  const removals = normalizeRemoval(draft.options.removeRanges ?? [])
  const audioPreference = !draft.options.advanced?.formatSelector?.trim() && normalizedAudioPreference(draft.options.audioPreference)
  const videoCodecPreference = !draft.options.advanced?.formatSelector?.trim() && draft.options.videoCodecPreference
  const videoPicture = !draft.options.advanced?.formatSelector?.trim() && draft.options.videoPicturePreference
  const formatSort = describeFormatSort(draft.options.advanced?.formatSort)
  const fixup = mediaFixupModes.find(mode => mode.id === draft.options.advanced?.mediaFixup)
  const filenameRuleCount = draft.options.advanced?.filenameReplacements?.length ?? 0
  const loudness = activeAudioLoudness(draft.options)
  const { httpChunkSizeKib, fileAccessRetries, fileAccessRetryDelay, extractorRetry } = draft.options.transfer ?? {}
  const fileRetryWait = retryDelayLabel(fileAccessRetryDelay)
  const extractorRetryWait = retryDelayLabel(extractorRetry?.delay)
  const { mode, subtitleFormat, subtitleSourceFormats, includeSubtitles, packSubtitles } = draft.options
  const includesMedia = mode === 'video' || mode === 'audio' || (mode === 'pack' && draft.options.packVideo)
  const savesSubtitles = mode === 'subs' || (mode === 'video' && includeSubtitles) || (mode === 'pack' && packSubtitles)
  const nativeSubtitles = subtitleFormat === 'original' && savesSubtitles
  const subtitlePreference = (savesSubtitles || draft.options.advanced?.embedSubtitles) &&
    !draft.options.subtitleLanguage && !draft.options.subtitleTracks?.length ? draft.options.subtitlePreference : undefined
  const subtitleMode = subtitleSelectionModes.find(option => option.id === (subtitlePreference?.mode ?? 'first'))
  const hls = hlsSectionLabel(draft.options.hlsSections)
  const selectionRules = describeSelectionRules(draft.options.selection)
  const mediaTags = draft.options.advanced?.mediaTags
  const tagByCollection = draft.options.advanced?.tagByCollection
  const reviewedMedia = checkedRows.filter(row => !row.filtered && !missingPlanDetails(row))
  const processingCount = reviewedMedia.filter(row => row.processing?.some(step => encodingSteps.has(step))).length
  const silentRows = reviewedMedia.filter(row => row.videoAudio?.includes('silent'))
  const canOmitSilent = !mergeRequested && rows.length > 1 && silentRows.length > 0
  const filteredKeys = new Set(checkedRows.filter(row => row.filtered).map(row => row.key))
  const excludedNoAudio = new Set(omitSilent && canOmitSilent ? silentRows.map(row => row.key) : [])
  const excluded = new Set([...excludedNoAudio, ...(omitFiltered && !mergeRequested ? filteredKeys : [])])
  const editorExclusions = new Set([...excluded, ...removedItems.map(removed => mediaIdentity(removed.item))])
  const exportItems = excluded.size ? draft.items.filter(item => !excluded.has(mediaIdentity(item))) : draft.items
  const selectionKey = excluded.size > 0 && exportItems.length > 0 ? JSON.stringify([...excluded].sort()) : undefined
  const currentSelection = selectedPreview?.draft === draft && selectedPreview.revision === revision &&
    selectedPreview.key === selectionKey ? selectedPreview.value : undefined
  const selectionError = typeof currentSelection === 'string' ? currentSelection : undefined
  const selectionPlan = typeof currentSelection === 'object' ? currentSelection : undefined
  const checkingSelection = !loading && !simulationRun && selectionKey !== undefined && currentSelection === undefined
  const canFinalize = canReorder && (selectionKey === undefined || selectionPlan !== undefined)

  useEffect(() => {
    const key = selectionKey
    if (!checkingSelection || key === undefined) return
    let current = true
    const omitted = new Set<string>(JSON.parse(key))
    const items = draft.items.filter(item => !omitted.has(mediaIdentity(item)))
    const preferences = saveCopy ? { ...draft.preferences, allowDuplicate: saveCopy } : draft.preferences
    const finish = (value: EnqueuePreview | string) => {
      if (current) setSelectedPreview({ draft, revision, key, value })
    }
    api.previewEnqueue(items, draft.options, preferences).then(finish, failure => finish(message(failure)))
    return () => { current = false }
  }, [checkingSelection, draft, revision, saveCopy, selectionKey])

  const selectedFolders = new Map(selectionPlan?.rows.map(row => [row.key, row.folderName]))
  const activeRows = rows.filter(row => !excluded.has(row.key))
  const commonFolder = activeRows.length && activeRows.every(row => row.destination === activeRows[0].destination)
    ? activeRows[0].destination : null
  const toEnqueue = (duplicateOnly ? duplicates : ready) - excluded.size
  const stopOnFiltered = draft.preferences.batchStopOnFiltered === true && toEnqueue > 1
  const firstBoundary = rows.findIndex((row, index) => index === firstArchive ||
    (stopOnFiltered && filteredKeys.has(row.key) && !excluded.has(row.key)))
  const targets = rows
    .filter((row, index) => (firstBoundary < 0 || index < firstBoundary) &&
      (duplicateOnly || (!row.duplicate && !row.archived)) && !filteredKeys.has(row.key) && !excludedNoAudio.has(row.key))
    .map(row => ({ directory: row.destination, includesMedia, detail: simulatedRows.get(row.key) }))
  if (merge) targets.push({ directory: merge.destination, includesMedia: false, detail: undefined })
  const locations = selectionKey ? selectionPlan?.storage : plan?.storage
  const storage = loading ? [] : storageGroups(locations ?? [], targets)
  const storageWarnings = storage.map(storageWarning).filter(Boolean)
  const locationWarning = storageWarnings.length > 1
    ? `${storageWarnings.length} 处保存位置需要检查` : storageWarnings[0]
  const terms = normalizeSearch(search).trim().split(/\s+/).filter(Boolean)
  const filteredReview = terms.length > 0 || onlyNotices || outcomeFilter !== 'all'
  const outcomeCounts = new Map<PlanOutcome, number>()
  const rowContext = { firstBoundary, firstArchive, excluded, excludedNoAudio, duplicateOnly, mergeRequested, saveCopy }
  const listRows = rows.map((row, index) => {
    const detail = reviewKeys.has(row.key) ? simulatedRows.get(row.key) : undefined
    const status = planReviewStatus(detail)
    const action = planReviewAction(row, index, status, rowContext)
    const outcome = planOutcome(action, status)
    outcomeCounts.set(outcome, (outcomeCounts.get(outcome) ?? 0) + 1)
    const notice = actionsWithNotice.has(action) ||
      Boolean(row.existingTaskSkippedFragments || detail?.warning || detail?.rateLimitedUntil || detail?.videoAudio?.includes('silent'))
    return { row, index, detail, status, action, outcome, notice }
  })
  const outcomeTypes = Object.keys(planOutcomeLabels) as PlanOutcome[]
  const resultSummary = outcomeTypes.flatMap(outcome => {
    const count = outcomeCounts.get(outcome)
    return count && outcome !== 'excluded' && outcome !== 'duplicate' ? [`${planOutcomeLabels[outcome]} ${count} 项`] : []
  })
  const noticeCount = listRows.filter(entry => entry.notice).length
  const reusedWithMissingFragments = rows.filter(row => row.existingTaskSkippedFragments).length
  const visibleRows = listRows.filter(({ row, detail, notice, outcome }) => {
    if ((onlyNotices && !notice) || (outcomeFilter !== 'all' && outcomeFilter !== outcome)) return false
    if (!terms.length) return true
    const fields = [row.title, expectedFolder(row), videoAudioSummary(detail?.videoAudio), ...(detail?.files.map(file => file.name) ?? []),
      ...(detail?.sidecars?.map(file => file.name) ?? [])].filter(Boolean).join(' ')
    const match = normalizeSearch(fields)
    return terms.every(term => match.includes(term))
  })
  const visibleKeys = filteredReview ? new Set(visibleRows.map(({ row }) => row.key)) : reviewKeys
  const reviewScope = filteredReview ? reviewItems.filter(item => visibleKeys.has(mediaIdentity(item))) : reviewItems
  const pendingReview = reviewScope.filter(item => !simulatedRows.has(mediaIdentity(item)))
  const readyToRetry = reviewScope.filter(item => retryKeys.has(mediaIdentity(item)))
  const incompleteInScope = incomplete.filter(row => visibleKeys.has(row.key))
  const itemsToReview = pendingReview.length > 0 ? pendingReview : filteredReview ? reviewScope.filter(item => {
    const detail = simulatedRows.get(mediaIdentity(item))
    return detail && (!missingPlanDetails(detail) || retryKeys.has(detail.key))
  }) : reviewItems
  const batchCount = Math.min(itemsToReview.length, simulationPageSize)
  const nextBatchLabel = filteredReview ? '核对当前结果' : '核对下一批'
  const recheckLabel = filteredReview ? '重新核对当前结果' :
    reviewItems.length > simulationPageSize ? '重新核对全部' : '重新核对'
  const reviewLabel = simulationRun ? '正在核对…' :
    !filteredReview && !checkedRows.length ? (selectionRules.length ? '核对筛选和文件' : '核对成品与处理方式') :
    pendingReview.length > 0 ? `${nextBatchLabel} · ${batchCount} 项` : recheckLabel

  function move(index: number, direction: -1 | 1) {
    if (!canReorder) return
    const from = positions.get(rows[index].key)
    const other = rows[index + direction]
    const to = other && positions.get(other.key)
    if (from === undefined || to === undefined) return
    const items = draft.items.slice()
    items[from] = draft.items[to]
    items[to] = draft.items[from]
    updateItems(items, 'order')
  }

  function updateItems(items: MediaItem[], change: PlanItemsChange) {
    setLoading(true)
    setError('')
    setExportNotice('')
    onItemsChange(items, change)
  }

  function removeItem(row: EnqueuePreviewRow, rowIndex: number) {
    if (!canReorder || !allowsRemoval) return
    const index = positions.get(row.key)
    if (index === undefined) return
    const items = draft.items.slice()
    const [item] = items.splice(index, 1)
    const report: PlanReviewRow = { ...reviewRow(listRows[rowIndex]), action: 'excludedManually' }
    setRemovedItems(previous => [...previous, { item, index, report }])
    updateItems(items, { key: row.key, selected: false })
  }

  function restoreItem() {
    if (!canReorder || !lastRemoved) return
    const items = draft.items.slice()
    items.splice(lastRemoved.index, 0, lastRemoved.item)
    setRemovedItems(previous => previous.slice(0, -1))
    updateItems(items, { key: mediaIdentity(lastRemoved.item), selected: true })
  }

  async function simulate(requested: MediaItem[], continuous = false, restart = false) {
    if (!requested.length || activeSimulation.current) return
    const controller = new AbortController()
    activeSimulation.current = controller
    const items = continuous ? requested : requested.slice(0, simulationPageSize)
    setSimulationRun({ continuous, stopping: false, singleKey: requested.length === 1 ? mediaIdentity(requested[0]) : undefined })
    setSimulationError('')
    setExportNotice('')
    if (restart) {
      setSimulatedRows(new Map())
      setOmitFiltered(false)
      setOmitSilent(false)
    }
    try {
      for (let start = 0; start < items.length && !controller.signal.aborted; start += simulationPageSize) {
        const batch = items.slice(start, start + simulationPageSize)
        const keys = new Set(batch.map(mediaIdentity))
        const result = await api.simulateDownloadPlan(batch, draft.options)
        if (activeSimulation.current !== controller) return
        const received = new Map(result.rows.filter(row => keys.has(row.key)).map(row => [row.key, row]))
        setSimulatedRows(previous => new Map([...previous, ...received]))
        if (received.size !== keys.size) throw new Error('这批核对结果不完整。可以继续核对尚未返回的条目。')
      }
    } catch (failure) {
      if (activeSimulation.current === controller) setSimulationError(message(failure))
    } finally {
      if (activeSimulation.current === controller) {
        activeSimulation.current = null
        setSimulationRun(undefined)
      }
    }
  }

  function resetPreview() {
    setSimulatedRows(new Map())
    setOmitFiltered(false)
    setOmitSilent(false)
    setSimulationError('')
    setLoading(true)
    setError('')
    setExportNotice('')
  }

  function refresh() {
    setPlan(null)
    resetPreview()
    setRevision(previous => previous + 1)
  }

  function refreshStorage() {
    setLoading(true)
    setRevision(previous => previous + 1)
  }

  function changePreferences(updates: EnqueuePreferences) {
    setLoading(true)
    setError('')
    setExportNotice('')
    onPreferencesChange({ ...draft.preferences, ...updates })
  }

  async function chooseFolder() {
    setPickingFolder(true)
    setError('')
    try {
      const current = draft.preferences.destinationOverride || defaultDestination
      const unavailable = plan?.storage?.some(location => location.path === current && storageNeedsAttention(location))
      const folder = await open({ title: '选择本次保存位置', defaultPath: !unavailable ? current || undefined : undefined,
        directory: true, multiple: false })
      if (folder) changePreferences({ destinationOverride: folder })
    } catch (failure) {
      setError(message(failure))
    } finally {
      setPickingFolder(false)
    }
  }

  function expectedFolder(row: EnqueuePreviewRow) {
    if (excluded.has(row.key)) return undefined
    return selectionKey ? selectedFolders.get(row.key) : row.folderName
  }

  function reviewRow({ row, detail, status, action }: typeof listRows[number]): PlanReviewRow {
    const item = draft.items[positions.get(row.key) ?? -1]
    const tracks = detail?.tracks?.length ? detail.tracks.map(trackDescription) :
      detail?.formatIds.length ? ['格式 ID ' + detail.formatIds.join(' + ')] : []
    if (detail?.formatCheck) tracks.unshift(planFormatCheckLabels[detail.formatCheck])
    const audio = videoAudioSummary(detail?.videoAudio)
    if (audio) tracks.unshift(audio)
    if (detail?.videoAudio && detail.videoAudio.length > 1) {
      for (const file of detail.files) {
        if (file.videoAudio) tracks.push(`${file.name} · ${videoAudioLabels[file.videoAudio]}`)
      }
    }
    if (detail?.subtitleFormats?.length) tracks.push('来源字幕格式 · ' + detail.subtitleFormats.map(format => format.toUpperCase()).join(' / '))
    return {
      title: row.title, source: row.source, sourceIndex: item?.sourceIndex ?? item?.playlistIndex ?? undefined,
      action, status, folderName: expectedFolder(row),
      files: detail?.files.map(file => file.name),
      sidecars: detail?.sidecars?.map(file => `${sidecarDescription(file)} · ${file.name}`),
      tracks, processing: detail?.processing?.map(step => processingLabels[step]),
      sourceBytes: detail?.sourceBytes, approximate: detail?.approximate,
      sourceSizeIncomplete: detail?.sourceSizeIncomplete,
      rateLimitedUntil: detail?.rateLimitedUntil,
      warning: row.existingTaskSkippedFragments
        ? [detail?.warning, '已有版本曾跳过缺失分片'].filter(Boolean).join(' · ')
        : detail?.warning,
    }
  }

  async function save(format: ExportChoice) {
    setExporting(format)
    setExportNotice('')
    setExportError('')
    try {
      const count = format === 'review' ? await api.exportDownloadPlanReview(reportRows(), includesMedia) :
        await api.exportDownloadPlan(exportItems, draft.options, draft.preferences, format)
      if (count !== null) setExportNotice(format === 'review' ? `已导出 ${count} 项核对结果。` :
        format === 'json' ? `已保存 ${count} 项。可在「任务文件」打开。` : `已导出 ${count} 项选集。`)
    } catch (failure) {
      setExportError(message(failure))
    } finally {
      setExporting(undefined)
    }
  }

  function reportRows() {
    const report = listRows.map(reviewRow)
    for (const removed of removedItems.slice().reverse()) report.splice(removed.index, 0, removed.report)
    return report
  }

  async function confirm() {
    if (!readyToTranscribe) return
    if (scheduledAt !== undefined && scheduledAt * 1000 <= Date.now()) {
      setError('计划开始时间已过，请返回修改时间。')
      return
    }
    setCommitting(true)
    setError('')
    try {
      if (await onConfirm(duplicateOnly || saveCopy ? true : undefined, excluded.size ? excluded : undefined)) onClose()
      else setError('入队失败。请重新预览以检查当前保存位置和设置。')
    } catch (failure) {
      setError(message(failure))
    } finally {
      setCommitting(false)
    }
  }

  return <>
  <Modal title="下载计划" className="download-plan-dialog" onClose={onClose} closeDisabled={busy}>
    <div className="download-plan-body">
    <div className="download-plan-location">
      <div className="download-plan-tools">
        <button type="button" className="secondary-button" disabled={busy || Boolean(simulationRun)} onClick={() => void chooseFolder()}>
          <Icon name="folder" tiny />{pickingFolder ? '正在选择…' : '更改保存位置'}
        </button>
        {draft.preferences.destinationOverride && <button type="button" className="media-link-button" disabled={busy || Boolean(simulationRun)}
          onClick={() => changePreferences({ destinationOverride: undefined })}>使用默认位置</button>}
        {storage.length > 0 && <button type="button" className="media-link-button" disabled={!canReorder}
          onClick={refreshStorage}>刷新可用空间</button>}
      </div>
      {storage.length > 0 && <ul className="download-plan-storage" aria-label="保存位置检查">
        {storage.map(group => {
          const coverage = storageCoverage(group)
          return <li key={group.path} data-warning={storageNeedsAttention(group.storage) || group.shortfall > 0}>
            {storage.length > 1 && <span className="download-plan-path" title={group.path}>{group.path}</span>}
            <span>{storageLabel(group.storage)}</span>
            {group.sourceBytes > 0 && <p>已知源文件{group.approximate ? '约' : '合计'} {formatSize(group.sourceBytes)}
              {group.shortfall > 0 && '，空间可能不足。'}</p>}
            {coverage && <span>{coverage}</span>}
          </li>
        })}
      </ul>}
    </div>
    {liveCheckInterval != null && <p className="field-hint">
      开播后自动录制，开播检查之间至少间隔 {liveCheckInterval} 秒。
    </p>}
    {sourceRestore && <section className="download-plan-restored" aria-label="原选轨核对">
      {sourceRestore.tracks?.length ? <>
        <p className="detail-text">已匹配的原选轨{sourceRestore.tracks.every(track => track.kind === 'video') && ' · 仅画面，无声'}</p>
        <ul className="output-review-tracks saved-source-tracks" aria-label="已匹配的原选轨" role="list">
          {sourceRestore.tracks.map(track => <li key={track.id}><span>{trackDescription(track)}</span></li>)}
        </ul>
      </> : null}
      <div className="download-plan-tools">
        <button type="button" className="secondary-button" disabled={!canReorder} onClick={sourceRestore.onEdit}>
          <Icon name="settings" tiny />调整下载选项
        </button>
      </div>
    </section>}
    {restored && <div className="download-plan-restored">
      <p className="detail-text" title={restored.filename}>已打开 {restored.filename}</p>
      <div className="download-plan-tools">
        <button type="button" className="secondary-button" disabled={!canReorder} onClick={() => restored.onEdit(editorExclusions)}>
          <Icon name="settings" tiny />编辑下载选项
        </button>
        <button type="button" className="secondary-button" disabled={!canReorder}
          onClick={() => setEditingSchedule(true)}>{scheduledAt === undefined ? '设置开始时间' : '修改开始时间'}</button>
        {scheduledAt !== undefined && <button type="button" className="media-link-button" disabled={!canReorder}
          onClick={() => changePreferences({ scheduledAt: undefined })}>改为普通排队</button>}
      </div>
      {expired && <p className="detail-text" role="status">保存的开始时间已过。请选择新的开始时间，或改为普通排队。</p>}
      {!readyToTranscribe && <div className="download-plan-notice">
        <p role="status">{transcriptionChecking ? '正在检查本机转写设置…' : transcriptionModel !== 'ready' ? '请先在本机启用语音转写。' : '此计划需要 DeepSeek 密钥。'}</p>
        {!transcriptionChecking && <button className="media-link-button" type="button" disabled={!canReorder}
          onClick={() => restored.onEdit(excluded, 'transcription')}>设置下载后转写</button>}
      </div>}
    </div>}
    <div className="download-plan-meta">
      <span>{describeContent(draft.options, draft.items.length === 1 ? draft.items[0] : undefined)}{clipCount > 0 && ` · 每项 ${clipCount} 个片段`}{hls && ' · ' + hls}</span>
      {draft.options.afterDownloadTranscription && <span>下载后转写 · {automaticTranscriptionOutputs[draft.options.afterDownloadTranscription.output]}
        {' · ' + transcriptionOutputLanguages[transcriptionOutputLanguage(draft.options.afterDownloadTranscription)]}</span>}
      {removals.length > 0 && <details>
        <summary>移除 {removals.length} 段 · 保留并拼接其余内容</summary>
        <ul aria-label="将移除的时间范围">{removals.map(range => <li key={range.start}>
          {formatClipTime(range.start)}–{formatClipTime(range.end)}
        </li>)}</ul>
      </details>}
      {draft.orderLabel && <span>入队顺序 · {draft.orderLabel}</span>}
      {draft.options.keepEditingSource && <span>{draft.options.editCompatibleMp4 || draft.options.container === 'mov'
        ? '需要剪辑转换时另存输入视频' : '换封装或转码时另存输入视频'}</span>}
      {draft.options.keepAudioSource && <span>提取或转码时另存转换前媒体</span>}
      {draft.options.advanced?.thumbnailChoice && draft.items.some(item => mediaIdentity(item) === draft.options.advanced?.thumbnailChoice?.mediaKey)
        && <span>保存已指定的来源封面</span>}
      <span>{scheduledAt === undefined ? '普通排队' : '计划开始 ' + displaySchedule(scheduledAt)}</span>
      {liveCheckInterval != null && scheduledLiveAt !== undefined && <span>来源预计开播{' '}
        <time dateTime={new Date(scheduledLiveAt * 1000).toISOString()}>{displaySchedule(scheduledLiveAt)}</time></span>}
      {draft.options.liveLimitSeconds && <span>录到 {formatDuration(draft.options.liveLimitSeconds)} 自动保存</span>}
      {failureLimit && (toEnqueue > 1 || (mergeRequested && ready > 0)) ?
        <span>本批累计失败 {failureLimit} 次后暂停</span> : null}
      {successLimit && (toEnqueue > 1 || (mergeRequested && ready > 0)) ?
        <span>本批成功完成 {successLimit} 项后暂停</span> : null}
      {(stopOnArchive || stopOnFiltered) && <span>按顺序处理 · {stopOnArchive && stopOnFiltered ? '命中归档或筛选未通过时暂停' :
        stopOnArchive ? '命中归档时暂停' : '筛选未通过时暂停'}</span>}
      {audioPreference && <span>
        音轨偏好 · {audioPreferenceLabel(audioPreference)} · {audioPreference.fallback === 'required' ? '无匹配时停止' : '无匹配时自动'}
      </span>}
      {videoCodecPreference && <span>源视频编码 · {videoCodecPreference.required ? '仅选' : '优先'} {videoCodecLabels[videoCodecPreference.codec]}</span>}
      {videoPicture && <span>源画面规格 · {videoPicture.required ? '仅选' : '优先'} {videoPictureLabel(videoPicture)}</span>}
      {formatSort && <span>源格式排序 · {formatSort}{draft.options.advanced?.formatSortForce && ' · 强制优先'}</span>}
      {loudness && <span>{mode === 'audio' ? '音频响度' : '独立音轨响度'} · {loudnessLabels[loudness]}</span>}
      {httpChunkSizeKib !== undefined && <span>HTTP 直链分块 · 约 {formatSize(httpChunkSizeKib * 1024)}</span>}
      {draft.options.transfer?.httpConnections !== undefined && <span>HTTP 多连接 · {draft.options.transfer.httpConnections} 条</span>}
      {draft.options.transfer?.keepFragments && <span>原始分片 · 有可保存的分片时另存 ZIP</span>}
      {draft.options.keepSourceTracks && <span>原始分轨 · 合并时另存视频轨和音轨</span>}
      {extractorRetry && <span>来源解析重试 · {extractorRetry.count === 0 ? '关闭' : `最多 ${extractorRetry.count} 次`}
        {extractorRetry.count > 0 && extractorRetryWait && ` · ${extractorRetryWait}`}
      </span>}
      {(fileAccessRetries !== undefined || fileRetryWait) && <span>
        文件访问重试 · {fileAccessRetries === 0 ? '关闭' : fileAccessRetries === undefined ? '引擎默认次数' : `最多 ${fileAccessRetries} 次`}
        {fileRetryWait && fileAccessRetries !== 0 && ` · ${fileRetryWait}`}
      </span>}
      {subtitlePreference && <span>字幕语种 · {subtitleMode?.label} · {subtitlePreference.languages.join(subtitlePreference.mode && subtitlePreference.mode !== 'first' ? '、' : ' → ')}</span>}
      {nativeSubtitles && Boolean(subtitleSourceFormats?.length) &&
        <span>字幕格式优先级 · {subtitleSourceFormats?.map(format => format.toUpperCase()).join(' → ')}</span>}
      {selectionRules.length > 0 && <span>下载筛选 · {selectionRules.join(' · ')}</span>}
      {fixup && <span>媒体兼容性检查 · {fixup.label}</span>}
      {filenameRuleCount > 0 && <span>文件名清理 · {filenameRuleCount} 条规则</span>}
      {(draft.options.advanced?.filenameStemLimit || draft.options.advanced?.asciiFilenames) && <span>
        文件命名{draft.options.advanced.filenameStemLimit && ` · 主体最多 ${draft.options.advanced.filenameStemLimit} 字节`}
        {draft.options.advanced.asciiFilenames && ' · ASCII'}
      </span>}
      {fileTimeChoices.filter(choice => choice.id === draft.options.advanced?.fileTime).map(choice =>
        <span key={choice.id}>文件修改时间 · {choice.label}</span>)}
      {tagByCollection ? <span className="download-plan-tags">按合集组织标签</span> :
        mediaTags && <span className="download-plan-tags">写入标签 · {mediaTagSummary(mediaTags)}</span>}
    </div>
    {loading && <p className="detail-text" role="status">正在核对队列和保存位置…</p>}
    {checkingSelection && <p className="detail-text" role="status">正在核对剩余条目的保存位置…</p>}
    {lastRemoved && <div className="download-plan-tools download-plan-removed">
      <p role="status" title={lastRemoved.item.title}>本次已排除 {removedItems.length} 项 · 最近排除 {lastRemoved.item.title}</p>
      <button className="media-link-button" type="button" disabled={!canReorder} onClick={restoreItem}>恢复最近一项</button>
    </div>}
    {plan && <>
      {merge && <section className="download-plan-merge" aria-label="合并成品">
        <strong>{merge.title}</strong>
        <p>{mergeModes[merge.mode].label} · {rows.length} 项依序合并</p>
        <p className="download-plan-path" title={merge.destination}>合并成品位置 · {merge.destination}</p>
        {merge.folderName && <p className="download-plan-path" title={merge.folderName}>预计文件夹 · {merge.folderName}</p>}
        {reusedWithMissingFragments > 0 && <p className="output-notice">
          {reusedWithMissingFragments} 项复用的来源有缺段提示，合并成品可能缺少部分内容。
        </p>}
      </section>}
      <div className="download-plan-heading">
        <p className="download-plan-count" role="status">{mergeRequested
          ? `新增下载 ${ready} 项 · 复用 ${merge?.reused ?? duplicates} 项`
          : duplicateOnly || saveCopy ? `可另存 ${toEnqueue} 项`
            : `可入队 ${toEnqueue} 项${duplicates > 0 ? ` · 重复 ${duplicates} 项` : ''}`}</p>
        <div className="download-plan-tools">
          {rows.length > 1 && <button className="secondary-button" type="button" disabled={!canReorder}
            aria-pressed={editingOrder} onClick={() => setEditingOrder(previous => !previous)}>
            {editingOrder ? '完成排序' : '调整顺序'}
          </button>}
          {itemsToReview.length > 0 && <button className="secondary-button" type="button" disabled={!canReorder}
            onClick={() => void simulate(itemsToReview, !pendingReview.length && itemsToReview.length > simulationPageSize,
              !filteredReview && !pendingReview.length)}>
            {reviewLabel}
          </button>}
          {simulationRun?.continuous ? <button className="secondary-button" type="button" disabled={simulationRun.stopping}
            onClick={() => {
              activeSimulation.current?.abort()
              setSimulationRun({ ...simulationRun, stopping: true })
            }}>{simulationRun.stopping ? '本批结束后停止' : '停止连续核对'}</button> :
            pendingReview.length > simulationPageSize && <button className="secondary-button" type="button" disabled={!canReorder}
              onClick={() => void simulate(pendingReview, true)}>{filteredReview ? '连续核对当前结果 · ' : '连续核对剩余 '}{pendingReview.length} 项</button>}
        </div>
      </div>
      {commonFolder && <p className="download-plan-path" title={commonFolder}>{mergeRequested && '原视频保存位置 · '}{commonFolder}</p>}
      {firstBoundary >= 0 && <p className="detail-text">预计在「{rows[firstBoundary].title}」暂停本批。{firstBoundary === firstArchive ? '该项命中归档。' : '该项未通过下载筛选。'}实际暂停位置以执行时核对为准。</p>}
      {simulationRun && <p className="detail-text" role="status">正在查询本批媒体信息…</p>}
      {checkedRows.length > 0 && <div className="download-plan-review">
        <p className="detail-text" role="status">
          {filteredReview ? '全计划已查询' : '已查询'} {checkedRows.length} / {reviewItems.length} 项。
          {incomplete.length > 0 && `${incomplete.length} 项未取得详情。`}
          {rows.length > 1 && processingCount > 0 && `${processingCount} 项涉及转码、精确截取或转写。`}
          {includesMedia && '成品大小在处理后确定。合并、转码及临时文件可能需要额外空间。'}
        </p>
        {silentRows.length > 0 && <div className="download-plan-notice">
          <p role="status">{rows.length === 1 ? '这项下载包含预计无音轨的视频。' : `${silentRows.length} 项包含预计无音轨的视频。`}</p>
          <button className="media-link-button" type="button" disabled={!canReorder}
            onClick={() => onAdjustAudio(editorExclusions)}>调整声音设置</button>
        </div>}
        {canOmitSilent && <label className="checkline download-plan-filter">
          <input type="checkbox" checked={omitSilent} disabled={!canReorder}
            onChange={event => { setOmitSilent(event.currentTarget.checked); setExportNotice('') }} />
          <span>本次跳过这 {silentRows.length} 项{silentRows.some(row => row.files.length > 1 || row.sidecars?.length) && '，包括它们的片段和附属文件'}</span>
        </label>}
        {incompleteInScope.length > 0 && <button className="media-link-button" type="button" disabled={!canReorder || !readyToRetry.length}
          onClick={() => void simulate(readyToRetry, readyToRetry.length > simulationPageSize)}>
          {readyToRetry.length ? `重试未取得详情的 ${readyToRetry.length} 项` : '等待限流结束后可重试'}
        </button>}
      </div>}
      {!mergeRequested && filteredKeys.size > 0 && <label className="checkline download-plan-filter">
        <input type="checkbox" checked={omitFiltered} onChange={event => { setOmitFiltered(event.currentTarget.checked); setExportNotice('') }} disabled={busy} />
        <span>排除已核对且未通过筛选的 {filteredKeys.size} 项</span>
      </label>}
      {rows.length > 1 && <div className="download-plan-find">
        <label className="task-search">
          <Icon name="search" />
          <input type="search" aria-label="搜索计划条目" placeholder="搜索标题或文件名"
            value={search} onChange={event => setSearch(event.currentTarget.value)} />
        </label>
        {(outcomeCounts.size > 1 || outcomeFilter !== 'all') &&
          <select className="download-plan-outcome-filter" aria-label="按预计处理筛选" value={outcomeFilter}
            onChange={event => setOutcomeFilter(event.currentTarget.value as PlanOutcome | 'all')}>
            <option value="all">全部处理结果</option>
            {outcomeTypes.filter(outcome => outcomeCounts.has(outcome) || outcome === outcomeFilter).map(outcome =>
              <option key={outcome} value={outcome}>{planOutcomeLabels[outcome]} · {outcomeCounts.get(outcome) ?? 0}</option>)}
          </select>}
        {(noticeCount > 0 || onlyNotices) && <button type="button" className="secondary-button"
          aria-pressed={onlyNotices} onClick={() => setOnlyNotices(previous => !previous)}>只看有提示 · {noticeCount}</button>}
        {filteredReview &&
          <span role="status">显示 {visibleRows.length} / {rows.length} 项</span>}
      </div>}
      <TaskPages key={JSON.stringify([search, onlyNotices, outcomeFilter])} tasks={visibleRows} label="计划条目"
        listTag="ol" listClassName="download-plan-items"
        empty={onlyNotices && !terms.length && outcomeFilter === 'all' ? '当前没有提示。' : '找不到匹配的计划条目。'}
        renderTask={({ row, index, detail, action, outcome }) => {
          const priorVersionWarning = row.existingTaskSkippedFragments &&
            (action === 'duplicate' || action === 'reuse' || action === 'saveAgain')
          const badge = priorVersionWarning
            ? { color: 'amber', label: action === 'reuse' ? '复用 · 有缺段提示' : '已有版本有缺段提示' }
            : actionBadges[action] ?? (outcome === 'download' ? { color: 'green', label: planOutcomeLabels.download } : undefined)
          const item = draft.items[positions.get(row.key) ?? -1]
          const folderName = expectedFolder(row)
          const sourceDuration = item?.duration
          const canCheck = rows.length > 1 && item && reviewKeys.has(row.key) && (!detail || retryKeys.has(row.key))
          const canRemoveItem = allowsRemoval && Boolean(item)
          const saved = item ? findSavedVersions({ item }) : []
          const existingTask = saved.some(task => task.id === row.existingTaskId) ? undefined : row.existingTaskId
          return <li key={row.key} value={index + 1}>
            {rows.length > 1 && <span className="download-plan-position" aria-hidden="true">{index + 1}</span>}
            <div className="download-plan-entry">
              <strong title={row.title}>{row.title}</strong>
              <Platform source={row.source} />
              {removals.length > 0 && typeof sourceDuration === 'number' && sourceDuration > 0 &&
                <p className="download-plan-path">预计保留 {formatClipTime(removalDuration(removals, sourceDuration))}</p>}
              {!commonFolder && <p className="download-plan-path" title={row.destination}>{row.destination}</p>}
              {folderName && <p className="download-plan-path" title={folderName}>预计文件夹 · {folderName}</p>}
              {tagByCollection && <p className="download-plan-path">{(row.mediaTags && mediaTagSummary(row.mediaTags)) || '沿用来源标签'}</p>}
              {saved.length > 0 && <button className="media-link-button download-plan-saved-version" type="button"
                aria-haspopup="dialog" aria-label={'查看已下载版本 ' + row.title} disabled={busy || loading}
                onClick={() => {
                  if (saved.length === 1) setSavedVersionId(saved[0].id)
                  else setSavedSourceKey(row.key)
                }}>
                <Icon name="history" tiny />
                <span>{saved.length === 1 ? '已下载 · ' + taskDownloadSpec(saved[0]) : `已下载版本 · ${saved.length} 项`}</span>
              </button>}
              {detail && <PlannedFiles row={detail} />}
            </div>
            {(editingOrder || badge || canCheck || canRemoveItem || (existingTask && onOpenLibraryTask)) && <div className="download-plan-item-controls">
              {editingOrder && <div className="download-plan-move">
                {([[-1, '上移'], [1, '下移']] as const).map(([direction, label]) => {
                  const neighbor = rows[index + direction]
                  return <button key={direction} className="icon-button" type="button" title={label}
                    aria-label={label + ' ' + row.title} data-direction={direction}
                    aria-disabled={!canReorder || !positions.has(row.key) || !neighbor || !positions.has(neighbor.key)}
                    onClick={() => move(index, direction)}><Icon name="arrow" tiny /></button>
                })}
              </div>}
              {badge && <span className="task-badge" data-color={badge.color}>{badge.label}</span>}
              {existingTask && onOpenLibraryTask && <button type="button" className="media-link-button" disabled={busy || loading}
                aria-label={'查看已有任务 ' + row.title} onClick={() => onOpenLibraryTask(existingTask)}>查看已有任务</button>}
              {canCheck && <button type="button" className="media-link-button" disabled={!canReorder}
                aria-label={(detail ? '重试核对 ' : '核对 ') + row.title}
                onClick={() => void simulate([item])}>
                {simulationRun?.singleKey === row.key ? '核对中…' : detail ? '重试核对' : '核对此项'}
              </button>}
              {canRemoveItem && <button className="media-link-button" type="button" disabled={!canReorder}
                aria-label={'本次排除 ' + row.title} onClick={() => removeItem(row, index)}>本次排除</button>}
            </div>}
          </li>
        }} />
      {saveCopy ? <p className="detail-text">本次另存一份，跳过原有下载和归档记录。</p> :
        duplicateOnly ? <p className="detail-text">另存会为这些重复项创建新文件夹。</p> : plan.checksArchive &&
        <p className="detail-text">开始下载时会继续核对归档中的媒体标识。</p>}
      {selectionRules.length > 0 && <p className="detail-text">每项任务开始时会按来源最新的媒体信息检查筛选条件。</p>}
    </>}
    {(exportItems.length > 0 || rows.length > 0) && <details className="download-plan-export">
      <summary>保存或导出计划</summary>
      <p className="detail-text">计划 JSON 可在「任务文件」重新打开。核对报告按计划顺序记录预计成品、已排除和待核对的条目。</p>
      <div className="download-plan-tools">
        {exportItems.length > 0 && <>
          <button type="button" className="secondary-button" disabled={!canFinalize || exportItems.length > maxExportItems}
            onClick={() => void save('json')}><Icon name="folder" tiny />{exporting === 'json' ? '正在保存…' : '保存下载计划 JSON'}</button>
          <button type="button" className="secondary-button" disabled={!canFinalize || exportItems.length > maxExportItems}
            onClick={() => void save('csv')}><Icon name="list" tiny />{exporting === 'csv' ? '正在导出…' : '导出选集清单 CSV'}</button>
        </>}
        {rows.length > 0 && <button type="button" className="secondary-button" disabled={!canFinalize || reportCount > maxExportItems}
          onClick={() => void save('review')}><Icon name="list" tiny />{exporting === 'review' ? '正在导出…' : '导出核对报告 CSV'}</button>}
      </div>
      {(exportItems.length > maxExportItems || reportCount > maxExportItems) && <p className="detail-text">每个文件最多 {maxExportItems} 项，请分批保存。</p>}
      {exportNotice && <p className="detail-text" role="status">{exportNotice}</p>}
      {exportError && <p className="dialog-error" role="alert">{exportError}</p>}
    </details>}
    </div>
    <div className="download-plan-footer">
      {!loading && resultSummary.length > 0 && <p className="download-plan-summary" role="status">{resultSummary.join(' · ')}</p>}
      {locationWarning && <div className="download-plan-notice download-plan-storage-warning">
        <p role="status">{locationWarning}</p>
        <div className="download-plan-tools">
          <button type="button" className="media-link-button" disabled={!canReorder}
            onClick={() => void chooseFolder()}>更改位置</button>
          <button type="button" className="media-link-button" disabled={!canReorder}
            onClick={refreshStorage}>重新检查</button>
        </div>
      </div>}
      {simulationError && <p className="dialog-error" role="alert">{simulationError}</p>}
      {error && <p className="dialog-error" role="alert">{error}</p>}
      {selectionError && <p className="dialog-error" role="alert">无法核对剩余条目的保存位置。{selectionError}</p>}
      <div className="dialog-actions">
        <button className="secondary-button" type="button" data-autofocus disabled={busy} onClick={onClose}>返回</button>
        {error && <button className="secondary-button" type="button" disabled={!canReorder} onClick={refresh}>重新预览</button>}
        {selectionError && <button className="secondary-button" type="button" disabled={!canReorder} onClick={refreshStorage}>重新核对保存位置</button>}
        {rows.length > 0 && <button className="primary-button" type="button"
          disabled={!canFinalize || !readyToTranscribe || (Boolean(restored) && expired) || (!mergeRequested && toEnqueue === 0)} onClick={() => void confirm()}>
          <Icon name="tray" />{committing ? '正在加入…' : mergeRequested ? '创建合并任务' : duplicateOnly || saveCopy ? `另存 ${toEnqueue} 项` : `加入队列 · ${toEnqueue} 项`}
        </button>}
      </div>
    </div>
  </Modal>
  {editingSchedule && <EditSchedule timestamp={scheduledAt} onClose={() => setEditingSchedule(false)}
    onSave={async at => changePreferences({ scheduledAt: at })} />}
  {savedSourceKey && <SavedDownloadVersionsDialog title={savedSource?.title}
    versions={savedSource ? findSavedVersions({ item: savedSource }) : []}
    onClose={() => setSavedSourceKey(undefined)} onOpen={setSavedVersionId} />}
  {savedVersionId && (savedVersion
    ? <TaskOutputs key={savedVersion.id} task={savedVersion} transcription={transcription}
      onTranscriptionConfigured={onTranscriptionInstalled} onClose={() => setSavedVersionId(undefined)} />
    : <Modal title="成品文件" className="task-output-dialog" onClose={() => setSavedVersionId(undefined)}>
      <p className="field-hint" role="status">成品记录已不可用。可返回下载计划继续。</p>
    </Modal>)}
  </>
}
