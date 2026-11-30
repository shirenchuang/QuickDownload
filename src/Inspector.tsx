import { lazy, Suspense, useEffect, useId, useMemo, useRef, useState } from 'react'
import type { ReactNode, Ref } from 'react'
import { open } from '@tauri-apps/plugin-dialog'
import type { BatchMergeRequest, ClipRange, DownloadOptions, DownloadStorage, EnqueuePreferences, HlsSection, LinkTime, MediaItem, PlannedVideoAudio, QualityBasis, Settings, SourceCover, SubtitleChoice, Task } from './api'
import { api, mediaIdentity, message, rateLimitedUntil } from './api'
import { AdvancedOptionsPanel } from './AdvancedOptions'
import { advancedDefaults, advancedOptionsForTarget, chapterSidecarFormats, thumbnailFormats, thumbnailSelections, writesAdvancedSidecars } from './advanced'
import type { AdvancedTarget } from './advanced'
import { defaultOptions, PresetControls } from './Presets'
import type { DownloadPreset } from './Presets'
import { formatClipTime, LiveBadge, MediaDetails, videoDownloadSummary } from './MediaDetails'
import type { TrackRecipe } from './MediaDetails'
import { displaySchedule, parseSchedule, scheduleInputValue, SchedulePicker } from './SchedulePicker'
import { RetryTime, useRetryClock } from './RetryTime'
import { hasSelectedSubtitles, SubtitlePicker } from './SubtitlePicker'
import { BatchSelection } from './BatchSelection'
import { emptyMediaFilters } from './batch-metadata'
import { assignRandomRanks, batchOrderLabels, mediaSorts, orderBatch } from './batch-order'
import type { BatchOrder, MediaSort } from './batch-order'
import { ClipEditor, LinkClipSuggestions } from './ClipEditor'
import { RemoveSegmentsEditor } from './RemoveSegmentsEditor'
import { normalizeRemoval, removalBoundsError } from './segment-removal'
import type { EnqueueDraft, PlanItemsChange } from './DownloadPreview'
import type { DownloadDraftEditor } from './download-draft'
import { clipOptions, clipRanges, draftRanges, isValidRange, MAX_CLIP_RANGES, mergeLinkTimes, parseClipTime } from './clips'
import type { ClipDraft } from './clips'
import { TransferOptions } from './TransferOptions'
import type { Aria2InstallState } from './Aria2Install'
import { HlsSections, isHlsItem } from './HlsSections'
import { BatchMergeOptions } from './BatchMergeOptions'
import { maxMergeInputs, minMergeInputs } from './merge-modes'
import { SizeLimitsPanel } from './SizeLimitsPanel'
import { isValidSelectionRules, normalizedSelectionRules, SelectionRulesPanel } from './SelectionRules'
import { audioFormatIds, audioFormats, includesPackAudio, isAudioFormat, activeAudioLoudness, supportsAudioQuality, supportsLoudness } from './audio-formats'
import { supportsAudioSourceRetention, supportsVideoSourceRetention } from './source-retention'
import { AudioEncodingSelect } from './AudioEncodingSelect'
import { AudioLoudnessSelect } from './AudioLoudnessSelect'
import { LanguagePreferencePicker } from './LanguagePreferencePicker'
import { normalizedAudioPreference } from './audio-preference'
import { supportsSilentVideoFallback } from './download-content'
import { isValidSizeLimits } from './size-limits'
import { isValidDownloadTransfer } from './connection'
import { filenameReplacementsError, parseFilenameTemplate } from './filename-template'
import { isSubtitleFormat, normalizedSourceSubtitleFormats, originalClipSubtitleHint, subtitleExtension, subtitleFormats, supportsEmbeddedSubtitles } from './subtitle-formats'
import { SubtitleSourceFormats } from './SubtitleSourceFormats'
import { formatDuration, Icon, Modal, Platform, qualityLabel, SourceImage } from './ui'
import { mediaCountLabels, sourceAvailabilityLabel } from './MediaMetadataFields'
import { TranscriptionSettings } from './TranscriptionSettings'
import { transcriptionConfigured } from './transcription'
import type { TranscriptionSettingsValue } from './transcription'
import { automaticTranscriptionReady, useDeepSeekReadiness, useTranscriptionReadiness } from './useTranscriptionReadiness'
import { mediaTagsError } from './media-tags'
import { isVideoCodec, normalizedVideoCodecPreference, videoCodecLabels } from './video-codecs'
import { dynamicRangeLabels, frameRateDraft, isDynamicRange, normalizedVideoPicturePreference, parseFrameRateDraft, videoPictureLabel } from './video-picture'
import { folderGroupingLabel } from './FolderOrganization'
import { formatSortPresets } from './format-sort'
import {
  defaultLiveCheckInterval, isLiveCandidate, isValidLiveCheckInterval, isValidLiveLimit,
  maxLiveCheckInterval, mayWaitForLiveStart, minLiveCheckInterval, scheduledBroadcastTime, suggestedBroadcastCheckAt,
} from './live-recording'
import { SourceCoverPicker } from './SourceCoverPicker'
import { SourceDetailsCheck } from './SourceDetailsCheck'
import type { LabeledQualityChoice } from './SourceDetailsCheck'
import { videoAudioSummary } from './plan-media'
import { storageLabel, storageNeedsAttention } from './download-storage'
import { DownloadTranscriptionOptions } from './DownloadTranscriptionOptions'

const DownloadPreview = lazy(() => import('./DownloadPreview'))

const recordingDurations = [
  { label: '不限制', seconds: undefined }, { label: '30 分钟', seconds: 1800 },
  { label: '1 小时', seconds: 3600 }, { label: '2 小时', seconds: 7200 },
]

const modes = [
  { id: 'video', label: '视频', icon: 'video' },
  { id: 'audio', label: '音频', icon: 'audio' },
  { id: 'subs', label: '字幕', icon: 'subs' },
  { id: 'cover', label: '封面', icon: 'video' },
  { id: 'pack', label: '素材包', icon: 'pack' },
  { id: 'chat', label: '回放聊天', icon: 'list' },
] as const

function isYouTubeSource(item: MediaItem) {
  try {
    const url = new URL(item.url)
    const host = url.hostname.replace(/\.$/, '')
    return !url.port && ['youtube.com', 'youtube-nocookie.com', 'youtu.be'].some(domain =>
      host === domain || (domain !== 'youtu.be' && host.endsWith('.' + domain)))
  } catch {
    return false
  }
}

function initialQuality(items: MediaItem[]): Pick<DownloadOptions, 'quality' | 'qualityBasis'> {
  if (items.length !== 1 || items[0].isFlat) return { quality: 1080, qualityBasis: 'shortEdge' }
  const dimensions = (items[0].formats ?? []).flatMap(({ width, height, videoCodec }) =>
    videoCodec !== 'none' && width && height ? [Math.min(width, height)] : [])
  if (dimensions.includes(1080)) return { quality: 1080, qualityBasis: 'shortEdge' }
  if (dimensions.length) return { quality: null }
  return { quality: items[0].heights.includes(1080) ? 1080 : null }
}

function knownAudioOnly(item: MediaItem) {
  const formats = item.formats ?? []
  return !item.isFlat && !item.heights.length && formats.some(format => format.audioCodec && format.audioCodec !== 'none') &&
    formats.every(format => format.videoCodec === 'none')
}

function SelectField({ label, value, onChange, children, disabled, selectRef }: {
  label: string
  value: string | number
  onChange: (value: string) => void
  children: ReactNode
  disabled?: boolean
  selectRef?: Ref<HTMLSelectElement>
}) {
  return <label>{label}<select ref={selectRef} aria-label={label} value={value} disabled={disabled} onChange={event => onChange(event.target.value)}>{children}</select><Icon name="chevron" tiny /></label>
}

function Check({ label, checked, onChange, disabled }: {
  label: string
  checked: boolean
  disabled?: boolean
  onChange: (value: boolean) => void
}) {
  return <label className="checkline">
    <input type="checkbox" checked={checked} disabled={disabled} onChange={event => onChange(event.target.checked)} />
    <span>{label}</span>
  </label>
}

type Props = {
  items: MediaItem[]
  hidden?: boolean
  recovery?: { options: DownloadOptions; destination: string; note?: string; replacingSource?: boolean; verifyHlsRange?: boolean; onCancel: () => void }
  selectionRequest?: ReadonlySet<string>
  recoveredUnchecked?: ReadonlySet<string>
  restoredDraft?: DownloadDraftEditor
  onDraftChange?: (editor: DownloadDraftEditor, items: MediaItem[]) => void
  onDraftSubmitted?: (items: MediaItem[], editor: DownloadDraftEditor) => Promise<void>
  onVideoPassword?: (item: MediaItem) => void
  onOpenLibraryTask?: (id: string) => void
  libraryTasks?: Task[]
  analyzing: boolean
  enqueueing: boolean
  defaultDestination: string
  folderBy?: Settings['folderBy']
  onEnqueue: (items: MediaItem[], options: DownloadOptions, preferences?: EnqueuePreferences, allowDuplicate?: true) => Promise<boolean>
  onOptionsChange?: (options: DownloadOptions) => void
  initialPreset?: DownloadPreset
  presets: DownloadPreset[]
  onPresetsChanged: () => void
  quickRequested?: boolean
  onQuickHandled?: () => void
  transcription?: TranscriptionSettingsValue
  aria2Available?: boolean
  aria2InstallState?: Aria2InstallState
  onTranscriptionInstalled: (value: TranscriptionSettingsValue) => void
}

export type DownloadEditorContext = Pick<Props, 'defaultDestination' | 'folderBy' | 'presets' |
  'onPresetsChanged' | 'transcription' | 'onTranscriptionInstalled' | 'aria2Available' | 'aria2InstallState' | 'libraryTasks'>

type PlanEdit = {
  draft: EnqueueDraft
  fromHistory?: boolean
  unchecked?: ReadonlySet<string>
  focus?: 'audio' | 'transcription'
  onApply: (draft: EnqueueDraft) => void
  onClose: () => void
  onBusyChange: (busy: boolean) => void
}

type PreparedProps = Omit<Props, 'onEnqueue'> & (
  { onEnqueue: Props['onEnqueue']; planEdit?: never } | { onEnqueue?: never; planEdit: PlanEdit }
)

export function Inspector(props: Props & { onCollapse?: () => void }) {
  const heading = useId()
  const ref = useRef<HTMLElement>(null)
  const recovering = Boolean(props.recovery)
  const focusInspector = recovering || Boolean(props.restoredDraft)
  useEffect(() => {
    if (!focusInspector || props.hidden) return
    ref.current?.focus({ preventScroll: true })
    if (window.matchMedia('(max-width: 730px)').matches) ref.current?.scrollIntoView({ block: 'start' })
  }, [focusInspector, props.hidden])
  return (
    <aside id={recovering ? undefined : 'download-options'} className="inspector" ref={ref} hidden={props.hidden}
      tabIndex={-1} aria-labelledby={heading} aria-busy={props.analyzing}>
      <div className="inspector-head">
        <h2 id={heading}>{props.recovery?.replacingSource ? '核对新链接的下载选项' : recovering ? '调整下载设置' : '下载选项'}</h2>
        {props.onCollapse && <button className="icon-button" type="button" aria-label="收起下载选项" title="收起下载选项" onClick={props.onCollapse}><Icon name="x" /></button>}
      </div>
      {props.items.length > 0 && <PreparedOptions {...props} />}
    </aside>
  )
}

export function DownloadPlanEditor({ context, draft, unchecked, focus, onApply, onClose, fromHistory }: DownloadPlanEditorProps) {
  const [busy, setBusy] = useState(false)
  return <Modal title={fromHistory ? '另存下载版本' : '编辑下载计划'} className="download-plan-editor" onClose={onClose} closeDisabled={busy}>
    <PreparedOptions {...context} items={draft.items} analyzing={false} enqueueing={false}
      planEdit={{ draft, unchecked, focus, onApply, onClose, onBusyChange: setBusy, fromHistory }} />
  </Modal>
}

type DownloadPlanEditorProps = Pick<PlanEdit, 'draft' | 'unchecked' | 'focus' | 'onApply' | 'onClose' | 'fromHistory'> & { context: DownloadEditorContext }

function removalFields(options?: DownloadOptions): ClipDraft[] {
  return options?.removeRanges?.length ? options.removeRanges.map((range, id) => ({
    id, start: formatClipTime(range.start), end: formatClipTime(range.end),
  })) : [{ id: 0, start: '', end: '' }]
}

function PreparedOptions({ items: analyzed, selectionRequest, recoveredUnchecked, analyzing, enqueueing, defaultDestination, folderBy, onEnqueue, onOptionsChange,
  transcription, aria2Available, aria2InstallState, onTranscriptionInstalled, recovery, initialPreset, presets, onPresetsChanged, quickRequested, onQuickHandled, planEdit,
  restoredDraft, onDraftChange, onDraftSubmitted, onVideoPassword, onOpenLibraryTask, libraryTasks }: PreparedProps) {
  const durationHintId = useId()
  const downloadChoiceId = useId()
  const liveCheckHintId = useId()
  const [moreSettingsOpen, setMoreSettingsOpen] = useState(Boolean(recovery || (planEdit && !planEdit.fromHistory)))
  const startingOptions = planEdit?.draft.options ?? recovery?.options ?? restoredDraft?.options ?? initialPreset?.options
  const startingPreferences = planEdit?.draft.preferences
  const savedSchedule = startingPreferences?.scheduledAt
  const savedScheduleValue = savedSchedule === undefined ? null : scheduleInputValue(savedSchedule)
  const [details, setDetails] = useState<ReadonlyMap<string, MediaItem>>(() => new Map())
  const items = useMemo(() => analyzed.map(item => {
    const detailed = details.get(mediaIdentity(item))
    return detailed ? { ...detailed, sourceIndex: item.sourceIndex ?? detailed.sourceIndex,
      playlistTitle: item.playlistTitle ?? detailed.playlistTitle, linkTimes: mergeLinkTimes(item.linkTimes, detailed.linkTimes) } : item
  }), [analyzed, details])
  const [preview, setPreview] = useState<EnqueueDraft | null>(null)
  const [transcriptionOpen, setTranscriptionOpen] = useState<'fallback' | 'automatic'>()
  const [transcriptionBusy, setTranscriptionBusy] = useState(false)
  const [options, setOptions] = useState<DownloadOptions>(() => startingOptions
    ? { ...defaultOptions, ...startingOptions }
    : { ...defaultOptions, mode: items.length === 1 && knownAudioOnly(items[0]) ? 'audio' : 'video', ...initialQuality(items),
        advanced: items.length === 1 && items[0].liveStatus === 'is_upcoming'
          ? { ...advancedDefaults, waitForVideo: defaultLiveCheckInterval } : defaultOptions.advanced })
  const [activePreset, setActivePreset] = useState(() => recovery ? '' : initialPreset?.id ?? '')
  const [unchecked, setUnchecked] = useState<ReadonlySet<string>>(() =>
    new Set(planEdit?.unchecked ?? restoredDraft?.unchecked ?? recoveredUnchecked))
  const [batchMediaFilters, setBatchMediaFilters] = useState(emptyMediaFilters)
  const [mediaSort, setMediaSort] = useState<MediaSort>(restoredDraft?.mediaSort ?? 'original')
  const [batchOrder, setBatchOrder] = useState<BatchOrder>(restoredDraft?.batchOrder ?? 'original')
  const [randomRanks, setRandomRanks] = useState<ReadonlyMap<string, number>>(() => new Map(restoredDraft?.randomRanks))
  const [manualRanks, setManualRanks] = useState<ReadonlyMap<string, number>>(() => new Map(restoredDraft?.manualRanks))
  const [hlsChoices, setHlsChoices] = useState<ReadonlyMap<string, number[]>>(() => {
    if (restoredDraft) return new Map(restoredDraft.hlsChoices)
    const saved = (planEdit?.draft.options ?? recovery?.options)?.hlsSections
    return saved?.length ? new Map([[mediaIdentity(analyzed[0]), saved]]) : new Map()
  })
  const [identifiedHls, setIdentifiedHls] = useState<ReadonlyMap<string, HlsSection[]>>(() => new Map(restoredDraft?.identifiedHls))
  const [clipDrafts, setClipDrafts] = useState<ClipDraft[]>(() => {
    if (restoredDraft) return restoredDraft.clips
    const ranges = startingOptions ? clipRanges(startingOptions) : []
    return ranges.length ? ranges.map((range, id) => ({
      id, start: formatClipTime(range.start), end: formatClipTime(range.end),
    })) : [{ id: 0, start: '', end: '' }]
  })
  const [clipOpen, setClipOpen] = useState(() => clipDrafts.some(clip => clip.start || clip.end))
  const [recordingDuration, setRecordingDuration] = useState(() =>
    restoredDraft?.recordingDuration ?? (startingOptions?.liveLimitSeconds ? formatDuration(startingOptions.liveLimitSeconds) : ''))
  const [removalDrafts, setRemovalDrafts] = useState(() => restoredDraft?.removal ?? removalFields(startingOptions))
  const [frameRates, setFrameRates] = useState(() => restoredDraft?.frameRates ?? frameRateDraft(startingOptions?.videoPicturePreference))
  const [pictureOpen, setPictureOpen] = useState(Boolean(startingOptions?.videoPicturePreference))
  const [error, setError] = useState('')
  const [schedule, setSchedule] = useState<string | null>(restoredDraft?.schedule ?? savedScheduleValue)
  const [batchMerge, setBatchMerge] = useState<BatchMergeRequest | null>(restoredDraft?.batchMerge ?? startingPreferences?.batchMerge ?? null)
  const [batchFailureLimit, setBatchFailureLimit] = useState(restoredDraft?.batchFailureLimit ?? startingPreferences?.batchFailureLimit)
  const [batchSuccessDraft, setBatchSuccessDraft] = useState(restoredDraft?.batchSuccess ?? String(startingPreferences?.batchSuccessLimit ?? ''))
  const [batchStopOnArchive, setBatchStopOnArchive] = useState(restoredDraft?.stopOnArchive ?? startingPreferences?.batchStopOnArchive === true)
  const [batchStopOnFiltered, setBatchStopOnFiltered] = useState(restoredDraft?.stopOnFiltered ?? startingPreferences?.batchStopOnFiltered === true)
  const [confirmedHlsRange, setConfirmedHlsRange] = useState(false)
  const [destinationOverride, setDestinationOverride] = useState(restoredDraft?.destination ?? startingPreferences?.destinationOverride ?? recovery?.destination)
  const [choosingDestination, setChoosingDestination] = useState(false)
  const [destinationError, setDestinationError] = useState('')
  const [refreshingDetails, setRefreshingDetails] = useState(false)
  const [detailsError, setDetailsError] = useState('')
  const [detailsRetryAt, setDetailsRetryAt] = useState<number>()
  const detailsNow = useRetryClock([detailsRetryAt])
  const waitingForDetails = detailsRetryAt !== undefined && detailsRetryAt > detailsNow
  const advancedRef = useRef<HTMLDivElement>(null)
  const clipRef = useRef<HTMLDetailsElement>(null)
  const nextClipId = useRef(Math.max(-1, ...clipDrafts.map(clip => clip.id)) + 1)
  const chosenTrack = useRef<TrackRecipe | null>(restoredDraft?.chosenTrack ?? null)
  const handledQuick = useRef(false)
  const [combineTrackAudio, setCombineTrackAudio] = useState(restoredDraft?.combineTrackAudio ?? true)
  const planEditBusy = choosingDestination || refreshingDetails || transcriptionBusy
  const onPlanEditBusyChange = planEdit?.onBusyChange
  useEffect(() => { onPlanEditBusyChange?.(planEditBusy) }, [onPlanEditBusyChange, planEditBusy])
  const appliedSelection = useRef<ReadonlySet<string> | undefined>(undefined)
  useEffect(() => {
    if (!selectionRequest || selectionRequest === appliedSelection.current) return
    appliedSelection.current = selectionRequest
    setUnchecked(new Set(items.map(mediaIdentity).filter(identity => !selectionRequest.has(identity))))
    setError('')
  }, [items, selectionRequest])
  useEffect(() => {
    if (recoveredUnchecked?.size) setUnchecked(previous => new Set([...previous, ...recoveredUnchecked]))
  }, [recoveredUnchecked])
  useEffect(() => {
    if (batchOrder === 'random') setRandomRanks(previous => assignRandomRanks(items, previous))
  }, [items, batchOrder])
  const trackRecipe = chosenTrack.current
  const draftEditor = useMemo<DownloadDraftEditor>(() => ({
    options, unchecked: [...unchecked], mediaSort, batchOrder, randomRanks: [...randomRanks], manualRanks: [...manualRanks],
    hlsChoices: [...hlsChoices], identifiedHls: [...identifiedHls], clips: clipDrafts, removal: removalDrafts, frameRates,
    recordingDuration, schedule, destination: destinationOverride, batchMerge, batchFailureLimit, batchSuccess: batchSuccessDraft,
    stopOnArchive: batchStopOnArchive, stopOnFiltered: batchStopOnFiltered, chosenTrack: trackRecipe, combineTrackAudio,
  }), [options, unchecked, mediaSort, batchOrder, randomRanks, manualRanks, hlsChoices, identifiedHls, clipDrafts, removalDrafts,
    frameRates, recordingDuration, schedule, destinationOverride, batchMerge, batchFailureLimit, batchSuccessDraft,
    batchStopOnArchive, batchStopOnFiltered, trackRecipe, combineTrackAudio])
  const submitted = useRef<{ editor: string; items: MediaItem[]; capture: Props['onDraftChange'] } | undefined>(undefined)
  useEffect(() => {
    if (!onDraftChange) return
    const previous = submitted.current
    if (previous?.capture === onDraftChange && previous.items === items && previous.editor === JSON.stringify(draftEditor)) return
    submitted.current = undefined
    onDraftChange(draftEditor, items)
  }, [onDraftChange, draftEditor, items])
  const selected = items.filter(item => !unchecked.has(mediaIdentity(item)))
  const coverOnly = options.mode === 'cover'
  const hlsCandidate = !coverOnly && selected.length === 1 ? selected[0] : null
  const hlsCandidateId = hlsCandidate && mediaIdentity(hlsCandidate)
  const hlsItem = hlsCandidate && (isHlsItem(hlsCandidate) || (hlsCandidateId && hlsChoices.has(hlsCandidateId)))
    ? hlsCandidate : null
  const hlsId = hlsItem && mediaIdentity(hlsItem)
  const hlsSections = hlsId ? hlsChoices.get(hlsId) ?? [] : []
  const needsHlsRange = !coverOnly && recovery?.verifyHlsRange && !hlsSections.length
  const hlsInventory = hlsId ? identifiedHls.get(hlsId) : undefined
  const selectedHlsInBatch = !coverOnly && selected.length > 1 && selected.some(item => hlsChoices.has(mediaIdentity(item)))
  const single = items.length === 1
  const singleKey = single ? mediaIdentity(items[0]) : undefined
  const reviewSingle = singleKey !== undefined && (unchecked.has(singleKey) || recoveredUnchecked?.has(singleKey))
  const hasSubtitles = selected.some(item => item.isFlat || item.subtitles.length > 0)
  const withSelectedSubtitles = selected.filter(item => hasSelectedSubtitles(item, options))
  const withoutSubtitles = selected.length - withSelectedSubtitles.length
  const knownHeights = single && !items[0].isFlat ? items[0].heights : []
  const shortEdge = options.qualityBasis === 'shortEdge'
  const sourceHeights = new Set(knownHeights)
  const namedQualities = new Set(knownHeights.length ? [] : [2160, 1440, 1080, 720, 480, 360])
  if (options.quality !== null) (shortEdge ? namedQualities : sourceHeights).add(options.quality)
  const qualityChoices: LabeledQualityChoice[] = [
    { value: '', quality: null, label: qualityLabel(null) },
    ...[...namedQualities].sort((a, b) => b - a).map(quality => ({
      value: `short:${quality}`, quality, qualityBasis: 'shortEdge' as const, label: '最高 ' + qualityLabel(quality),
    })),
    ...[...sourceHeights].sort((a, b) => b - a).map(quality => {
      const label = qualityLabel(quality, single ? items[0] : undefined)
      return { value: String(quality), quality,
        label: '最高 ' + (namedQualities.has(quality) && label === qualityLabel(quality) ? `${quality} 像素高` : label) }
    }),
  ]
  const choosingVideo = options.mode === 'video' || (options.mode === 'pack' && options.packVideo)
  const packAudio = includesPackAudio(options)
  const audioLoudness = activeAudioLoudness(options)
  const choosingAudio = options.mode === 'audio' || packAudio
  const canClip = choosingVideo || options.mode === 'audio'
  const formatSort = options.advanced?.formatSort?.trim()
  const sortPresets = formatSortPresets.filter(preset => preset.kind === 'both' || preset.kind === (choosingVideo ? 'video' : 'audio'))
  const sortPreset = sortPresets.find(preset => preset.expression === formatSort)
  const canEditMp4 = choosingVideo && options.container === 'mp4'
  const editCompatibleMp4 = canEditMp4 && options.editCompatibleMp4 === true
  const sidecarsRequested = options.mode === 'subs' ||
    (options.mode === 'video' && options.includeSubtitles) ||
    (options.mode === 'pack' && options.packSubtitles)
  const embeddingRequested = choosingVideo && options.advanced?.embedSubtitles === true
  const embeddingFormat = embeddingRequested && supportsEmbeddedSubtitles(options.container, options.subtitleFormat)
  const embeddingNeedsFallback = embeddingFormat && withoutSubtitles > 0
  const showFallback = sidecarsRequested || embeddingFormat
  const canOfferFallback = showFallback || (!hasSubtitles && (options.mode === 'video' || options.mode === 'pack'))
  const transcriptionReady = transcriptionConfigured(transcription)
  const savedFallback = (planEdit?.draft.options ?? restoredDraft?.options)?.transcribeFallback === true && options.transcribeFallback === true
  const transcribeFallback = showFallback && (transcriptionReady || savedFallback) && options.transcribeFallback === true
  const choosingSubtitles = sidecarsRequested || embeddingRequested
  const canChooseSidecar = hasSubtitles || transcriptionReady || savedFallback
  const saveSidecar = hasSubtitles || transcribeFallback
  const includeSubtitles = (options.includeSubtitles || (embeddingNeedsFallback && transcribeFallback)) && saveSidecar
  const packSubtitles = (options.packSubtitles || (embeddingNeedsFallback && transcribeFallback)) && saveSidecar
  const hasOtherPackContents = options.packVideo || options.packCover || options.packDescription || writesAdvancedSidecars(options.advanced)
  const subtitleOnly = options.mode === 'subs' || (options.mode === 'pack' && options.packSubtitles && !hasOtherPackContents)
  const replayOnly = options.mode === 'chat'
  const offersReplay = replayOnly || items.some(isYouTubeSource)
  const candidates = replayOnly ? selected.filter(item =>
    isYouTubeSource(item) && item.replayChat !== false && item.liveStatus !== 'is_live' && item.liveStatus !== 'is_upcoming')
    : subtitleOnly && !transcribeFallback ? withSelectedSubtitles : selected
  const packIsEmpty = options.mode === 'pack' && !(
    hasOtherPackContents || packSubtitles
  )
  const cap = options.quality
  const qualityControl = useRef<HTMLSelectElement>(null)
  const higherQualityControl = useRef<HTMLButtonElement>(null)
  const automaticTrackControl = useRef<HTMLButtonElement>(null)
  const mergeAudioControl = useRef<HTMLInputElement>(null)
  const queryTracksControl = useRef<HTMLButtonElement>(null)
  const [focusAudio, setFocusAudio] = useState(planEdit?.focus === 'audio')
  useEffect(() => {
    if (!focusAudio) return
    const merge = mergeAudioControl.current
    if (merge) {
      setMoreSettingsOpen(true)
      const trackDetails = merge.closest('details')
      if (trackDetails) trackDetails.open = true
    }
    const frame = requestAnimationFrame(() => {
      const control = merge ?? queryTracksControl.current ?? automaticTrackControl.current ??
        higherQualityControl.current ?? qualityControl.current
      control?.focus()
      setFocusAudio(false)
    })
    return () => cancelAnimationFrame(frame)
  }, [focusAudio])
  const automaticSettings = useRef<HTMLElement>(null)
  const [focusTranscription, setFocusTranscription] = useState(planEdit?.focus === 'transcription')
  useEffect(() => {
    if (!focusTranscription) return
    const frame = requestAnimationFrame(() => {
      automaticSettings.current?.focus()
      setFocusTranscription(false)
    })
    return () => cancelAnimationFrame(frame)
  }, [focusTranscription])
  const exceedsHeightCap = choosingVideo && !shortEdge && !options.advanced?.formatSelector?.trim() && cap !== null && knownHeights.length > 0 &&
    knownHeights.every(height => height > cap)
  const validTransfer = isValidDownloadTransfer(options.transfer)
  const filenameError = filenameReplacementsError(options.advanced?.filenameReplacements) ||
    (options.advanced?.filenameStyle === 'custom' ? parseFilenameTemplate(options.advanced.filenameTemplate).error : undefined)
  const validFilename = !filenameError
  const validSizeLimits = isValidSizeLimits(options.sizeLimits)
  const validSelection = isValidSelectionRules(options.selection)
  const audioExport = audioFormats[options.audioFormat]
  const subtitleFileExtension = subtitleExtension(options.subtitleFormat,
    transcribeFallback && withoutSubtitles > 0 && withoutSubtitles === selected.length)
  const requestedExtension = choosingVideo ? options.container : options.mode === 'audio' ? audioExport.extension :
    coverOnly ? options.advanced?.thumbnailFormat ?? 'original' : replayOnly ? 'live_chat.json' :
    options.mode === 'subs' || packSubtitles ? subtitleFileExtension : options.packCover || options.advanced?.thumbnailSelection
      ? options.advanced?.thumbnailFormat ?? 'jpg' : 'description'
  const filenameExtension = requestedExtension && requestedExtension !== 'original' ? requestedExtension : '{ext}'
  const destination = destinationOverride ?? defaultDestination
  const [destinationCheck, setDestinationCheck] = useState<{ path: string; storage: DownloadStorage }>()
  const storage = destinationCheck?.path === destination ? destinationCheck.storage : undefined
  useEffect(() => {
    if (!destination || !items.length) return
    let current = true
    api.checkDownloadDestination(destination, Boolean(destinationOverride)).then(storage => {
      if (current) setDestinationCheck({ path: destination, storage })
    }).catch(() => { if (current) setDestinationCheck(undefined) })
    return () => { current = false }
  }, [destination, destinationOverride, items.length])
  const grouping = folderGroupingLabel(folderBy)
  const destinationLabel = destinationOverride && destinationOverride === recovery?.destination
    ? '原任务保存位置'
    : destinationOverride
    ? `本次保存位置${grouping ? ' · 跳过自动归类' : ''}`
    : `默认保存位置${grouping ? ' · ' + grouping : ''}`

  const clips = useMemo(() => canClip ? draftRanges(clipDrafts) : [], [canClip, clipDrafts])
  const hasClip = clips.length > 0
  const validClip = clips.every(isValidRange)
  const removal = useMemo(() => {
    const drafts = choosingVideo ? draftRanges(removalDrafts) : []
    return { active: drafts.length > 0, ranges: drafts.every(isValidRange) ? normalizeRemoval(drafts) : null }
  }, [choosingVideo, removalDrafts])
  const { active: hasRemoval, ranges: normalizedRemoval } = removal
  const sourceAudioClip = options.mode === 'audio' && !supportsLoudness(options.audioFormat)
  const fastClip = options.fastClip === true || sourceAudioClip
  const clipSettings = useMemo(() => clipOptions(clips, fastClip), [clips, fastClip])
  const canRecordLive = (choosingVideo || options.mode === 'audio') && !hasClip
  const hasKnownLive = selected.some(isLiveCandidate)
  const allCandidatesLive = candidates.length > 0 && candidates.every(isLiveCandidate)
  const hasUpcoming = candidates.some(item => item.liveStatus === 'is_upcoming')
  const scheduledLiveAt = candidates.length === 1 ? scheduledBroadcastTime(candidates[0]) : undefined
  const recordLive = canRecordLive && options.recordLive === true
  const target = useMemo<AdvancedTarget>(() => choosingVideo ? {
    kind: 'video', container: options.container, subtitleFormat: options.subtitleFormat, clipping: hasClip,
  } : options.mode === 'audio' ? {
    kind: 'audio', format: options.audioFormat, clipping: hasClip,
  } : {
    kind: 'sidecars', coverOnly,
  }, [choosingVideo, options.container, options.subtitleFormat, options.mode, options.audioFormat, hasClip, coverOnly])
  const automatic = target.kind === 'sidecars' ? undefined : options.afterDownloadTranscription
  const { state: automaticModel, recheck: recheckAutomaticModel } = useTranscriptionReadiness(transcription, Boolean(automatic))
  const { configured: keyReady } = useDeepSeekReadiness(target.kind !== 'sidecars')
  const canRunAutomatic = automaticTranscriptionReady(automatic, automaticModel, keyReady)
  const coverTarget = selected.length === 1 ? mediaIdentity(selected[0]) : undefined
  const advanced = useMemo(() => {
    if (!options.advanced) return undefined
    const projected = advancedOptionsForTarget(options.advanced, target)
    return { ...projected, embedSubtitles: projected.embedSubtitles && hasSubtitles,
      thumbnailChoice: coverOnly && projected.thumbnailChoice?.mediaKey !== coverTarget ? undefined : projected.thumbnailChoice }
  }, [options.advanced, target, hasSubtitles, coverOnly, coverTarget])
  const libraryKind = !recovery && !planEdit && !batchMerge && !hasClip && !hasRemoval &&
    !recordLive && !hlsSections.length && !selectedHlsInBatch && !advanced?.chapterFilter &&
    !advanced?.splitChapters && !advanced?.removeChapters && !advanced?.sponsorRemove.length &&
    !advanced?.liveFromStart && advanced?.waitForVideo == null ? target.kind : 'sidecars'
  const liveCheckInterval = advanced?.waitForVideo ?? null
  const waitingForLive = liveCheckInterval !== null
  const liveCheckError = waitingForLive && !isValidLiveCheckInterval(liveCheckInterval)
    ? `开播检查间隔须为 ${minLiveCheckInterval} 到 ${maxLiveCheckInterval} 秒的整数。` : null
  const manuallyRecording = recordLive || (waitingForLive && candidates.length > 0 && candidates.every(mayWaitForLiveStart))
  const canLimitRecording = canRecordLive && (allCandidatesLive || (!hasKnownLive && manuallyRecording))
  const requestedLiveLimit = canLimitRecording && recordingDuration.trim() ? parseClipTime(recordingDuration) : undefined
  const liveLimitSeconds = isValidLiveLimit(requestedLiveLimit) ? requestedLiveLimit : undefined
  const editingVideo = editCompatibleMp4 || options.container === 'mov'
  const retentionOptions = { ...options, advanced, hlsSections, recordLive, liveLimitSeconds, editCompatibleMp4, removeRanges: normalizedRemoval ?? undefined }
  const canKeepEditingSource = (editingVideo || !hasRemoval) && supportsVideoSourceRetention(retentionOptions, hasClip, hasKnownLive)
  const keepEditingSource = canKeepEditingSource && options.keepEditingSource === true
  const canKeepAudioSource = !hasKnownLive && supportsAudioSourceRetention(retentionOptions, hasClip)
  const keepAudioSource = canKeepAudioSource && options.keepAudioSource === true ? true : undefined
  const canKeepSourceTracks = choosingVideo && !hasClip && !hasRemoval && !hlsSections.length &&
    !recordLive && !liveLimitSeconds && !advanced?.liveFromStart && advanced?.waitForVideo == null && !advanced?.chapterFilter &&
    !allCandidatesLive
  const keepSourceTracks = canKeepSourceTracks && options.keepSourceTracks === true ? true : undefined
  const liveLimitError = requestedLiveLimit === undefined ? null : !liveLimitSeconds ? '请填写 1 秒至 7 天的时长，精确到秒。' :
    hasRemoval || hlsSections.length || advanced?.chapterFilter ? '限时录制需要整条直播。请关闭移除片段、HLS 分段和章节筛选。' : null
  const canStopOnArchive = (choosingVideo || options.mode === 'audio') && !hasClip && !hasRemoval && !hlsSections.length &&
    !recordLive && !liveLimitSeconds && !advanced?.chapterFilter && !batchMerge
  const canStopOnFiltered = !batchMerge && validSelection && Boolean(normalizedSelectionRules(options.selection))
  const tagError = mediaTagsError(advanced?.mediaTags)
  const validMediaTags = !tagError
  const audioPreference = useMemo(() => normalizedAudioPreference(options.audioPreference), [options.audioPreference])
  const videoCodecPreference = useMemo(() => normalizedVideoCodecPreference(options.videoCodecPreference), [options.videoCodecPreference])
  const subtitleSourceFormats = useMemo(() => normalizedSourceSubtitleFormats(options.subtitleSourceFormats), [options.subtitleSourceFormats])
  const preferredSourceFormats = options.subtitleFormat === 'original' ? subtitleSourceFormats : undefined
  const mediaAudioPreference = target.kind === 'sidecars' ? undefined : audioPreference
  const mediaVideoPreference = choosingVideo ? videoCodecPreference : undefined
  const manualVideo = Boolean(advanced?.formatSelector?.trim())
  const querySavedTracks = planEdit?.focus === 'audio' && single && manualVideo && !items[0].formats?.length
  const minimumSourceResolution = Math.max(options.selection?.minSourceResolution ?? 0, Number(batchMediaFilters.quality))
  const sourceQualityCapped = selected.length > 0 && choosingVideo && !manualVideo &&
    cap !== null && cap < minimumSourceResolution
  const videoSummary: ReturnType<typeof videoDownloadSummary> = single && !hlsSections.length
    ? videoDownloadSummary(items[0], { quality: cap, qualityBasis: options.qualityBasis, selector: advanced?.formatSelector?.trim(), multistreams: advanced?.audioMultistreams })
    : { sound: manualVideo ? '已指定下载格式' : '自动保留可用声音' }
  const higherSoundQuality = videoSummary.higherSoundQuality
  const canAllowSilent = supportsSilentVideoFallback({ ...options, advanced, packAudio, transcribeFallback, audioPreference: mediaAudioPreference })
  const allowSilentVideo = canAllowSilent && options.allowSilentVideo === true ? true : undefined
  const needsSilentFallback = choosingVideo && !manualVideo && (videoSummary.silent || higherSoundQuality !== undefined)
  const exceedsQualityCap = exceedsHeightCap || (choosingVideo && videoSummary.unavailableQuality)
  const dynamicRange = options.videoPicturePreference?.dynamicRange
  const frameRate = useMemo(() => parseFrameRateDraft(frameRates), [frameRates])
  const videoPicture = useMemo(() => choosingVideo ? normalizedVideoPicturePreference({
    ...options.videoPicturePreference, minFps: frameRate.minFps, maxFps: frameRate.maxFps,
  }) : undefined, [choosingVideo, options.videoPicturePreference, frameRate])
  const pictureError = choosingVideo && !manualVideo ? frameRate.error ?? (
    dynamicRange && dynamicRange !== 'sdr' && (editCompatibleMp4 || options.container === 'mov')
      ? '所选剪辑模式仅处理 SDR。选择 SDR，或改用普通 MP4、MKV、WebM 或随来源导出。' : null
  ) : null
  const sourceAudioFormats = target.kind === 'sidecars' ? [] : selected.flatMap(item => (item.formats ?? []).filter(format => {
    const codec = format.audioCodec?.trim().toLowerCase()
    const hlsRendition = !codec && format.videoCodec?.toLowerCase() === 'none' &&
      (format.protocol === 'm3u8' || format.protocol === 'm3u8_native')
    return (codec && codec !== 'none') || hlsRendition || (codec !== 'none' && Boolean(format.audioChannels))
  }))
  const usingOriginalClip = hasClip && options.subtitleFormat === 'original'
  const alignedSubtitleFormat = options.subtitleFormat === 'original' || options.subtitleFormat === 'txt'
    ? 'srt' : options.subtitleFormat
  const subtitleClipAudio = selected.length === 1 && knownAudioOnly(selected[0])
  const subtitleClipError = usingOriginalClip && (
    (options.mode === 'video' && includeSubtitles) || (options.mode === 'pack' && packSubtitles) || advanced?.embedSubtitles
  ) ? originalClipSubtitleHint : null
  const removalError = !hasRemoval ? null : !normalizedRemoval ? '请为每一段填写有效的开始和结束时间。' :
    hasClip || hlsSections.length || recordLive || hasKnownLive || advanced?.liveFromStart || advanced?.waitForVideo != null || advanced?.chapterFilter
      ? '移除片段适用于完整点播视频。请关闭截取、章节筛选、HLS 分段及直播设置。' :
    advanced?.removeChapters || advanced?.sponsorRemove.length
      ? '请选择按时间移除，或关闭高级选项里的章节与 SponsorBlock 移除。' :
    options.subtitleFormat === 'original' && (includeSubtitles && options.mode === 'video' || packSubtitles && options.mode === 'pack' || advanced?.embedSubtitles)
      ? '移除片段时，字幕请选择可重新对齐的格式。' :
    removalBoundsError(normalizedRemoval, selected)
  const hlsUnavailable = hlsInventory && hlsSections.some(index => !hlsInventory.some(section => section.index === index))
  const hlsConflicts = !hlsSections.length ? [] : [
    !choosingVideo && options.mode !== 'audio' && '导出内容（需要视频或音频）',
    (options.mode === 'subs' || (options.mode === 'video' && includeSubtitles) ||
      (options.mode === 'pack' && packSubtitles) || advanced?.embedSubtitles) && '字幕导出或嵌入',
    hasClip && '截取片段',
    (recordLive || hasKnownLive || advanced?.liveFromStart || advanced?.waitForVideo != null) && '直播录制或等待开播',
    advanced?.formatSelector && '手动格式选择式',
    (advanced?.chapterFilter || advanced?.removeChapters || advanced?.splitChapters || advanced?.embedChapters) && '章节处理',
    (advanced?.sponsorMark.length || advanced?.sponsorRemove.length) && 'SponsorBlock',
  ].filter(Boolean)
  const mergeCountValid = selected.length >= minMergeInputs && selected.length <= maxMergeInputs
  const audioOnlySources = selected.some(knownAudioOnly)
  const mergeTitle = batchMerge?.title?.replace(/^\p{White_Space}+|\p{White_Space}+$/gu, '')
  const mergeTitleInvalid = Boolean(mergeTitle && ([...mergeTitle].length > 100 || /\p{Cc}/u.test(mergeTitle)))
  const showBatchMerge = !recovery && (batchMerge !== null || (choosingVideo && mergeCountValid && !audioOnlySources))
  const batchMergeUnavailable = !mergeCountValid ? '请选择 ' + minMergeInputs + '–' + maxMergeInputs + ' 个视频条目。' :
    !choosingVideo ? '请选择视频或含视频的素材包。' :
    audioOnlySources ? '请取消勾选只有音频的条目。' :
    hasKnownLive ? '请选择点播条目，直播可在回放可用后合并。' :
    recordLive || advanced?.liveFromStart || advanced?.waitForVideo != null ? '请关闭直播录制与等待开播设置。' :
    validClip && selected.length * clips.length > maxMergeInputs ? '所选片段会产生超过 ' + maxMergeInputs + ' 个主视频，请减少条目或片段。' :
    mergeTitleInvalid ? '合并成品名称须为不超过 100 个字符的单行文字。' : null
  const batchSuccessText = !recovery && candidates.length > 1 ? batchSuccessDraft.trim() : ''
  const batchSuccessLimit = batchSuccessText ? Number(batchSuccessText) : undefined
  const invalidBatchSuccess = batchSuccessLimit !== undefined &&
    (!/^[0-9]+$/.test(batchSuccessText) || batchSuccessLimit < 1 || batchSuccessLimit > 0xffffffff)
  const orderLabel = batchOrder === 'listed' ? mediaSorts.find(([key]) => key === mediaSort)?.[1] : batchOrderLabels[batchOrder]
  const canEnqueue = candidates.length > 0 && !enqueueing && !choosingDestination && !refreshingDetails &&
    canRunAutomatic &&
    (!choosingVideo || (!videoSummary.audioOnly && (!needsSilentFallback || allowSilentVideo))) &&
    !packIsEmpty && !exceedsQualityCap && validTransfer && validFilename && validSizeLimits && validSelection && validMediaTags && !subtitleClipError && !removalError && !pictureError &&
    !selectedHlsInBatch && !hlsUnavailable && hlsConflicts.length === 0 && (!batchMerge || !batchMergeUnavailable) && !invalidBatchSuccess && !liveLimitError && !liveCheckError &&
    (!needsHlsRange || confirmedHlsRange)

  useEffect(() => {
    if (validClip && validTransfer && validFilename && validSizeLimits && validSelection && validMediaTags && !subtitleClipError && !removalError && !pictureError && !liveLimitError && !liveCheckError) onOptionsChange?.({ ...options, advanced, includeSubtitles, packSubtitles, transcribeFallback, packAudio, hlsSections: undefined, audioPreference: mediaAudioPreference,
      allowSilentVideo,
      afterDownloadTranscription: target.kind === 'sidecars' ? undefined : options.afterDownloadTranscription,
      audioLoudness,
      videoCodecPreference: mediaVideoPreference,
      videoPicturePreference: videoPicture,
      selection: normalizedSelectionRules(options.selection), subtitleSourceFormats: preferredSourceFormats,
      sizeLimits: (replayOnly || coverOnly) && options.sizeLimits ? { ...options.sizeLimits, scope: 'output' } : options.sizeLimits,
      ...clipSettings, removeRanges: normalizedRemoval?.length ? normalizedRemoval : undefined, recordLive, liveLimitSeconds, editCompatibleMp4, keepEditingSource, keepAudioSource, keepSourceTracks,
    })
  }, [options, advanced, includeSubtitles, packSubtitles, transcribeFallback, packAudio, allowSilentVideo, audioLoudness, clipSettings, validClip, validTransfer, validFilename, validSizeLimits, validSelection, validMediaTags, subtitleClipError, removalError, normalizedRemoval, pictureError, recordLive, liveLimitSeconds, liveLimitError, liveCheckError, editCompatibleMp4, keepEditingSource, keepAudioSource, keepSourceTracks, onOptionsChange, mediaAudioPreference, mediaVideoPreference, videoPicture, preferredSourceFormats, replayOnly, coverOnly])

  function assign<K extends keyof DownloadOptions>(key: K, value: DownloadOptions[K], patch?: Partial<DownloadOptions>) {
    const track = chosenTrack.current
    const changesTrackType = key === 'mode' && track && (value === 'audio') !== (track.mode === 'audio')
    if (changesTrackType) chosenTrack.current = null
    setOptions(previous => {
      const next = { ...previous, [key]: value, ...patch }
      if (changesTrackType && next.advanced && next.advanced.formatSelector === track.selector) {
        next.advanced = { ...next.advanced, formatSelector: null, audioMultistreams: false }
      }
      return next
    })
    setActivePreset('')
    setError('')
  }

  function changeTranscriptionFallback(enabled: boolean) {
    setOptions(previous => ({
      ...previous,
      transcribeFallback: enabled,
      includeSubtitles: previous.includeSubtitles || (enabled && !showFallback && previous.mode === 'video'),
      packSubtitles: previous.packSubtitles || (enabled && !showFallback && previous.mode === 'pack'),
    }))
    setActivePreset('')
    setError('')
  }

  function useQuality(value: number | null, basis?: QualityBasis) {
    assign('quality', value, { qualityBasis: value === null ? options.qualityBasis : basis })
    qualityControl.current?.focus()
  }

  function chooseSourceCover(item: MediaItem, cover?: SourceCover) {
    changeAdvanced({ ...advancedDefaults, ...options.advanced, thumbnailSelection: 'best',
      thumbnailChoice: cover && { mediaKey: mediaIdentity(item), id: cover.id, signature: cover.signature } })
  }

  function applyPreset(id: string, value: DownloadOptions) {
    chosenTrack.current = null
    setCombineTrackAudio(true)
    setActivePreset(id)
    setOptions(value)
    if (value.mode === 'cover') setBatchMerge(null)
    setRecordingDuration(value.liveLimitSeconds ? formatDuration(value.liveLimitSeconds) : '')
    setFrameRates(frameRateDraft(value.videoPicturePreference))
    setPictureOpen(Boolean(value.videoPicturePreference))
    const assignedClips = clipRanges(value).map(range => ({
      id: nextClipId.current++,
      start: formatClipTime(range.start),
      end: formatClipTime(range.end),
    }))
    setClipOpen(assignedClips.length > 0)
    setClipDrafts(assignedClips.length ? assignedClips : [{ id: nextClipId.current++, start: '', end: '' }])
    setRemovalDrafts(removalFields(value))
    setError('')
  }

  function optionsWithClip(): DownloadOptions | null {
    if (!validClip || !validTransfer || !validFilename || !validSizeLimits || !validSelection || !validMediaTags || subtitleClipError || removalError || pictureError || liveLimitError || liveCheckError) return null
    return {
      ...options, ...clipSettings, recordLive, liveLimitSeconds, editCompatibleMp4, keepEditingSource, keepAudioSource, keepSourceTracks, packAudio, hlsSections: undefined, audioPreference, selection: normalizedSelectionRules(options.selection),
      allowSilentVideo,
      afterDownloadTranscription: target.kind === 'sidecars' ? undefined : options.afterDownloadTranscription,
      audioLoudness,
      removeRanges: normalizedRemoval?.length ? normalizedRemoval : undefined,
      videoCodecPreference: mediaVideoPreference,
      videoPicturePreference: videoPicture,
      subtitleSourceFormats: preferredSourceFormats,
      sizeLimits: (replayOnly || coverOnly) && options.sizeLimits ? { ...options.sizeLimits, scope: 'output' } : options.sizeLimits,
      includeSubtitles: usingOriginalClip && options.mode === 'video' ? includeSubtitles : options.includeSubtitles,
      packSubtitles: usingOriginalClip && options.mode === 'pack' ? packSubtitles : options.packSubtitles,
    }
  }

  function downloadOptions(): DownloadOptions | null {
    const prepared = optionsWithClip()
    return prepared && { ...prepared, advanced, includeSubtitles, packSubtitles, transcribeFallback, recordLive,
      audioPreference: mediaAudioPreference, hlsSections: hlsSections.length ? hlsSections : undefined }
  }

  function changeRecordingDuration(value: string) {
    setRecordingDuration(value)
    setActivePreset('')
    setError('')
  }

  function changeClipDrafts(update: (previous: ClipDraft[]) => ClipDraft[]) {
    setClipDrafts(update)
    setActivePreset('')
    setError('')
  }

  function chooseMediaTrack(recipe: TrackRecipe) {
    chosenTrack.current = recipe
    setOptions(previous => ({
      ...previous,
      mode: recipe.mode === 'video' && previous.mode === 'pack' ? 'pack' : recipe.mode,
      packVideo: previous.packVideo || (recipe.mode === 'video' && previous.mode === 'pack'),
      advanced: { ...advancedDefaults, ...previous.advanced,
        formatSelector: recipe.selector, audioMultistreams: recipe.audioMultistreams, videoMultistreams: false },
    }))
    setActivePreset('')
    setError('')
  }

  function changeTrackAudio(combine: boolean, recipe?: TrackRecipe) {
    setCombineTrackAudio(combine)
    if (recipe) chooseMediaTrack(recipe)
  }

  function changeAdvanced(value: NonNullable<DownloadOptions['advanced']>) {
    if (value.formatSelector !== options.advanced?.formatSelector ||
      value.audioMultistreams !== (options.advanced?.audioMultistreams ?? false) ||
      value.videoMultistreams !== (options.advanced?.videoMultistreams ?? false)) chosenTrack.current = null
    assign('advanced', value)
  }

  function restoreAutomaticTracks() {
    setCombineTrackAudio(true)
    if (options.advanced) changeAdvanced({ ...options.advanced, formatSelector: null, audioMultistreams: false, videoMultistreams: false })
  }

  function applyClip({ start, end }: LinkTime, toggle: boolean) {
    const audioOnly = selected.length === 1 && knownAudioOnly(selected[0])
    if (!canClip || (audioOnly && options.mode !== 'audio')) {
      if (audioOnly) chosenTrack.current = null
      setOptions(previous => ({
        ...previous, mode: audioOnly ? 'audio' : previous.mode === 'pack' ? 'pack' : 'video',
        packVideo: (!audioOnly && previous.mode === 'pack') || previous.packVideo,
        advanced: audioOnly && previous.advanced
          ? { ...previous.advanced, formatSelector: null, audioMultistreams: false, videoMultistreams: false }
          : previous.advanced,
      }))
    }
    setClipOpen(true)
    const chosen = { id: nextClipId.current++, start: formatClipTime(start), end: end === null ? '' : formatClipTime(end) }
    const parsedStart = parseClipTime(chosen.start)
    const parsedEnd = parseClipTime(chosen.end)
    const sameRange = (draft: ClipDraft) => parseClipTime(draft.start) === parsedStart && Object.is(parseClipTime(draft.end), parsedEnd)
    const editId = clipDrafts.find(sameRange)?.id ??
      clipDrafts.find(draft => !draft.start.trim() && !draft.end.trim())?.id ?? chosen.id
    changeClipDrafts(previous => {
      const existing = previous.find(sameRange)
      if (existing) {
        if (!toggle) return previous
        const remaining = previous.filter(draft => draft.id !== existing.id)
        return remaining.length ? remaining : [{ id: chosen.id, start: '', end: '' }]
      }
      const empty = previous.find(draft => !draft.start.trim() && !draft.end.trim())
      if (empty) return previous.map(draft => draft.id === empty.id ? { ...chosen, id: empty.id } : draft)
      return previous.length < MAX_CLIP_RANGES ? [...previous, chosen] : previous
    })
    if (!toggle) {
      requestAnimationFrame(() => clipRef.current?.querySelector<HTMLInputElement>(
        `[data-clip-id="${editId}"] input[name="${end === null ? 'clip-end' : 'clip-start'}"]`,
      )?.focus())
    }
  }

  function addSourceSubtitleClip(range: ClipRange, subtitle?: SubtitleChoice) {
    if (hlsSections.length) return '请先恢复整条下载，再按字幕时间截取。'
    if (hasRemoval) return '请先清空「移除片段」中的时间段，再按字幕时间截取。'
    const duration = selected[0]?.duration
    const end = typeof duration === 'number' && Number.isFinite(duration) && duration > 0
      ? Math.min(duration, range.end) : range.end
    if (!isValidRange({ start: range.start, end })) return '这段字幕的时间超出了作品时长。'
    const startTime = formatClipTime(range.start)
    const endTime = formatClipTime(end)
    const hasMatch = clipDrafts.some(draft =>
      parseClipTime(draft.start) === parseClipTime(startTime) && parseClipTime(draft.end) === parseClipTime(endTime))
    if (!hasMatch && clipDrafts.length >= MAX_CLIP_RANGES && clipDrafts.every(draft => draft.start.trim() || draft.end.trim())) {
      return `每条媒体最多导出 ${MAX_CLIP_RANGES} 个片段。`
    }
    setMoreSettingsOpen(true)
    applyClip({ start: range.start, end }, false)
    if (subtitle) setOptions(previous => ({
      ...previous,
      ...(previous.mode === 'pack' ? { packSubtitles: true } : { includeSubtitles: true }),
      subtitleFormat: alignedSubtitleFormat,
      subtitleLanguage: null,
      subtitleTracks: [subtitle],
      subtitlePreference: undefined,
    }))
  }

  function openManualTracks() {
    if (target.kind === 'sidecars') {
      if (options.mode === 'pack') assign('packVideo', true)
      else assign('mode', 'video')
    }
    const details = advancedRef.current?.querySelector('details')
    if (!details) return
    details.open = true
    requestAnimationFrame(() => {
      const field = details.querySelector('input[type="text"]') ?? details.querySelector('summary')
      if (field instanceof HTMLElement) field.focus()
    })
  }

  async function chooseDestination() {
    setChoosingDestination(true)
    setDestinationError('')
    try {
      const chosen = await open({ title: '选择本次保存位置', defaultPath: storage && storageNeedsAttention(storage)
        ? undefined : destination || undefined, directory: true, multiple: false })
      if (chosen) setDestinationOverride(chosen)
    } catch (failure) {
      setDestinationError(message(failure))
    } finally {
      setChoosingDestination(false)
    }
  }

  function prepareDraft(): EnqueueDraft | null {
    setError('')
    if (!canEnqueue) return null
    const prepared = downloadOptions()
    if (!prepared) {
      const invalid = clips.findIndex(range => !isValidRange(range))
      setError(invalid >= 0 ? '请填写片段 ' + (invalid + 1) + ' 的起止时间，结束须晚于开始。' : '请检查下载选项。')
      return null
    }
    if (hasClip && hasKnownLive) {
      setError('请等待所选内容直播结束后再截取片段。')
      return null
    }
    for (const [index, clip] of clips.entries()) {
      const exceeded = selected.find(item => item.duration !== null && clip.end > item.duration + 0.5)
      if (exceeded) {
        setError('片段 ' + (index + 1) + ' 的结束时间超出了「' + exceeded.title + '」的时长。')
        return null
      }
    }
    const scheduledAt = schedule === savedScheduleValue ? savedSchedule : schedule === null ? undefined : parseSchedule(schedule)
    if (scheduledAt === null) {
      setError('请选择晚于当前时间的计划开始时间。')
      return null
    }
    return {
      items: orderBatch(candidates, batchOrder, mediaSort, batchOrder === 'random' ? randomRanks : manualRanks),
      orderLabel: candidates.length > 1 ? orderLabel : undefined,
      options: prepared,
      preferences: { destinationOverride, scheduledAt,
        batchMerge: batchMerge ? { mode: batchMerge.mode, title: mergeTitle || undefined } : undefined,
        batchFailureLimit: !recovery && candidates.length > 1 ? batchFailureLimit : undefined,
        batchSuccessLimit,
        batchStopOnArchive: !recovery && candidates.length > 1 && canStopOnArchive && batchStopOnArchive ? true : undefined,
        batchStopOnFiltered: !recovery && candidates.length > 1 && canStopOnFiltered && batchStopOnFiltered ? true : undefined },
    }
  }

  function changePreviewItems(items: MediaItem[], change: PlanItemsChange) {
    if (change === 'order' || batchOrder === 'custom') {
      setManualRanks(new Map(items.map((item, index) => [mediaIdentity(item), index])))
    }
    if (change === 'order') setBatchOrder('custom')
    else {
      setUnchecked(previous => {
        const next = new Set(previous)
        if (change.selected) next.delete(change.key)
        else next.add(change.key)
        return next
      })
    }
    setPreview(previous => previous && {
      ...previous, items, orderLabel: change === 'order' ? batchOrderLabels.custom : previous.orderLabel,
    })
  }

  async function loadDetails(candidates: MediaItem[]) {
    const report = await api.batchMediaDetails(candidates)
    setDetails(previous => new Map([...previous, ...report.items.map(item => [mediaIdentity(item), item] as const)]))
    return report
  }

  async function refreshSingleDetails() {
    if (waitingForDetails) return
    setRefreshingDetails(true)
    setDetailsError('')
    setDetailsRetryAt(undefined)
    try {
      const report = await loadDetails([{ ...analyzed[0], isFlat: true }])
      setDetailsError(report.warnings.join('\n'))
      setDetailsRetryAt(report.rateLimited?.[0]?.until)
      if (querySavedTracks && report.items.some(item => mediaIdentity(item) === singleKey && item.formats?.length)) setFocusAudio(true)
    } catch (failure) {
      setDetailsError(message(failure))
    } finally {
      setRefreshingDetails(false)
    }
  }

  async function submit(draft: EnqueueDraft, allowDuplicate?: true) {
    if (!onEnqueue) return false
    try {
      const success = await onEnqueue(draft.items, draft.options, draft.preferences, allowDuplicate)
      if (success) {
        const remainingEditor = {
          ...draftEditor, destination: undefined, schedule: null, batchMerge: null,
          unchecked: onDraftSubmitted ? [...new Set([...draftEditor.unchecked, ...draft.items.map(mediaIdentity)])] : draftEditor.unchecked,
        }
        submitted.current = {
          editor: JSON.stringify(remainingEditor),
          items,
          capture: onDraftChange,
        }
        setDestinationOverride(undefined)
        setSchedule(null)
        setBatchMerge(null)
        if (onDraftSubmitted) setUnchecked(new Set(remainingEditor.unchecked))
        await onDraftSubmitted?.(items, remainingEditor)
      }
      return success
    } catch (failure) {
      setError(message(failure))
      return false
    }
  }

  useEffect(() => {
    if (!quickRequested || handledQuick.current || enqueueing || recovery || planEdit) return
    // Consume the request before enqueueing so a render or retry cannot repeat it.
    handledQuick.current = true
    onQuickHandled?.()
    if (choosingVideo && (videoSummary.silent || needsSilentFallback)) {
      setError(videoSummary.silent
        ? '来源只有无声视频，请确认是否仍要保存画面。'
        : '当前画质没有可用声音，请选择有声画质或确认保存画面。')
      return
    }
    const draft = prepareDraft()
    if (draft) void submit(draft)
    else if (!canEnqueue) setError('请核对下载内容和画质，或展开更多设置。')
  })

  const previewButton = !recovery && !planEdit && <button className="secondary-button" type="button" disabled={!canEnqueue} onClick={() => {
    const draft = prepareDraft()
    if (draft) setPreview(draft)
  }}><Icon name="list" />预览下载计划</button>
  const silentFallbackToggle = canAllowSilent && <Check label="无可用音轨时，仍保存画面"
    checked={allowSilentVideo === true} disabled={enqueueing} onChange={checked => assign('allowSilentVideo', checked || undefined)} />
  const audioFormatField = (
    <SelectField label={packAudio ? '独立音频格式' : '音频格式'} value={options.audioFormat}
      onChange={value => {
        if (isAudioFormat(value)) assign('audioFormat', value, {
          audioQuality: supportsAudioQuality(value) ? options.audioQuality : undefined,
          audioLoudness: supportsLoudness(value) ? options.audioLoudness : undefined,
        })
      }}>
      {audioFormatIds.map(format => <option key={format} value={format}>{audioFormats[format].label}</option>)}
    </SelectField>
  )
  const subtitleFormatField = (
    <SelectField label="字幕格式" value={options.subtitleFormat} onChange={value => { if (isSubtitleFormat(value)) assign('subtitleFormat', value) }}>
      {subtitleFormats.map(format => <option key={format.id} value={format.id}>{format.label}</option>)}
    </SelectField>
  )
  const sizeOptions = selected.length === 1 && (choosingVideo || options.mode === 'audio') && !hasKnownLive &&
    selected[0].liveStatus !== 'post_live' && !recordLive && advanced?.waitForVideo == null &&
    !advanced?.liveFromStart && !hasClip && !hasRemoval && !advanced?.chapterFilter && !hlsSections.length
    ? downloadOptions() : null
  const compareQuality = choosingVideo && !advanced?.formatSelector?.trim()
  const sizeScope = sizeOptions && compareQuality
    ? { ...sizeOptions, quality: null, qualityBasis: undefined } : sizeOptions
  function videoSoundNote(states?: PlannedVideoAudio[]) {
    const confirmed = videoAudioSummary(states)
    const warning = confirmed ? states?.includes('silent') : videoSummary.warning
    return <div className="video-sound-result">
      <p role="status" data-warning={warning}>
        <Icon name={warning ? 'alert' : 'audio'} tiny />
        <strong>声音</strong>
        <span>{confirmed ?? videoSummary.sound}</span>
      </p>
      {manualVideo && <button type="button" ref={automaticTrackControl} className="media-link-button" onClick={restoreAutomaticTracks}>改用自动选轨</button>}
      {higherSoundQuality !== undefined && <button type="button" ref={higherQualityControl} className="media-link-button" disabled={enqueueing}
        onClick={() => useQuality(higherSoundQuality, options.qualityBasis)}>改用有声画质（{qualityLabel(higherSoundQuality, shortEdge ? undefined : items[0])}）</button>}
      {videoSummary.audioOnly &&
        <button type="button" className="media-link-button" onClick={() => assign('mode', 'audio')}>改为下载音频</button>}
    </div>
  }
  const subtitlePicker = choosingSubtitles && (hasSubtitles || options.subtitleLanguage || options.subtitlePreference || Boolean(options.subtitleTracks?.length))
    ? <SubtitlePicker items={selected} options={options} disabled={enqueueing}
      clip={selected.length === 1 && !hasKnownLive && selected[0].liveStatus !== 'post_live' && !recordLive ? {
        label: subtitleClipAudio ? '加入音频片段' : '加入视频片段',
        subtitleFormat: subtitleClipAudio ? undefined : alignedSubtitleFormat,
        add: addSourceSubtitleClip,
      } : undefined} onChange={value => {
      setOptions(previous => ({ ...previous, ...value }))
      setActivePreset('')
      setError('')
    }} />
    : null
  const transcriptionPrompt = canOfferFallback ? (
    <div className="fallback-option">
      {(transcriptionReady || savedFallback) && <Check label="缺少所选字幕时自动转写" checked={transcribeFallback} onChange={changeTranscriptionFallback} />}
      <button className={transcriptionReady ? 'media-link-button' : 'secondary-button'} type="button" disabled={enqueueing}
        onClick={() => setTranscriptionOpen('fallback')}><Icon name="subs" tiny />{transcriptionReady ? '转写设置' : '启用语音转写'}</button>
      {!transcriptionReady && <p className="fallback-note">{savedFallback ? '此计划使用自动转写。请先在这台电脑启用语音转写。' : '缺少字幕时自动在本机生成。'}</p>}
    </div>
  ) : null
  const liveSetupInPrimary = canRecordLive && hasKnownLive
  const scheduleInLiveSetup = liveSetupInPrimary && candidates.length === 1 && hasUpcoming && !recovery
  const checkAt = scheduledLiveAt === undefined ? undefined : suggestedBroadcastCheckAt(scheduledLiveAt)
  const proposedSchedule = checkAt !== undefined && checkAt > Date.now() / 1000 ? scheduleInputValue(checkAt) : undefined
  const canProposeSchedule = proposedSchedule !== undefined && parseSchedule(proposedSchedule) === checkAt
  const scheduleControls = <SchedulePicker value={schedule} disabled={enqueueing} openWhenScheduled={scheduleInLiveSetup}
    onChange={value => { setSchedule(value); setError('') }} />
  const liveSetup = canRecordLive && <details className="advanced live-options" data-primary={liveSetupInPrimary}
    open={liveSetupInPrimary || recordLive || waitingForLive || Boolean(recordingDuration) || advanced?.liveFromStart}>
    <summary>{liveSetupInPrimary && <Icon name="clock" tiny />}
      <span>直播录制{liveLimitSeconds ? ` · ${formatDuration(liveLimitSeconds)} 自动保存` : ''}</span>
      {liveSetupInPrimary && <Icon name="chevron" tiny />}
    </summary>
    {scheduledLiveAt !== undefined && <p className="field-hint live-broadcast-time">
      来源预计开播 <time dateTime={new Date(scheduledLiveAt * 1000).toISOString()}>{displaySchedule(scheduledLiveAt)}</time>
      {' · 本机时间'}
    </p>}
    {scheduleInLiveSetup && items.length === 1 && schedule === null && canProposeSchedule && <button type="button" className="secondary-button live-schedule-suggestion"
      disabled={enqueueing} onClick={() => {
        if (parseSchedule(proposedSchedule) !== checkAt) {
          setError('建议的检查时间已过。可以现在排队等待开播。')
          return
        }
        setSchedule(proposedSchedule)
        if (!waitingForLive) assign('advanced', { ...advancedDefaults, ...options.advanced, waitForVideo: defaultLiveCheckInterval })
        setError('')
      }}>开播前开始检查</button>}
    {(!hasKnownLive || recordLive) && <>
      <Check label="将所选链接作为直播流录制" checked={recordLive} disabled={enqueueing} onChange={value => assign('recordLive', value)} />
      <p className="field-hint">适用于直接粘贴的 HLS 等直播流地址。</p>
    </>}
    {(!allCandidatesLive || hasUpcoming || waitingForLive) && <>
      <Check label="等待开播" checked={waitingForLive} disabled={enqueueing} onChange={checked =>
        assign('advanced', { ...advancedDefaults, ...options.advanced, waitForVideo: checked ? defaultLiveCheckInterval : null })} />
      {hasUpcoming && <p className="field-hint">{waitingForLive
        ? '保持应用运行，开播后会自动开始录制。'
        : '如果任务开始时还未开播，本次录制会结束。'}</p>}
      {waitingForLive && <div className="fields live-check-interval"><label>开播检查最短间隔（秒）
        <input type="number" min={minLiveCheckInterval} max={maxLiveCheckInterval} step={1} value={liveCheckInterval || ''}
          disabled={enqueueing} aria-invalid={Boolean(liveCheckError)} aria-describedby={liveCheckError ? liveCheckHintId : undefined}
          onChange={event => assign('advanced', { ...advancedDefaults, ...options.advanced,
            waitForVideo: event.currentTarget.valueAsNumber || 0 })} />
      </label></div>}
      {liveCheckError && <p id={liveCheckHintId} className="dialog-error" role="alert">{liveCheckError}</p>}
    </>}
    {scheduleInLiveSetup && scheduleControls}
    <Check label="尝试从直播开头录制" checked={advanced?.liveFromStart === true} disabled={enqueueing}
      onChange={liveFromStart => assign('advanced', { ...advancedDefaults, ...options.advanced, liveFromStart })} />
    {advanced?.liveFromStart && <p className="field-hint">是否能补录开头取决于来源站点和直播回看范围。</p>}
    {canLimitRecording ? <fieldset className="live-duration" disabled={enqueueing}>
      <legend>录制时长</legend>
      <div className="live-duration-choices" role="group" aria-label="常用录制时长">
        {recordingDurations.map(option => <button className="secondary-button" key={option.label} type="button"
          aria-pressed={requestedLiveLimit === option.seconds}
          onClick={() => changeRecordingDuration(option.seconds ? formatDuration(option.seconds) : '')}>{option.label}</button>)}
      </div>
      <div className="fields"><label>自定义录制时长
        <input type="text" value={recordingDuration} placeholder="如 1:30:00" aria-invalid={liveLimitError !== null}
          aria-describedby={durationHintId} onChange={event => changeRecordingDuration(event.currentTarget.value)} />
      </label></div>
      <p className="field-hint" id={durationHintId}>填时分秒或秒数。按录到的内容时长自动保存，也可从队列提前结束并保存。</p>
      {liveLimitError && <p className="dialog-error" role="alert">{liveLimitError}</p>}
    </fieldset> : hasKnownLive
      ? <p className="field-hint">只勾选直播后可设置录制时长。</p>
      : recordingDuration && <p className="field-hint">预设的录制时长适用于直播条目。</p>}
  </details>

  return (
    <div className="inspector-form">
      <div className="inspector-scroll">
        {recovery?.note && <p className="retry-draft-note">{recovery.note} 核对后可保存并重试。</p>}
        {single ? <><SinglePreview key={mediaIdentity(items[0])} item={items[0]} compact={Boolean(planEdit)} />
          {reviewSingle && singleKey !== undefined && <label className="checkline">
            <input type="checkbox" checked={!unchecked.has(singleKey)} disabled={enqueueing} onChange={event => {
              const next = new Set(unchecked)
              if (event.currentTarget.checked) next.delete(singleKey)
              else next.add(singleKey)
              setUnchecked(next)
              setError('')
            }} />确认下载此作品
          </label>}
        </> : (
          <BatchSelection items={items} unchecked={unchecked} sort={mediaSort} onSort={setMediaSort} onDetails={loadDetails}
            mediaFilters={batchMediaFilters} onMediaFiltersChange={setBatchMediaFilters}
            downloadResolutionFloor={options.selection?.minSourceResolution}
            onUseResolutionFloor={enqueueing ? undefined : minSourceResolution => assign('selection', { ...options.selection, minSourceResolution })}
            onOpenLibraryTask={onOpenLibraryTask}
            libraryKind={libraryKind === 'sidecars' ? undefined : libraryKind} onChange={next => {
            setUnchecked(next)
            setError('')
          }} />
        )}
        {!coverOnly && !replayOnly && selected.length === 1 && <LinkClipSuggestions item={selected[0]} drafts={clipDrafts}
          disabled={enqueueing} onChoose={time => applyClip(time, false)} />}
        {!coverOnly && !replayOnly && selected.length > 1 && selected.some(item => item.linkTimes?.length) &&
          <p className="field-hint">只勾选一条视频后，可以把它的分享链接时间加入截取片段。</p>}
        {hlsItem && hlsId && <HlsSections key={hlsId} item={hlsItem} identified={hlsInventory}
          selected={hlsSections} disabled={enqueueing} onIdentified={sections => {
            setIdentifiedHls(previous => new Map(previous).set(hlsId, sections))
          }} onSelection={indices => {
            setHlsChoices(previous => {
              const next = new Map(previous)
              if (indices.length) next.set(hlsId, indices)
              else next.delete(hlsId)
              return next
            })
            setError('')
          }} />}
        {selectedHlsInBatch && <div className="hls-sections-conflict">
          <p className="dialog-error" role="status">分段下载一次支持一个条目。请保留一个条目，或恢复整条下载。</p>
          <button className="secondary-button" type="button" disabled={enqueueing} onClick={() => {
            setHlsChoices(previous => {
              const next = new Map(previous)
              selected.forEach(item => next.delete(mediaIdentity(item)))
              return next
            })
            setError('')
          }}>所选条目改用整条下载</button>
        </div>}

        <section className="download-choice" aria-labelledby={downloadChoiceId}>
          <h3 id={downloadChoiceId}>下载什么</h3>
          <div className="mode-tabs" data-replay={offersReplay} role="group" aria-label="下载内容">
            {modes.filter(mode => mode.id !== 'chat' || offersReplay).map(mode => <button className="mode-tab" type="button" key={mode.id} aria-pressed={options.mode === mode.id} onClick={() => {
              if (mode.id === 'cover') setBatchMerge(null)
              assign('mode', mode.id)
            }}>
              <Icon name={mode.icon} />{mode.label}
            </button>)}
          </div>

          {replayOnly && <p className="field-hint" role="status">{candidates.length
            ? `另存 YouTube 回放聊天 JSON。${candidates.length < selected.length ? `已排除 ${selected.length - candidates.length} 个当前不支持的条目。` : ''}`
            : '没有可用的回放聊天。请选取已结束且开放聊天回放的 YouTube 条目。'}</p>}

          {options.mode === 'pack' && <div className="options-list">
            <Check label="视频" checked={options.packVideo} onChange={value => assign('packVideo', value)} />
            {options.packVideo && <div className="pack-audio-option">
              <Check label="独立音轨" checked={packAudio} onChange={value => assign('packAudio', value)} />
            </div>}
            <Check label={canChooseSidecar ? '字幕' : '字幕（没有可用来源）'} checked={canChooseSidecar && options.packSubtitles} disabled={!canChooseSidecar} onChange={value => assign('packSubtitles', value)} />
            <Check label="封面" checked={options.packCover} onChange={value => assign('packCover', value)} />
            <Check label="简介" checked={options.packDescription} onChange={value => assign('packDescription', value)} />
          </div>}

          {choosingVideo && <div className="fields primary-download-fields primary-video-fields">
            {manualVideo ? <dl className="selected-quality">
              <dt>所选画质</dt>
              <dd>{videoSummary.resolution ?? '按指定格式'}</dd>
            </dl> : <SelectField label="画质" value={cap === null ? '' : shortEdge ? `short:${cap}` : cap} selectRef={qualityControl}
              disabled={enqueueing} onChange={value => {
                const choice = qualityChoices.find(choice => choice.value === value)
                if (choice) useQuality(choice.quality, choice.qualityBasis)
              }}>
              {qualityChoices.map(choice => <option key={choice.value} value={choice.value}>{choice.label}</option>)}
            </SelectField>}
            <SelectField label="文件格式" value={options.container} disabled={enqueueing}
              onChange={value => assign('container', value as DownloadOptions['container'])}>
              <option value="mp4">MP4 · 常用</option><option value="mkv">MKV · 多轨</option><option value="webm">WebM</option>
              <option value="mov">ProRes MOV · 剪辑</option><option value="original">随来源</option>
            </SelectField>
          </div>}
          {options.mode === 'audio' && <div className="fields primary-download-fields">{audioFormatField}</div>}
          {options.mode === 'subs' && canChooseSidecar && <div className="fields primary-download-fields">{subtitleFormatField}</div>}
          {options.mode === 'subs' && subtitlePicker}
          {options.mode === 'subs' && transcriptionPrompt}
          {options.mode === 'subs' && subtitleOnly && !candidates.length && !transcribeFallback &&
            <p className="output-note" role="status">选中的作品没有可下载的字幕。</p>}
          {coverOnly && <>
            <div className="fields primary-download-fields">
              <SelectField label="保存范围" value={advanced?.thumbnailChoice ? 'chosen' : advanced?.thumbnailSelection ?? 'best'}
                disabled={enqueueing} onChange={value => changeAdvanced({ ...advancedDefaults, ...options.advanced,
                  thumbnailSelection: value === 'all' ? 'all' : 'best', thumbnailChoice: undefined })}>
                {thumbnailSelections.map(choice => <option key={choice.id} value={choice.id}>{choice.label}</option>)}
                {advanced?.thumbnailChoice && <option value="chosen">已指定一张封面</option>}
              </SelectField>
              <SelectField label="图片格式" value={advanced?.thumbnailFormat ?? ''} disabled={enqueueing}
                onChange={value => changeAdvanced({ ...advancedDefaults, ...options.advanced,
                  thumbnailSelection: options.advanced?.thumbnailSelection ?? 'best',
                  thumbnailFormat: thumbnailFormats.find(format => format.id === value)?.id ?? null })}>
                <option value="">保留原格式</option>
                {thumbnailFormats.map(format => <option key={format.id} value={format.id}>{format.label}</option>)}
              </SelectField>
            </div>
            {selected.length === 1 && <SourceCoverPicker key={coverTarget} item={selected[0]} disabled={enqueueing}
              selected={advanced?.thumbnailChoice} onSelect={cover => chooseSourceCover(selected[0], cover)} />}
          </>}
          {sizeOptions ? <SourceDetailsCheck key={JSON.stringify([mediaIdentity(selected[0]), sizeScope])}
            item={selected[0]} options={sizeOptions} disabled={enqueueing || refreshingDetails}
            soundNote={choosingVideo ? videoSoundNote : undefined} onQuality={compareQuality ? useQuality : undefined}
            qualityChoices={compareQuality ? qualityChoices : undefined} />
            : choosingVideo && videoSoundNote()}
          {needsSilentFallback && silentFallbackToggle}
          {needsSilentFallback && !canAllowSilent && <p className="field-hint">当前下载设置需要音频。</p>}
          {exceedsQualityCap && <p className="output-note" role="status" data-warning="true">
            <Icon name="alert" tiny />来源没有符合上限的画质。
            <button type="button" className="media-link-button" disabled={enqueueing}
              onClick={() => useQuality(null)}>改用最高可用</button>
          </p>}
        </section>
        {liveSetupInPrimary && liveSetup}

        <details className="download-more" open={moreSettingsOpen} onToggle={event => setMoreSettingsOpen(event.currentTarget.open)}>
          <summary><Icon name="settings" />更多设置<Icon name="chevron" tiny /></summary>
          <div className="inspector-fields">
            {single && <>
              {!coverOnly && <MediaDetails item={items[0]} activeSelector={advanced?.formatSelector ?? null}
                activeMultistreams={advanced?.audioMultistreams === true} activeMode={target.kind}
                embedMetadata={advanced?.embedMetadata === true}
                onEmbedMetadata={embedMetadata => assign('advanced', { ...advancedDefaults, ...options.advanced, embedMetadata })}
                combineAudio={combineTrackAudio} mergeAudioControl={mergeAudioControl}
                onCombineAudio={changeTrackAudio} onAutomaticTracks={restoreAutomaticTracks} onTrack={chooseMediaTrack}
                onChapter={(start, end) => applyClip({ start, end }, true)} selectedClips={clips} onManual={openManualTracks} />}
              {(recovery || planEdit) && <>
                <button className="secondary-button" type="button" ref={querySavedTracks && !waitingForDetails ? queryTracksControl : undefined}
                  disabled={enqueueing || refreshingDetails || waitingForDetails} onClick={() => void refreshSingleDetails()}>
                  <Icon name="retry" />{refreshingDetails ? '正在查询…' : querySavedTracks ? '查询可用音轨' : planEdit ? '查询轨道和字幕' : '重新查询轨道和字幕'}
                </button>
                {detailsError && <p className="dialog-error" role="alert">{detailsError}</p>}
                {waitingForDetails && <p className="field-hint" role="status"><RetryTime until={detailsRetryAt} /></p>}
              </>}
              <details className="advanced" aria-label="作品信息">
                <summary>作品信息</summary>
                <div className="preview-source">
                  {items[0].publishedOn && <time dateTime={items[0].publishedOn}>{items[0].publishedOn}</time>}
                  {mediaCountLabels(items[0]).map(label => <span key={label}>{label}</span>)}
                  {items[0].license && <span title={items[0].license}>来源标注许可 · {items[0].license}</span>}
                  {items[0].availability === 'public' && <span>来源标注 · 公开</span>}
                </div>
              </details>
              {!replayOnly && !coverOnly && <SourceCoverPicker key={mediaIdentity(items[0])} item={items[0]} disabled={enqueueing}
                selected={options.advanced?.thumbnailChoice?.mediaKey === mediaIdentity(items[0]) ? options.advanced.thumbnailChoice : undefined}
                onSelect={cover => chooseSourceCover(items[0], cover)} />}
            </>}
            <div className="download-saved-settings">
              <PresetControls activeId={activePreset} presets={presets} currentOptions={optionsWithClip}
                saveBlocked={filenameError || subtitleClipError || tagError || pictureError || liveLimitError || liveCheckError} onApply={applyPreset} onSaved={setActivePreset}
                onPresetsChanged={onPresetsChanged}
                onReset={() => applyPreset('', { ...defaultOptions, ...initialQuality(items) })} />
            </div>
            {!needsSilentFallback && silentFallbackToggle}
            {choosingVideo && <div className="fields">
              <SelectField label="源视频编码" value={videoCodecPreference?.codec ?? ''}
                disabled={enqueueing || Boolean(advanced?.formatSelector?.trim())}
                onChange={value => assign('videoCodecPreference', isVideoCodec(value) ? { ...videoCodecPreference, codec: value } : undefined)}>
                <option value="">自动选择</option>
                {Object.entries(videoCodecLabels).map(([codec, label]) => <option key={codec} value={codec}>{label}</option>)}
              </SelectField>
              {videoCodecPreference && <SelectField label="无匹配编码时" value={videoCodecPreference.required ? 'required' : 'automatic'}
                disabled={enqueueing || Boolean(advanced?.formatSelector?.trim())}
                onChange={value => assign('videoCodecPreference', { codec: videoCodecPreference.codec, required: value === 'required' })}>
                <option value="automatic">自动选择其他编码</option><option value="required">停止该项下载</option>
              </SelectField>}
            </div>}
            {choosingVideo && videoCodecPreference && <p className="field-hint">{advanced?.formatSelector?.trim()
              ? '手动选轨已启用。恢复自动选轨后使用编码偏好。'
              : mediaAudioPreference ? '先匹配音轨偏好，再按视频编码选轨。最终编码取决于导出设置。'
                : '用于选择源视频轨道。最终编码取决于导出设置。'}</p>}
            {choosingVideo && <details className="advanced" open={pictureOpen} onToggle={event => setPictureOpen(event.currentTarget.open)}>
              <summary>源画面规格{videoPicture && !manualVideo && ` · ${videoPictureLabel(videoPicture)}`}</summary>
              <div className="fields">
                <SelectField label="动态范围" value={dynamicRange ?? ''} disabled={enqueueing || manualVideo}
                  onChange={value => assign('videoPicturePreference', { ...options.videoPicturePreference,
                    dynamicRange: isDynamicRange(value) ? value : undefined })}>
                  <option value="">自动选择</option>
                  {Object.entries(dynamicRangeLabels).map(([id, label]) => <option key={id} value={id}>{label}</option>)}
                </SelectField>
                <SelectField label="无匹配画面时" value={options.videoPicturePreference?.required ? 'required' : 'automatic'}
                  disabled={enqueueing || manualVideo || !videoPicture}
                  onChange={value => assign('videoPicturePreference', { ...options.videoPicturePreference, required: value === 'required' })}>
                  <option value="automatic">自动选择其他轨道</option><option value="required">停止该项下载</option>
                </SelectField>
                {(['min', 'max'] as const).map(key => <label key={key}>{key === 'min' ? '最低帧率（fps）' : '最高帧率（fps）'}
                  <input type="text" inputMode="decimal" placeholder="不限" disabled={enqueueing || manualVideo}
                    value={frameRates[key]} onChange={event => {
                      setFrameRates({ ...frameRates, [key]: event.currentTarget.value })
                      setActivePreset('')
                      setError('')
                    }} />
                </label>)}
              </div>
              <p className="field-hint">{manualVideo ? '恢复自动选轨后使用画面规格。' :
                '按来源信息选轨。引擎可能将未标明动态范围的轨道列为 SDR。'}</p>
            </details>}
            {pictureError && <p className="dialog-error" role="alert">{pictureError}</p>}
            {choosingVideo && options.container === 'original' &&
              <p className="field-hint">保留源容器。遇到分开的音视频轨道时，由下载引擎选择兼容容器合并。</p>}
            {choosingVideo && options.container === 'mov' &&
              <p className="field-hint">导出 ProRes 422 LT 与 48 kHz／24 位 PCM，适合 SDR 视频剪辑。转换需要时间，成品通常比源文件大。</p>}
            {canEditMp4 && <div className="options-list">
              <Check label="剪辑兼容（H.264 / AAC）" checked={editCompatibleMp4}
                onChange={value => assign('editCompatibleMp4', value)} />
              {editCompatibleMp4 && <p className="field-hint">适用于 SDR 视频。兼容轨道直接保留，需要转换时会延长处理时间。</p>}
            </div>}
            {canKeepEditingSource && <div className="options-list">
              <Check label="保留转换前视频" checked={keepEditingSource}
                onChange={value => assign('keepEditingSource', value)} />
              {keepEditingSource && <p className="field-hint">{editingVideo
                ? '需要剪辑转换时，同时保存输入视频。已合轨或截取的内容按对应的合轨视频或片段保存。'
                : '换封装或转码时，同时保存输入视频。来源分轨时保留合轨后、转换前的视频。'}</p>}
            </div>}
            {canKeepSourceTracks && <div className="options-list">
              <Check label="保留原始分轨" checked={keepSourceTracks === true}
                onChange={value => assign('keepSourceTracks', value || undefined)} />
              {keepSourceTracks && <p className="field-hint">下载分开提供的音视频时，同时保存合并成品和原始分轨。分轨会占用额外空间。</p>}
            </div>}

            {choosingAudio && <div className="fields">
              {packAudio && audioFormatField}
              <AudioEncodingSelect format={options.audioFormat} encoding={options} chevron disabled={enqueueing}
                onChange={encoding => assign('bitrate', encoding.bitrate, { audioQuality: encoding.audioQuality })} />
            </div>}
            {choosingAudio && <div className="fields">
              <AudioLoudnessSelect value={audioLoudness} disabled={enqueueing} onChange={target =>
                assign('audioLoudness', target, target && !supportsLoudness(options.audioFormat) ? { audioFormat: 'wav', audioQuality: undefined } : undefined)} />
            </div>}
            {canKeepAudioSource && <div className="options-list">
              <Check label="保留转换前媒体" checked={keepAudioSource === true}
                onChange={value => assign('keepAudioSource', value || undefined)} />
              {keepAudioSource && <p className="field-hint">提取或转码时，同时保存下载到的源音轨或音视频文件。</p>}
            </div>}
            {packAudio && <p className="field-hint">从每个视频成品分别导出各条音轨，无需为音轨再次下载。按章节拆分时从主视频导出音轨。</p>}
            {audioLoudness && <p className="field-hint">{packAudio ? '先测量每条音轨，再以 48 kHz 编码为所选格式。' : '先测量音轨响度，再以 48 kHz 编码为所选格式。'}</p>}
            {options.mode === 'audio' && audioExport.bitrate && !audioLoudness && (!hasClip || fastClip) &&
              <p className="field-hint">编码目标用于转码，已有目标编码时优先保留原音轨。</p>}
            {choosingAudio && options.audioQuality != null &&
              <p className="field-hint">VBR 会随声音内容调整码率，成品大小在导出后确定。</p>}
            {options.mode === 'audio' && options.audioFormat === 'original' &&
              <p className="field-hint">保留音轨编码。音视频在同一文件时，提取原音轨到兼容的音频容器。</p>}
            {options.mode === 'audio' && options.audioFormat === 'best' &&
              <p className="field-hint">按来源选择容器，必要时转换成可用的常见格式。</p>}
            {target.kind !== 'sidecars' && <div className="fields format-sort-priority">
              <SelectField label="源格式优先" value={sortPreset?.id ?? (formatSort ? 'custom' : '')}
                disabled={enqueueing || Boolean(advanced?.formatSelector?.trim())} onChange={value => {
                  const preset = sortPresets.find(preset => preset.id === value)
                  assign('advanced', { ...advancedDefaults, ...options.advanced, formatSort: preset?.expression ?? null, formatSortForce: false })
                }}>
                <option value="">引擎默认</option>
                {sortPresets.map(preset => <option key={preset.id} value={preset.id}>{preset.label}</option>)}
                {formatSort && !sortPreset && <option value="custom" disabled>自定义排序</option>}
              </SelectField>
            </div>}
            {target.kind !== 'sidecars' && <LanguagePreferencePicker value={audioPreference}
              sourceLanguages={sourceAudioFormats.flatMap(format => format.language ?? [])}
              sourceChannels={sourceAudioFormats.flatMap(format => format.audioChannels ?? [])}
              disabled={enqueueing} onChange={value => assign('audioPreference', value)}
              inactiveReason={advanced?.formatSelector ? '手动选轨优先。恢复自动选轨后会应用此偏好。' : undefined} />}

            {options.mode === 'video' && (
              <div className="options-list">
                <Check label={canChooseSidecar ? '同时保存字幕' : '同时保存字幕（来源无字幕）'} checked={canChooseSidecar && options.includeSubtitles} disabled={!canChooseSidecar} onChange={value => assign('includeSubtitles', value)} />
                <Check label="同时保存封面" checked={options.includeCover} onChange={value => assign('includeCover', value)} />
              </div>
            )}

            {options.mode !== 'subs' && subtitlePicker}
            {choosingSubtitles && options.mode !== 'subs' && canChooseSidecar && <div className="fields">{subtitleFormatField}</div>}
            {choosingSubtitles && options.subtitleFormat === 'original' && !subtitleClipError &&
              <p className="field-hint">保留来源字幕格式，文件扩展名由实际字幕轨决定。</p>}
            {sidecarsRequested && options.subtitleFormat === 'original' && !subtitleClipError &&
              (hasSubtitles || Boolean(subtitleSourceFormats?.length)) &&
              <SubtitleSourceFormats value={subtitleSourceFormats} items={selected} disabled={enqueueing}
                onChange={value => assign('subtitleSourceFormats', value)} />}
            {embeddingRequested && !advanced?.embedSubtitles && !sidecarsRequested && !transcribeFallback &&
              <p className="field-hint">开启字幕导出可保存当前格式的独立文件。</p>}

            {options.mode !== 'subs' && transcriptionPrompt}
            {target.kind !== 'sidecars' && <DownloadTranscriptionOptions value={automatic}
              canVideo={target.kind === 'video'} model={automaticModel} keyReady={keyReady}
              disabled={enqueueing} sectionRef={automaticSettings}
              onSetup={() => setTranscriptionOpen('automatic')} onChange={value => assign('afterDownloadTranscription', value)} />}
            {transcriptionOpen && <Modal title={transcriptionReady ? '转写设置' : '启用语音转写'}
              onClose={() => setTranscriptionOpen(undefined)} closeDisabled={transcriptionBusy}>
              <TranscriptionSettings value={transcription} onBusyChange={setTranscriptionBusy} inline onChange={value => {
                onTranscriptionInstalled(value)
                recheckAutomaticModel()
                if (!transcriptionReady && transcriptionOpen === 'fallback') changeTranscriptionFallback(true)
                setTranscriptionBusy(false)
                setTranscriptionOpen(undefined)
              }} />
            </Modal>}
            {transcribeFallback && <p className="fallback-note">{options.subtitleFormat === 'original'
              ? '缺少源字幕时，转写结果保存为独立的 SRT 文件。'
              : '转写结果保存为独立字幕文件。'}</p>}
            {choosingSubtitles && withoutSubtitles > 0 && !transcribeFallback && <p className="field-hint">{
              subtitleOnly && !candidates.length ? '所选条目没有匹配的字幕。' :
                subtitleOnly ? `${withoutSubtitles} 项没有匹配的字幕，加入队列时会跳过。` :
                  `${withoutSubtitles} 项没有匹配的字幕，将继续保存其他内容。`
            }</p>}


            {!liveSetupInPrimary && liveSetup}
            {canClip && <ClipEditor detailRef={clipRef} open={clipOpen} drafts={clipDrafts} fast={fastClip}
              audio={options.mode === 'audio'} sourceAudio={sourceAudioClip} disabled={enqueueing} onOpen={setClipOpen}
              onFast={value => assign('fastClip', value, !value && sourceAudioClip ? { audioFormat: 'wav', audioQuality: undefined } : undefined)}
              onUpdate={(id, update) => changeClipDrafts(previous => previous.map(draft => draft.id === id ? { ...draft, ...update } : draft))}
              onAdd={() => {
                const added = { id: nextClipId.current++, start: '', end: '' }
                changeClipDrafts(previous => previous.length < MAX_CLIP_RANGES ? [...previous, added] : previous)
                requestAnimationFrame(() => clipRef.current?.querySelector<HTMLElement>('.clip-row:last-child input')?.focus())
              }}
              onRemove={id => {
                const empty = { id: nextClipId.current++, start: '', end: '' }
                changeClipDrafts(previous => previous.length <= 1 ? [empty] : previous.filter(draft => draft.id !== id))
              }} />}
            {hasClip && selected.length > 1 && <p className="field-hint">当前截取区间会应用于所选的 {selected.length} 条媒体。</p>}
            {choosingVideo && <RemoveSegmentsEditor item={selected.length === 1 ? selected[0] : undefined}
              drafts={removalDrafts} ranges={normalizedRemoval ?? []} disabled={enqueueing} error={removalError}
              onChange={update => {
                setRemovalDrafts(update)
                setActivePreset('')
                setError('')
              }} />}
            {hasRemoval && selected.length > 1 && !removalError &&
              <p className="field-hint">当前移除区间会应用于所选的 {selected.length} 条视频。</p>}
            {!coverOnly && <div className="fields">
              <SelectField label="随下载附带章节" value={options.advanced?.chapterSidecar ?? ''} disabled={enqueueing}
                onChange={value => assign('advanced', { ...advancedDefaults, ...options.advanced,
                  chapterSidecar: chapterSidecarFormats.find(choice => choice.id === value)?.id ?? null })}>
                <option value="">关闭</option>
                {chapterSidecarFormats.map(choice => <option key={choice.id} value={choice.id}>{choice.label}</option>)}
              </SelectField>
            </div>}
            {!coverOnly && options.advanced?.chapterSidecar && <p className="field-hint">每个条目保存一份来源章节，沿用原视频的时间。{options.advanced.chapterSidecar === 'srt' && '章节时间不完整时，跳过这份字幕。'}</p>}
            <div ref={advancedRef}><AdvancedOptionsPanel value={options.advanced} onChange={changeAdvanced}
              target={target} hasSubtitles={hasSubtitles} disabled={enqueueing}
              onVideoPassword={selected.length === 1 && onVideoPassword ? () => onVideoPassword(selected[0]) : undefined}
              filenamePreview={{ item: selected[0], quality: options.quality, extension: filenameExtension }} /></div>
            {!scheduleInLiveSetup && scheduleControls}
            {schedule && schedule === restoredDraft?.schedule && parseSchedule(schedule) === null &&
              <p className="field-hint" role="status">草稿里的计划时间已过期。请更改时间或取消定时后继续。</p>}
            {!recovery && candidates.length > 1 && <details className="advanced batch-failure-options">
              <summary>批次控制{batchFailureLimit && ` · 失败 ${batchFailureLimit} 次后暂停`}
                {!invalidBatchSuccess && batchSuccessLimit && ` · 完成 ${batchSuccessLimit} 项后暂停`}
                {canStopOnArchive && batchStopOnArchive && ' · 遇到归档时暂停'}
                {canStopOnFiltered && batchStopOnFiltered && ' · 筛选未通过时暂停'}
                {batchOrder !== 'original' && ` · ${orderLabel}`}</summary>
              <div className="fields">
                <SelectField label="入队顺序" value={batchOrder} disabled={enqueueing} onChange={value => {
                  if (value === 'random') setRandomRanks(previous => assignRandomRanks(items, previous))
                  setBatchOrder(value as BatchOrder)
                }}>
                  {Object.entries(batchOrderLabels).filter(([key]) => key !== 'custom' || manualRanks.size > 0)
                    .map(([key, label]) => <option key={key} value={key}>{label}</option>)}
                </SelectField>
                {batchOrder === 'random' && <button type="button" className="secondary-button batch-shuffle"
                  disabled={enqueueing} onClick={() => setRandomRanks(assignRandomRanks(items))}>重新打乱</button>}
                {batchOrder === 'listed' && <p className="field-hint">当前条目排序为「{orderLabel}」，会应用到全部勾选项。</p>}
                <SelectField label="失败时" value={batchFailureLimit ?? ''} disabled={enqueueing}
                  onChange={value => setBatchFailureLimit(value ? Number(value) : undefined)}>
                  <option value="">继续下载其余项目</option>
                  {[...new Set([1, 2, 3, 5, 10, ...(batchFailureLimit ? [batchFailureLimit] : [])])].sort((a, b) => a - b)
                    .map(limit => <option key={limit} value={limit}>累计 {limit} 次后暂停本批</option>)}
                </SelectField>
                <label>成功几项后暂停
                  <input type="text" inputMode="numeric" placeholder="不限" value={batchSuccessDraft} disabled={enqueueing}
                    aria-invalid={invalidBatchSuccess} onChange={event => setBatchSuccessDraft(event.currentTarget.value)} />
                </label>
              </div>
              <p className="field-hint">成功保存的任务计入完成上限，每条任务计一次。并发数随剩余名额调整。</p>
              {canStopOnArchive && <div className="batch-archive-control">
                <Check label="遇到已归档条目时暂停本批" checked={batchStopOnArchive} disabled={enqueueing} onChange={setBatchStopOnArchive} />
              </div>}
              {!batchMerge && <div className="batch-archive-control">
                <Check label="遇到筛选未通过的条目时暂停本批" checked={canStopOnFiltered && batchStopOnFiltered}
                  disabled={enqueueing || !canStopOnFiltered} onChange={setBatchStopOnFiltered} />
                {!canStopOnFiltered && <p className="field-hint">添加有效的下载筛选条件后即可启用。</p>}
              </div>}
              {((canStopOnArchive && batchStopOnArchive) || (canStopOnFiltered && batchStopOnFiltered)) &&
                <p className="field-hint">本批按下载计划顺序逐项处理。其他批次可以并行。</p>}
            </details>}
            {showBatchMerge && <BatchMergeOptions value={batchMerge} unavailable={batchMergeUnavailable} titleInvalid={mergeTitleInvalid}
              selectedCount={selected.length} disabled={enqueueing} onChange={value => { setBatchMerge(value); setError('') }} />}
            <TransferOptions value={options.transfer} onChange={value => assign('transfer', value)} disabled={enqueueing}
              aria2Available={aria2Available} aria2InstallState={aria2InstallState}
              canAccelerateHttp={canClip && !hasClip && !hlsSections.length && !allCandidatesLive && !recordLive && !liveLimitSeconds &&
                !advanced?.liveFromStart && advanced?.waitForVideo == null && !advanced?.chapterFilter &&
                (options.sizeLimits?.scope !== 'source' || (options.sizeLimits.minKib == null && options.sizeLimits.maxKib == null))}
              canKeepFragments={(choosingVideo || options.mode === 'audio') && !hasClip && !recordLive && !liveLimitSeconds &&
                !advanced?.liveFromStart && advanced?.waitForVideo == null && !advanced?.chapterFilter} />
            <SizeLimitsPanel value={options.sizeLimits} onChange={value => assign('sizeLimits', value)} disabled={enqueueing} onlyOutput={replayOnly || coverOnly} />
            <SelectionRulesPanel value={options.selection} onChange={value => assign('selection', value)} disabled={enqueueing} />
          </div>
        </details>
      </div>
      <div className="inspector-footer">
        {sourceQualityCapped && <div className="output-note batch-quality-note" data-warning="true">
          <Icon name="alert" tiny />
          <span role="status">来源筛选最低 {qualityLabel(minimumSourceResolution)}，本次下载最高 {qualityLabel(cap)}。</span>
          <button className="media-link-button" type="button" disabled={enqueueing}
            onClick={() => useQuality(null)}>改用最高可用</button>
        </div>}
        {needsHlsRange && <div className="replacement-range">
          <p className="field-hint">原任务选择了 HLS 分段。请重新勾选分段，或确认使用新链接当前的下载范围。</p>
          <Check label="使用新链接当前的下载范围" checked={confirmedHlsRange} disabled={enqueueing} onChange={setConfirmedHlsRange} />
        </div>}
        <div className="inspector-destination">
          <div className="inspector-destination-summary">
            <span>{destinationLabel}</span>
            <span className="inspector-destination-path" title={destination}>{destination || '—'}</span>
            {storage && <span className="inspector-storage-note" data-warning={storageNeedsAttention(storage)}
              role="status">{storageLabel(storage)}</span>}
          </div>
          <button className="secondary-button" type="button" aria-label="选择本次保存位置" disabled={enqueueing || choosingDestination} onClick={() => void chooseDestination()}>
            <Icon name="folder" />更改
          </button>
          {destinationOverride && <button className="icon-button" type="button" aria-label="恢复默认保存位置" title="恢复默认保存位置" disabled={enqueueing || choosingDestination} onClick={() => {
            setDestinationOverride(undefined)
            setDestinationError('')
          }}><Icon name="x" tiny /></button>}
        </div>
        {destinationError && <p className="dialog-error" role="alert">{destinationError}</p>}
        {error && <p className="dialog-error" role="alert">{error}</p>}
        {subtitleClipError && <p className="dialog-error" role="status">{subtitleClipError}</p>}
        {hlsUnavailable && <p className="dialog-error" role="status">重新识别后，部分所选分段已不可用。请取消未识别的分段，或恢复整条下载。</p>}
        {hlsConflicts.length > 0 && <p className="dialog-error" role="status">使用 HLS 分段前，请调整{hlsConflicts.join('、')}，或恢复整条下载。</p>}
        {batchMerge && batchMergeUnavailable && <p className="dialog-error" role="status">{batchMergeUnavailable}</p>}
        {invalidBatchSuccess && <p className="dialog-error" role="alert">请填写有效的正整数。留空表示不限。</p>}
        {automatic && !canRunAutomatic && <button className="media-link-button" type="button" onClick={() => {
          setMoreSettingsOpen(true)
          setFocusTranscription(true)
        }}>查看转写设置</button>}
        {planEdit ? <div className="inspector-download-actions">
          <button className="secondary-button" type="button" disabled={planEditBusy} onClick={planEdit.onClose}>取消编辑</button>
          <button className="primary-button" type="button" disabled={!canEnqueue || planEditBusy} onClick={() => {
            const draft = prepareDraft()
            if (draft) planEdit.onApply(draft)
          }}><Icon name="list" />应用并预览</button>
        </div> : <div className="inspector-download-actions">
          {previewButton}
          {recovery && <button className="secondary-button" type="button" disabled={enqueueing}
            onClick={recovery.onCancel}>取消编辑</button>}
          <button className="primary-button" type="button" disabled={!canEnqueue} onClick={() => {
            const draft = prepareDraft()
            if (draft) void submit(draft)
          }}><Icon name={recovery ? 'retry' : 'tray'} />{recovery
            ? enqueueing ? '正在重新排队…' : recovery.replacingSource ? '更换链接并重试' : '保存并重试'
            : analyzing ? '正在解析…' : enqueueing ? '正在加入…' : batchMerge ? '安排合并 · ' + candidates.length + ' 项' :
              schedule ? (allCandidatesLive && canRecordLive ? '预约录制' : '预约下载') : allCandidatesLive && canRecordLive
                ? (hasUpcoming && waitingForLive ? '等待开播并录制' : '录制直播') + (candidates.length > 1 ? ` · ${candidates.length} 项` : '')
                : candidates.length > 1 ? '下载 ' + candidates.length + (coverOnly ? ' 项封面' : ' 项') :
                options.mode === 'video' && (videoSummary.silent || needsSilentFallback) ? '下载无声视频' :
                '下载' + (modes.find(mode => mode.id === options.mode)?.label ?? '')}</button>
        </div>}
      </div>
      {preview && <Suspense fallback={<p className="field-hint" role="status">正在打开下载计划…</p>}>
        <DownloadPreview draft={preview} onItemsChange={changePreviewItems}
          context={{ defaultDestination, libraryTasks, transcription, onTranscriptionInstalled }}
          onOpenLibraryTask={onOpenLibraryTask}
          onAdjustAudio={excluded => {
            if (excluded?.size) setUnchecked(previous => new Set([...previous, ...excluded]))
            setPreview(null)
            setFocusAudio(true)
          }}
          onPreferencesChange={preferences => {
            setDestinationOverride(preferences.destinationOverride)
            setPreview(previous => previous && { ...previous, preferences })
          }}
          onConfirm={(allowDuplicate, excluded) => submit(excluded
            ? { ...preview, items: preview.items.filter(item => !excluded.has(mediaIdentity(item))) }
            : preview, allowDuplicate)}
          onClose={() => setPreview(null)} />
      </Suspense>}
    </div>
  )
}

function SinglePreview({ item, compact = false }: { item: MediaItem; compact?: boolean }) {
  const [covers, setCovers] = useState<{ urls: string[]; attempt: number }>()
  const [working, setWorking] = useState(false)
  const [failure, setFailure] = useState<{ text: string; retryAt?: number }>()
  const now = useRetryClock([failure?.retryAt])
  const waiting = failure?.retryAt !== undefined && failure.retryAt > now
  const access = item.availability !== 'public' && sourceAvailabilityLabel(item.availability)

  async function refresh() {
    setWorking(true)
    setFailure(undefined)
    try {
      const urls = await api.refreshSourceCoverUrls(item)
      setCovers(previous => ({ urls, attempt: (previous?.attempt ?? 0) + 1 }))
    } catch (error) {
      setFailure({ text: message(error), retryAt: rateLimitedUntil(error) })
    } finally {
      setWorking(false)
    }
  }

  return <header className="download-media" data-has-cover={!compact}>
    {!compact && <div className="media-cover">
      {working ? <div className="media-fallback" role="status">正在重新读取封面…</div> :
        <SourceImage key={covers?.attempt ?? 0} source={item.url} alt="作品封面"
          address={covers ? covers.urls[0] ?? null : item.thumbnail}
          alternatives={covers ? covers.urls.slice(1) : item.thumbnailAlternatives}
          fallback={reason => reason === 'loading' ? <div className="media-fallback" role="status">正在加载封面…</div> :
            <div className="media-fallback cover-load-failed">
              <span>{reason === 'missing' ? '来源未提供封面' : '封面暂时无法加载'}</span>
              <button className="media-link-button" type="button" disabled={waiting} onClick={() => void refresh()}>重新读取封面</button>
            </div>} />}
      {item.duration !== null && <time className="duration">{formatDuration(item.duration)}</time>}
    </div>}
    <div className="download-media-info">
      <h3 className="preview-title" dir="auto" title={item.title}>{item.title}</h3>
      <div className="preview-source"><Platform source={item.source} />{item.author && <><span aria-hidden="true">·</span>
        <span className="download-media-author" dir="auto" title={item.author}>{item.author}</span></>}
        <LiveBadge status={item.liveStatus} />
        {access && <span>来源标注 · {access}</span>}
      </div>
      {!compact && failure && <p className="field-hint" role="status">
        {waiting && failure.retryAt !== undefined ? <RetryTime until={failure.retryAt} /> : failure.text}
      </p>}
    </div>
  </header>
}
