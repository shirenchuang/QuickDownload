import { Channel, invoke } from '@tauri-apps/api/core'
import type { AdvancedOptions } from './advanced'
import type { Connection, DownloadTransfer, WebsiteSetting } from './connection'
import type { TranscriptionLanguage, TranscriptionQuality, TranscriptionSettingsValue, TranscriptionSetup } from './transcription'
import type { SizeLimits, SizeResult } from './size-limits'
import type { AudioFormat, LoudnessTarget } from './audio-formats'
import type { SubtitleFormat } from './subtitle-formats'
import type { SelectionRules } from './SelectionRules'
import type { MediaTags } from './media-tags'
import type { VideoCodecPreference } from './video-codecs'
import type { VideoPicturePreference } from './video-picture'
import type { FolderBy } from './FolderOrganization'

export type SubtitleChoice = { id: string; automatic: boolean }
export type Subtitle = SubtitleChoice & { label: string; formats?: string[] }
export type MediaFormat = {
  id: string
  extension: string
  width: number | null
  height: number | null
  fps: number | null
  dynamicRange?: string
  videoCodec: string | null
  audioCodec: string | null
  formatNote?: string | null
  audioBitrate?: number | null
  audioChannels?: number | null
  language: string | null
  size: number | null
  approximate: boolean
  protocol: string | null
}
export type SourceResolution = { dimensions?: [number, number]; shortEdgeUpperBound: number | null }
// The desktop lists up to this many formats in the media inspector.
export const mediaFormatLimit = 140
export type Chapter = { title: string; start: number; end: number | null }
export type ChapterExportFormat = 'txt' | 'csv' | 'srt'
export type ChapterTimelineSource = 'online' | 'file'
export type LinkTime = { start: number; end: number | null }
export type HlsSection = { index: number; heights: number[] }
export type VideoOrientation = 'landscape' | 'portrait' | 'square'
export type MediaDetailsReport = {
  items: MediaItem[]
  warnings: string[]
  rateLimited?: { key: string; until: number }[]
}

export type MediaAvailability = 'public' | 'unlisted' | 'private' | 'needsAuth' | 'subscriberOnly' | 'premiumOnly'

export type MediaItem = {
  url: string
  title: string
  source: string
  author: string | null
  creator?: string | null
  mediaId?: string | null
  archiveKeys?: string[]
  sourceIndex?: number | null
  playlistTitle?: string | null
  duration: number | null
  viewCount?: number
  likeCount?: number
  commentCount?: number
  license?: string
  availability?: MediaAvailability
  publishedOn?: string | null
  thumbnail: string | null
  thumbnailAlternatives?: string[]
  heights: number[]
  sourceResolution?: SourceResolution
  orientation?: VideoOrientation
  subtitles: Subtitle[]
  isFlat: boolean
  replayChat?: boolean
  douyinGuestPlayback?: boolean
  formats?: MediaFormat[]
  chapters?: Chapter[]
  linkTimes?: LinkTime[]
  liveStatus?: string | null
  scheduledLiveAt?: number
  playlistIndex?: number | null
}

export type SearchProvider = 'youtube' | 'bilibili' | 'soundcloud'

export type SearchSourceReport = {
  id: SearchProvider
  label: string
  count: number
  duplicates: number
  warnings: string[]
  error?: string
  rateLimitedUntil?: number
}

export type SearchResult = {
  items: MediaItem[]
  warnings: string[]
  sources?: SearchSourceReport[]
}

export type PlaylistPageInfo = {
  sourceUrl: string
  title: string
  start: number
  end: number
  total: number | null
  nextStart: number | null
  rateLimitedUntil?: number
  members?: [number, string][]
  author?: string
  description?: string
}

export type LinkFailure = {
  position: number
  message: string
  loginSettings: boolean
  networkSettings?: boolean
  passwordRequired?: boolean
  resolvedUrl?: string
  rateLimitedUntil?: number
  siteProbeDeferred?: boolean
  scheduledRetryAt?: number
}

export type LinkAnalysis = {
  items: MediaItem[]
  warnings: string[]
  playlists: PlaylistPageInfo[]
  failures: LinkFailure[]
  itemPositions: number[]
  playlistPositions: number[]
}

export type PlaylistSelectionResult = {
  items: MediaItem[]
  warnings: string[]
  selectedCount: number
  missingIndices: number[]
  total: number | null
}

export function mediaIdentity(item: MediaItem) {
  return item.playlistIndex == null ? item.url : item.url + '\n' + item.playlistIndex
}

export type ClipRange = { start: number; end: number }
export type SourceCover = { id: string; signature: string; url: string; extension: string; width: number | null; height: number | null }
export type AudioPreference = { languages: string[]; channels?: number; fallback?: 'automatic' | 'required' }
export type SubtitlePreference = Pick<AudioPreference, 'languages' | 'fallback'> & { manualOnly?: boolean; mode?: 'first' | 'each' | 'requireAll' }
export type VideoContainer = 'mp4' | 'mkv' | 'webm' | 'mov' | 'original'
export type QualityBasis = 'height' | 'shortEdge'

export type DownloadOptions = {
  mode: 'video' | 'audio' | 'subs' | 'cover' | 'pack' | 'chat'
  quality: number | null
  qualityBasis?: QualityBasis
  allowSilentVideo?: boolean
  container: VideoContainer
  audioFormat: AudioFormat
  audioPreference?: AudioPreference
  videoCodecPreference?: VideoCodecPreference
  videoPicturePreference?: VideoPicturePreference
  bitrate: number
  audioQuality?: number
  audioLoudness?: LoudnessTarget
  subtitleLanguage: string | null
  subtitleTracks?: SubtitleChoice[]
  subtitlePreference?: SubtitlePreference
  subtitleFormat: SubtitleFormat
  subtitleSourceFormats?: string[]
  includeSubtitles: boolean
  includeCover: boolean
  packVideo: boolean
  packAudio?: boolean
  packSubtitles: boolean
  packCover: boolean
  packDescription: boolean
  start: number | null
  end: number | null
  clips?: ClipRange[]
  removeRanges?: ClipRange[]
  hlsSections?: number[]
  fastClip?: boolean
  advanced?: AdvancedOptions
  editCompatibleMp4?: boolean
  keepEditingSource?: boolean
  keepAudioSource?: boolean
  keepSourceTracks?: boolean
  transcribeFallback?: boolean
  afterDownloadTranscription?: AutomaticTranscriptionOptions
  recordLive?: boolean
  liveLimitSeconds?: number
  transfer?: DownloadTransfer
  sizeLimits?: SizeLimits
  selection?: SelectionRules
}

export type PortablePreset = { name: string; options: DownloadOptions }
export type PresetImport = { fileName: string; presets: PortablePreset[]; limit: number }

export type SubscriptionOrigin = { id: string; name: string }
type NetworkFailureReason = 'connection' | 'timeout' | 'serviceUnavailable'

export type MissingAttachment = 'subtitle' | 'embeddedSubtitles' | 'cover' | 'description'
export type MissingSubtitleTrack = { id: string; automatic?: boolean; fileOnly?: boolean }
export type AttachmentRecoveryStatus = {
  complete: MissingAttachment[]
  recoveredSubtitleTracks: MissingSubtitleTrack[]
  remainingSubtitleTracks: MissingSubtitleTrack[]
  files: { taskId: string; file: OutputFile }[]
}

export type Task = {
  id: string
  item: MediaItem
  options: DownloadOptions
  status: 'waiting' | 'downloading' | 'processing' | 'paused' | 'failed' | 'archived' | 'filtered' | 'limited' | 'done'
  destination: string
  outputPath: string | null
  error: string | null
  failureSummary?: { reason: string; storageRecovery?: boolean }
  progress: number | null
  speed: number | null
  eta: number | null
  downloadStep?: { kind: 'video' | 'audio' | 'subtitle' | 'track' | 'merging'; track?: { index: number; total: number } } | null
  recordingSeconds: number | null
  nextLiveCheckAt?: number | null
  scheduledAt?: number | null
  waitingForDestination?: boolean
  publishPending?: boolean
  rateLimitedUntil?: number | null
  rateLimitRetryUsed?: boolean
  siteLimitRetryAvailable?: boolean
  networkRetryAvailable?: boolean
  waitingForSiteDownloadLimit?: number
  waitingForSiteRecovery?: boolean
  networkRetry?: { attempt: number; at: number; reason: NetworkFailureReason }
  completedAt?: number | null
  publicationTime?: { modifiedAt: number | null; issue?: 'unavailable' | 'couldNotSet' }
  mediaIssues?: ('aspectRatio' | 'dashAudio' | 'hlsContainer' | 'duplicateMoov' | 'timestamps' | 'duration')[]
  missingAttachments?: MissingAttachment[]
  missingSubtitleTracks?: MissingSubtitleTrack[]
  attachmentRecoverySources?: string[]
  skippedFragments?: boolean
  videoAudio?: Record<string, { tracks: number }>
  mediaFiles?: string[]
  audioFiles?: string[]
  subtitleFiles?: string[]
  subtitleTranslations?: Record<string, string>
  transcriptionFiles?: string[]
  automaticTranscription?: AutomaticTranscriptionState
  automaticTranscriptionProgress?: BatchTranscriptionProgress
  batchMerge?: { mode: HistoryMergeMode; inputs: string[] }
  batchId?: string
  subscriptionOrigins?: SubscriptionOrigin[]
  sizeResult?: SizeResult
}

export type Settings = {
  destination: string
  concurrency: number
  connection?: Connection
  transcription?: TranscriptionSettingsValue
  folderBy?: FolderBy
}
export type ExternalLink = { id: number; url: string; receivedAt: number; title?: string; analysisFailed?: boolean; retryAt?: number }
export type ParkedDownloadDraft = {
  id: number; title: string; parkedAt: number; items: number; failures: number; playlists: number
  inboxLinks?: [number, string][]
}
export type InboxImportReceipt = { fileName: string; added: number; duplicates: number; updatedTitles: number; skipped: number }
export type WeChatServiceStatus = 'ready' | 'notReady' | 'unreported'
export type WeChatShareTest = { title: string; author: string | null; formatCount: number }
export type EngineExtractor = { name: string; broken: boolean; description?: string }
export type EngineExtractorCatalog = { version: string | null; entries: EngineExtractor[] }
export type EngineExtractorMatch = { entries: EngineExtractor[]; localSupport: string | null }
export const batchLinkLimit = 100
export const inboxLinkLimit = 2000
export type DownloadBatch = {
  title: string; failureLimit?: number; failures: number; successLimit?: number; completed?: number
  stopOnArchive?: boolean; archiveBoundary?: string; stopOnFiltered?: boolean; filterBoundary?: string
  submission?: { at: number; queued: number; skipped: number; reused: number }
}
export type Snapshot = {
  tasks: Task[]
  settings: Settings
  paused: boolean
  preventIdleSleep?: boolean
  taskNotifications?: boolean
  sleepRequest?: 'active' | 'unavailable'
  downloadBatches?: Record<string, DownloadBatch>
  externalLinks?: { count: number; rejected: boolean; storageError?: string }
}
export type TaskProgress = Pick<Task, 'id' | 'status' | 'progress' | 'speed' | 'eta' | 'downloadStep' | 'recordingSeconds' | 'nextLiveCheckAt' | 'automaticTranscriptionProgress'>
type SnapshotUpdate = (Snapshot | (Pick<Snapshot, 'externalLinks'> & { taskProgress?: TaskProgress[] })) & { revision?: number }
export type BatchImport = { fileName: string; urls: string[]; titles?: Record<string, string>; duplicates: number; invalid: number; ignored: number; limit: number }
export type SavedPlaylistEntry = { position: number; title?: string; url?: string; mediaId?: string }
export type SavedPlaylist = { url: string; title: string; fileName: string; entries: SavedPlaylistEntry[] }
export type RestoredPlaylistPage = {
  items: {item: MediaItem; verified: boolean}[]
  missing: number[]
  changed: number[]
  warnings: string[]
  total: number | null
  rateLimitedUntil?: number
}
export type SourceInfoImport = {
  links: { url: string; title: string | null; fileName: string; collection: boolean; position: number | null }[]
  warnings: { fileName: string; message: string }[]
  fileCount: number
  duplicates: number
  ignored: number
  overflow: number
  limit: number
  savedPlaylists?: SavedPlaylist[]
  savedSelectionLimitReached?: boolean
}
export type WorkbookPreview = {
  importId: string
  fileName: string
  sheets: string[]
  sheet: number
  columns: { index: number; letter: string; heading: string | null; totalLinks: number }[]
  selection: {
    index: number; links: { row: number; url: string; title?: string }[]; validCount: number
    duplicates: number; invalid: number; ignored: number; maxRow: number
    firstRow: number | null; lastRow: number | null
  } | null
  limit: number
}
type WorkbookRequest = { importId: string; sheet: number; column?: number; firstRow?: number; lastRow?: number }
export type RetrySuggestion = 'automaticFormat' | 'highestAvailableQuality' | 'audioLanguageFallback' | 'videoCodecFallback' |
  'videoPictureFallback' | 'codecAndAudioFallback' | 'trackFallback' | 'wholeHls'
export type RetryChange = 'automaticFormat' | 'removeQualityCap' | 'allowAudioFallback' | 'allowCodecFallback' | 'allowPictureFallback' | 'wholeHls'
export type RetryEdit = { options: DownloadOptions; changes: RetryChange[] }
export type TaskDiagnostics = { summary: string; recovery: string; events: string[]; loginSettings?: boolean; networkSettings?: boolean; passwordRequired?: boolean;
  storageRecovery?: boolean; suggestion?: RetrySuggestion; retryEdit?: RetryEdit }
type GuidedRetryTask = { id: string; title: string; source: string }
export type GuidedRetryReady = GuidedRetryTask & { kind: 'ready'; changes: RetryChange[] }
export type GuidedRetrySkipped = GuidedRetryTask & { kind: 'skipped'; reason: string }
export type GuidedRetryPreview = { rows: (GuidedRetryReady | GuidedRetrySkipped)[] }
export type GuidedRetryRequest = Pick<GuidedRetryReady, 'id' | 'changes'>
export type GuidedRetryResult = { applied: number; skipped: GuidedRetrySkipped[] }
export type SkippedDownload = MediaItem & { existingTaskId: string }
export type EnqueueResult = { added: number; skipped: SkippedDownload[]; taskId?: string; batchId?: string; mergeId?: string; reused?: number }
export type DownloadStorage = { kind: 'available'; freeBytes: number; volume?: string } |
  { kind: 'disconnected' | 'missing' | 'notDirectory' | 'readOnly' | 'inaccessible' | 'unknown' }
export type EnqueuePreview = {
  rows: { key: string; title: string; source: string; destination: string; folderName?: string; mediaTags?: MediaTags; duplicate: boolean; existingTaskId?: string; existingTaskSkippedFragments?: boolean; archived?: boolean }[]
  storage: (DownloadStorage & { path: string })[]
  checksArchive: boolean
  batchMerge?: { title: string; destination: string; folderName?: string; mode: HistoryMergeMode; reused: number }
}
export type SimulatedProcessingStep = 'save' | 'stream' | 'mergeTracks' | 'remux' | 'videoEncode' | 'editingCheck' |
  'proResCheck' | 'keepEditingSource' | 'extractAudio' | 'audioEncode' | 'audioCheck' | 'fastClip' | 'preciseClip' | 'splitChapters' |
  'removeSegments' | 'embedSubtitles' | 'writeMediaInfo' | 'exportPackAudio' | 'normalizeAudio' | 'transcribe' | 'sidecars' | 'unconfirmed'
export type PlannedVideoAudio = 'source' | 'merge' | 'silent' | 'unknown'
export type SourceTrackDescription = {
  id: string; kind: 'video' | 'audio' | 'muxed' | 'unknown'
  width?: number; height?: number
  language?: string; note?: string; videoCodec?: string; audioCodec?: string; audioChannels?: number; fps?: number; dynamicRange?: string
}
export type SimulatedPlanRow = {
  key: string
  files: { name: string; bytes: number | null; approximate: boolean; processing?: SimulatedProcessingStep[]; videoAudio?: PlannedVideoAudio }[]
  sidecars?: { name: string; kind: 'subtitle' | 'cover' | 'description' | 'infoJson' | 'link' | 'chapters' | 'replayChat' | 'sourceFragments' | 'sourceTracks' | 'conversionSource'; language?: string }[]
  sourceBytes: number | null
  approximate: boolean
  sourceSizeIncomplete?: boolean
  sourceId: string | null
  formatIds: string[]
  videoAudio?: PlannedVideoAudio[]
  tracks?: SourceTrackDescription[]
  subtitleFormats?: string[]
  processing?: SimulatedProcessingStep[]
  formatCheck?: 'selected' | 'all'
  warning: string | null
  filtered?: boolean
  rateLimitedUntil?: number
}
export type SimulatedPlan = { rows: SimulatedPlanRow[]; skippedCount: number }
export type HistoryExportFormat = 'csv' | 'json'
export type PortableTask = {
  url: string
  title: string
  source: string
  author?: string
  duration?: number
  sourceIndex?: number
  playlistTitle?: string
  publishedOn?: string
  availability?: MediaAvailability
  playlistIndex?: number
  liveStatus?: 'is_live' | 'is_upcoming'
  subtitleChoices?: { id: string; automatic: boolean }[]
  options: DownloadOptions
}
export type PortableDownloadPlan = {
  items: MediaItem[]
  options: DownloadOptions
  preferences: Omit<EnqueuePreferences, 'destinationOverride'>
}
export type PlanExportFormat = 'json' | 'csv'
export type PlanReviewRow = {
  title: string
  source: string
  sourceIndex?: number
  action: 'queue' | 'duplicate' | 'saveAgain' | 'reuse' | 'archived' | 'filtered' | 'excluded' | 'excludedNoAudio' | 'excludedManually' |
    'pauseOnArchive' | 'pauseOnFilter' | 'afterPause'
  status: 'notChecked' | 'reviewed' | 'filtered' | 'missingDetails' | 'rateLimited'
  folderName?: string
  files?: string[]
  sidecars?: string[]
  tracks?: string[]
  processing?: string[]
  sourceBytes?: number | null
  approximate?: boolean
  sourceSizeIncomplete?: boolean
  rateLimitedUntil?: number
  warning?: string | null
}
export type TaskFile = { fileName: string; tasks: PortableTask[]; plan?: PortableDownloadPlan }
export type TaskFilePreview = {
  rows: { destination: string; duplicate: boolean; reason?: string }[]
  checksArchive: boolean
}
export type TaskFileResult = { added: number; skipped: number }
export type OutputFile = {
  name: string
  bytes: number
  modifiedAt?: number
  videoAudioTracks?: number
  kind: 'video' | 'audio' | 'subtitle' | 'cover' | 'details' | 'replayChat' | 'sourceFragments' | 'other'
  primary: boolean
  editingSource?: boolean
  sourceTrack?: boolean
  transcription?: boolean
  transcriptionOrigin?: { name: string; verified: boolean; video?: boolean; audioStream?: number }
  translationSource?: string
  translationTrack?: number
  bilingualTranslation?: boolean
  review?: 'media' | 'subtitle' | 'source' | 'description' | 'replayChat'
}
export type TaskOutputs = { directory: string; files: OutputFile[]; missingPrimary: boolean }
export type PlaybackCompatibility = {
  kind: 'compatibility'
  name: string
  recommendation: 'saveCopy' | 'saveSubtitleCopy' | 'useCompatiblePlayer' | 'preserveSubtitleTracks'
}
export type TaskPlayback = { kind: 'opened' } | { kind: 'chooseFile' } | PlaybackCompatibility
export type DeliveryFile = OutputFile & { recoveryTaskId?: string }
export type DeliveryPreview = {
  groups: { taskId: string; title: string; skippedFragments?: boolean; missingAttachments?: MissingAttachment[]; missingSubtitleTracks?: MissingSubtitleTrack[]; files: DeliveryFile[] }[]
  warnings: { message: string; relink?: { id: string; title: string } }[]
}
export type DeliverySelection = Pick<DeliveryFile, 'name' | 'bytes' | 'modifiedAt' | 'recoveryTaskId'> & { taskId: string }
export type DeliveryProgress = { current: string; completedFiles: number; totalFiles: number; copiedBytes: number; totalBytes: number }
export type DeliveryReceipt = { name: string; files: number; bytes: number; recoveredTasks?: number; tasksWithUnresolvedAttachments?: number }
export type DeliveryVerification = { name: string; method: 'sha256' | 'crc32'; files: number; issueCount: number;
  issues: { name: string; reason: string }[]; sourceWarningFiles?: number;
  attachmentCoverage?: { recoveredTasks: number; unresolvedTasks: number; unresolved: { folder: string; missing: string }[] } }
export type HistoryRelinkPlan = {
  token: string
  directory: string
  rows: { id: string; title: string; oldPath: string; newPath: string }[]
  available: number
  unmatched: number
  ambiguous: number
  truncated: boolean
}
export type HistoryRelinkReceipt = { updated: number; skipped: number }
export type OutputTrack = {
  index: number
  kind: 'video' | 'audio' | 'subtitle'
  codec: string | null
  width: number | null
  height: number | null
  averageFps?: number
  dynamicRange?: string
  channels: number | null
  language: string | null
  title: string | null
  default: boolean
  subtitleExport?: { text: boolean; original: string }
  audioExtension?: string
}
export type OutputSourceReview = {
  kind: 'source'
  title: string | null
  author: string | null
  publishedOn: string | null
  license: string | null
  website: string | null
  url: string | null
  description: string | null
  descriptionTruncated: boolean
  selectedTracks?: SourceTrackDescription[]
} | { kind: 'description'; text: string; truncated: boolean }
export type OutputReview = { kind: 'media'; duration: number | null; tracks: OutputTrack[]; tags?: MediaTags; chapters?: Chapter[];
  canEditTags?: boolean; embeddedSource?: boolean }
  | OutputSubtitleReview
  | { kind: 'replayChat'; page: ReplayChatPage }
  | OutputSourceReview
export type OutputSubtitleReview = { kind: 'subtitle'; text: string; truncated: boolean;
  cues?: { startMillis: number; endMillis: number | null; text: string }[] }
export type PreviewedSubtitleTrack = { index: number; stamp: { bytes: number; modified: { secs: number; nanos: number } } }
export type ReplayChatFilter = { query: string; startMillis?: number; endMillis?: number }
export type ReplayChatCursor = { byte: number; action: number; fileSize: number; modifiedSeconds: number; modifiedNanos: number }
export type ReplayChatMessage = {
  offsetMillis: number | null
  author: string | null
  kind: 'text' | 'paidMessage' | 'membership' | 'sticker'
  amount: string | null
  text: string
  truncated: boolean
}
export type ReplayChatPage = { rows: ReplayChatMessage[]; next: ReplayChatCursor | null }
export type SavedCommentFilter = { query: string; kind: 'all' | 'top' | 'reply' }
export type SavedComment = {
  id: string | null
  parentId: string | null
  author: string | null
  text: string
  publishedAt: string | null
  likes: number | null
  pinned: boolean | null
  truncated: boolean
}
export type SavedCommentPage = { page: number; pageSize: number; total: number; matched: number; rows: SavedComment[] }
export type HistoryMergeSource = { taskId: string; name: string }
export type HistoryMergeMode = 'copy' | 'compatible'
export type HistoryMergeOutput = { name: string; path: string; skippedFragments?: boolean }
export type PlaylistFile = HistoryMergeSource & { title: string; video: boolean; selectedByDefault: boolean }
export type HistoryPlaylistPreview = { files: PlaylistFile[]; warnings: string[]; limit: number }
export type HistoryVideoFormat = 'mp4' | 'prores' | 'mkv'
export type HistoryAudioClipOptions = {
  track: number
  format: AudioFormat | 'editingWav'
  bitrate: number
  audioQuality?: number
  loudness?: LoudnessTarget
}
export type BatchVideoDiscovery = { files: (HistoryMergeSource & { title: string })[]; warnings: string[]; limit: number }
export type BatchFileProgress = { finished: number; total: number; current: string }
export type HistoryClipsReceipt = {
  directory: string | null
  results: { number: number; name: string | null; subtitles: string[]; openIndex: number | null;
    error: string | null; transcriptionMissing?: boolean }[]
  warnings: string[]
  cancelled: boolean
}
type ClipSubtitleSelection = { transcriptionVersion: string; includeTranscription: boolean } |
  { embeddedSubtitle: { track: PreviewedSubtitleTrack; include: boolean } }
export type HistoryFrameFormat = 'png' | 'jpg' | 'webp'
type HistoryFrameOptions = { track: number; format: HistoryFrameFormat; maxEdge?: number }
export type HistoryFramesReceipt = {
  directory: string | null
  results: { time: number; name: string | null; openIndex: number | null; error: string | null }[]
  cancelled: boolean
}
export type BatchVideoReceipt = {
  directory: string | null
  results: (HistoryMergeSource & { output: string | null; error: string | null })[]
  cancelled: boolean
}
export type EmbeddedSubtitleFormat = 'original' | 'srt' | 'vtt' | 'ass'
export type TranscriptionFormat = 'srt' | 'vtt' | 'ass' | 'lrc' | 'txt'
export type AutomaticTranscriptionOptions = {
  output: 'srt' | 'soft' | 'softMp4' | 'hard' | 'txt'
  translateToChinese: boolean
  bilingual?: boolean
}
export type AutomaticTranscriptionState = { kind: 'running' | 'finished' | 'cancelled' | 'interrupted' } | { kind: 'failed'; error: string }
export type QueuedTranscriptionTarget = { id: string; expected: AutomaticTranscriptionOptions | null; wasCancelled: boolean }
export type QueuedTranscriptionResult = { updated: number; unchanged: number; readyNow: number; skipped: { id: string; title: string; reason: string }[] }
type TranscriptionOutput = { format: TranscriptionFormat; includeTranscript?: boolean; language: TranscriptionLanguage }
export type BatchTranscriptionOutput = TranscriptionOutput & {
  video?: 'soft' | 'softMp4' | 'hard'
  translateToChinese?: boolean
  bilingual?: boolean
  audioStream?: number
}
export type BatchMediaSource = { name: string } & ({ taskId: string } | { localId: string })
export type BatchMediaDiscovery = { files: (BatchMediaSource & { title?: string })[]; warnings: string[]; limit: number }
export type HistorySubtitle = { taskId: string; name: string }
export type HistorySubtitleDiscovery = {
  files: (HistorySubtitle & { title?: string })[]
  warnings: string[]
  limit: number
}
export type BatchTagPosition = { number: number; track?: number }
export type BatchTagReceipt = {
  directory: string | null
  results: { position: number; output: string | null; error: string | null }[]
  cancelled: boolean
}
export type BatchTranscriptionProgress = BatchFileProgress & {
  source?: BatchMediaSource
  stage: 'inspect' | 'extract' | 'extractSubtitle' | 'recognize' | 'translate' | 'renderCaptions' | 'save'
  percent?: number
}
export type BatchTranscriptionReceipt = {
  directory: string | null
  results: (BatchMediaSource & { output: string | null; transcript?: string; outputIndex?: number; transcriptIndex?: number; error: string | null })[]
  cancelled: boolean
}
export type ManualTranscriptionJob = {
  id: string
  kind: 'transcription' | 'translation' | 'savedSubtitleVideo'
  phase: 'running' | 'interrupted' | 'stopped' | 'finished' | 'failed'
  versionsInHistory: boolean
  canKeepOriginalLanguage?: boolean
  sources: (BatchMediaSource & { files: string[]; error: string | null })[]
  error: string | null
}
export type BatchAudioOptions = { format: AudioFormat | 'editingWav'; bitrate: number; audioQuality?: number; tracks: 'default' | 'all'; loudness?: LoudnessTarget }
export type BatchSubtitleOptions = { format: EmbeddedSubtitleFormat; tracks: 'default' | 'all'; languages?: string[] }
export type BatchTrackReceipt = {
  directory: string | null
  results: (BatchMediaSource & { files: string[]; skipped?: number; error: string | null })[]
  cancelled: boolean
}
export type TrackExportOptions = { kind: 'subtitle'; format: EmbeddedSubtitleFormat } |
  { kind: 'audio'; format: AudioFormat | 'editingWav'; bitrate: number; audioQuality?: number; loudness?: LoudnessTarget } |
  ({ kind: 'transcription' } & TranscriptionOutput)
export type TrackExportReceipt = { directory: string; files: string[] }
export type SubtitleAttachContainer = 'mkv' | 'mp4'
export type SubtitleAttachmentFile = { id: string; name: string }
export type SubtitleAttachmentOptions = {
  container: SubtitleAttachContainer
  keepSubtitles: boolean
  defaultTrack: number | null
  files: { id: string; language: string; title: string; offsetMillis?: number }[]
}
export type BatchMergeRequest = { mode: HistoryMergeMode; title?: string }
export type EnqueuePreferences = { destinationOverride?: string; scheduledAt?: number; batchMerge?: BatchMergeRequest;
  batchFailureLimit?: number; batchSuccessLimit?: number; batchStopOnArchive?: boolean; batchStopOnFiltered?: boolean }
export type Aria2InstallPackage = { version: string; bytes: number; url: string }
export type Aria2InstallProgress = { phase: 'downloading'; downloaded: number } | { phase: 'checking' }
export type Tools = {
  ytDlp: boolean; ffmpeg: boolean; ffprobe: boolean; deno: boolean
  aria2Available?: boolean; aria2Path?: string | null
  aria2Source?: 'bundled' | 'downloaded' | 'system' | 'custom' | null
  aria2Package?: Aria2InstallPackage | null
}
export type TaskAction = 'pause' | 'resume' | 'retry' | 'retry_archived' | 'retry_limited' | 'retry_network_now' | 'retry_site_once' |
  'restart_from_start' | 'remove' | 'finish_recording' | 'prioritize' | 'start_now'
export type QueueSelectionAction = { kind: 'prioritize' | 'pause' | 'resume' | 'retry' | 'retryNetwork' | 'retrySiteOnce' | 'restartFromStart' | 'clearSchedule' } |
  { kind: 'schedule'; scheduledAt: number }
export type QueueSelectionResult = { applied: number; skipped: number }
export type WebsiteRetryTask = { id: string; title: string }
export type PendingMovePlan = { destination: string; token: string; rows: {
  id: string; title: string; oldDestination: string; status: 'waiting' | 'paused' | 'failed'; mode: 'current' | 'fresh' | 'copy' | 'restart';
  files: number; bytes: number; publishPending: boolean
}[] }
export type PendingMoveProgress = { current: string; completedTasks: number; totalTasks: number; copiedBytes: number; totalBytes: number }
export type PendingMoveReceipt = { moved: number; copiedFiles: number; restarted: number; retriedFailed: number; sourceFoldersKept: number }
export type PendingPresetPlan = { token: string; rows: {
  id: string; title: string; destination: string | null; current: DownloadOptions | null
  status: Task['status'] | null; scheduledAt: number | null
  kind: 'change' | 'restart' | 'current' | 'skipped'; reason: string | null
}[] }
export type PendingPresetResult = { changed: number; restarted: number; keptStaging: number }
export type ArchiveInfo = { count: number; skipping: boolean }
export type LibraryMediaKind = 'video' | 'audio'
export type LibraryTaskMatch = { status: 'saved' | 'queued'; taskId: string }
export type LibraryMatch = { key: string } & (LibraryTaskMatch | { status: 'archived' })
export type ArchiveImport = { added: number; invalid: number; info: ArchiveInfo }
export type SubscriptionSubtitleSelection =
  | { kind: 'automatic' | 'allManual' | 'existingTracks' }
  | { kind: 'priority'; preference: SubtitlePreference }
export type SubscriptionSubtitleSettings = {
  saveSidecars: boolean
  embed: boolean
  format: SubtitleFormat
  selection: SubscriptionSubtitleSelection
}
export type SubscriptionSubtitleView = {
  settings: SubscriptionSubtitleSettings
  canToggleSidecars: boolean
  embeddableFormats: SubtitleFormat[]
}
export type SubscriptionDestination = { kind: 'default' | 'bySubscription' } | { kind: 'custom'; path: string }
export type Subscription = {
  id: string
  name: string
  url: string
  intervalMinutes: number
  mode: DownloadOptions['mode']
  destination?: SubscriptionDestination
  destinationPath?: string
  enabled: boolean
  initialized: boolean
  checking: boolean
  rateLimitedUntil?: number
  lastCheckedAt: number | null
  lastAdded: number
  lastReused?: number
  lastScanned?: number
  waitingLiveCount?: number
  lastScanEnd?: SubscriptionScanEnd
  lastFiltered?: number
  lastBelowEngagement?: number
  rules?: SubscriptionRules
  audioPreference?: AudioPreference
  supportsAudioPreference?: boolean
  subtitleSettings?: SubscriptionSubtitleView
  error: string | null
}
export type SubscriptionScanEnd =
  | { reason: 'knownStreak'; count: number }
  | { reason: 'scanLimit' | 'sourceEnd' | 'incomplete' }

export type SubscriptionRules = import('./MediaMetadataFields').MediaMetadataRules & {
  scanLimit: number
  stopAfterKnown?: number | null
  includeTitles: string
  excludeTitles: string
  descriptionContains?: string
  descriptionExcludes?: string
  minDuration: number | null
  maxDuration: number | null
  orientation?: VideoOrientation
  publishedAfter: string | null
  minSourceResolution?: number
  sourceSubtitleFilter?: import('./source-subtitle-filter').SourceSubtitleFilter
  publishedBefore: string | null
  recentDays?: number
  includeUnknown: boolean
  livePolicy?: 'onAir' | 'replay' | 'exclude'
}
export type NewSubscription = {
  name: string; url: string; intervalMinutes: number; downloadExisting: boolean; options: DownloadOptions; rules?: SubscriptionRules;
  destination?: SubscriptionDestination
}
export type SubscriptionPreviewRequest = { kind: 'draft'; input: NewSubscription } |
  { kind: 'saved'; id: string; forceFull?: boolean; changes?: { rules: SubscriptionRules; recheckExisting: boolean } }
export type SubscriptionPreviewAction = 'download' | 'reuse' | 'known' | 'baseline' | 'waitLive' |
  'waitPublication' | 'waitEngagement' | 'skipLive' | 'skipRules'
export type SubscriptionPreviewRow = Pick<MediaItem, 'title' | 'author' | 'duration' | 'publishedOn' | 'viewCount' | 'likeCount' | 'commentCount' | 'orientation'> &
  { action: SubscriptionPreviewAction; reason?: string; sourceShortEdge?: number }
export type SubscriptionPreview = {
  name: string; scanned: number; end: SubscriptionScanEnd; baseline: boolean
  rows: SubscriptionPreviewRow[]; warnings: string[]
}
export type SubscriptionRun = {
  id: number
  checkedAt: number
  status: 'complete' | 'partial' | 'failed' | 'rateLimited'
  scanned: number
  added: number
  reused: number
  filtered: number
  belowEngagement: number
  waitingLive: number
  end: SubscriptionScanEnd | null
  message: string | null
  rateLimitedUntil: number | null
  batchId: string | null
  rowCount: number
}
export type SubscriptionFile = {
  fileName: string
  token: string
  remaining: number
  rows: {
    name: string
    url: string
    intervalMinutes: number
    options: DownloadOptions
    rules: SubscriptionRules
    checkedCount: number
    initialized: boolean
    duplicate: boolean
    reason?: string
  }[]
}
export type SubscriptionFileResult = { added: number; skipped: number }
type AppInstaller = { platform: string; version: string; url: string; previewArchive: boolean; bytes: number }
export type AppRelease = { version: string; prerelease: boolean; newer: boolean; changes?: string[]; runningUnderRosetta?: boolean;
  installer?: AppInstaller; newerPreviewArchive?: AppInstaller }

export type ExtensionBrowser = 'chrome' | 'edge' | 'chromium'
export type PreparedBrowserExtension = { folder: string; browsers: ExtensionBrowser[]; version: string; backup?: string }

const deepSeekKeyChanges = new EventTarget()

export const api = {
  snapshot: (revision?: number) => invoke<SnapshotUpdate>('get_snapshot', { revision }),
  getExternalLinks: () => invoke<ExternalLink[]>('get_external_links'),
  storeExternalLinkBatch: (links: { url: string; title?: string }[]) =>
    invoke<InboxImportReceipt>('store_external_link_batch', { links }),
  dismissExternalLinks: (ids: number[], clearRejected = false) => invoke<void>('dismiss_external_links', { ids, clearRejected }),
  importExternalLinks: () => invoke<InboxImportReceipt | null>('import_external_links'),
  exportExternalLinks: (ids: number[]) => invoke<number | null>('export_external_links', { ids }),
  checkWeChatService: (port: number) => invoke<WeChatServiceStatus>('check_wechat_channels_service', { port }),
  testWeChatShare: (url: string, connection: Connection) => invoke<WeChatShareTest>('test_wechat_channels_share', { url, connection }),
  importBatchLinks: () => invoke<BatchImport | WorkbookPreview | null>('import_batch_links'),
  importSourceInfoLinks: () => invoke<SourceInfoImport | null>('import_source_info_links'),
  restoreSavedPlaylist: (url: string, entries: SavedPlaylistEntry[]) =>
    invoke<RestoredPlaylistPage>('restore_saved_playlist', { request: { url, entries } }),
  inspectBatchWorkbook: (request: WorkbookRequest) => invoke<WorkbookPreview>('inspect_batch_workbook', { request }),
  closeBatchWorkbook: (importId: string) => invoke<void>('close_batch_workbook', { importId }),
  importDownloadPresets: () => invoke<PresetImport | null>('import_download_presets'),
  exportDownloadPresets: (presets: PortablePreset[]) =>
    invoke<number | null>('export_download_presets', { presets }),
  analyze: (urls: string[], positions?: number[], inboxIds?: (number | null)[]) =>
    invoke<LinkAnalysis>('analyze_links', { urls, positions, inboxIds }),
  resolveLoginSite: (url: string) => invoke<string>('resolve_login_site', { url }),
  resolveLoginSites: (urls: string[]) => invoke<(string | null)[]>('resolve_login_sites', { urls }),
  websiteRetryTasks: (id: string, kind: WebsiteSetting['kind']) => invoke<WebsiteRetryTask[]>('website_retry_tasks', { id, kind }),
  saveWebsiteSetting: (site: string, setting: WebsiteSetting, retryTaskIds?: string[]) =>
    invoke<QueueSelectionResult>('save_website_setting', { site, setting, retryTaskIds }),
  openSourcePage: (url: string, browser?: ExtensionBrowser) => invoke<void>('open_source_page', { url, browser }),
  checkAppRelease: (allowReinstall = false) => invoke<AppRelease>('check_app_release', { allowReinstall }),
  batchMediaDetails: (items: MediaItem[]) =>
    invoke<MediaDetailsReport>('batch_media_details', { items }),
  hlsSections: (item: MediaItem) => invoke<HlsSection[]>('hls_sections', { item }),
  listSourceCovers: (item: MediaItem) => invoke<SourceCover[]>('list_source_covers', { item }),
  refreshSourceCoverUrls: (item: MediaItem) => invoke<string[]>('refresh_source_cover_urls', { item }),
  previewSourceCover: (source: string, url: string) =>
    invoke<{ kind: 'browser' | 'unavailable' } | { kind: 'image'; data: string }>('preview_source_cover', { source, url }),
  previewSourceSubtitle: (item: MediaItem, track: SubtitleChoice) =>
    invoke<OutputSubtitleReview>('preview_source_subtitle', { item, track }),
  analyzePlaylistPage: (url: string, start: number, end: number) =>
    invoke<{ items: MediaItem[]; warnings: string[]; playlist: PlaylistPageInfo; interrupted: boolean }>(
      'analyze_playlist_page', { url, start, end }),
  analyzePlaylistSelection: (url: string, expression: string, total: number | null) =>
    invoke<PlaylistSelectionResult>('analyze_playlist_selection', { url, expression, total }),
  search: (source: SearchProvider | 'all', query: string, limit: number) =>
    invoke<SearchResult>('search_media', { source, query, limit }),
  readDownloadDraft: () => invoke<string | null>('read_download_draft'),
  storeDownloadDraft: (payload: string | null) => invoke<void>('store_download_draft', { payload }),
  listParkedDownloadDrafts: () => invoke<ParkedDownloadDraft[]>('list_parked_download_drafts'),
  removeParkedDownloadDrafts: (ids: number[]) =>
    invoke<{ removed: number; parked: ParkedDownloadDraft[] }>('remove_parked_download_drafts', { ids }),
  switchDownloadDraft: (target: number | null, current: string | null) =>
    invoke<{ active: string | null; parked: ParkedDownloadDraft[] }>('switch_download_draft', { target, current }),
  enqueue: (items: MediaItem[], options: DownloadOptions, preferences?: EnqueuePreferences & { allowDuplicate?: true }) =>
    invoke<EnqueueResult>('enqueue', { items, options, ...preferences }),
  enqueueAttachmentRecovery: (sourceId: string, item: MediaItem, options: DownloadOptions) =>
    invoke<EnqueueResult>('enqueue_attachment_recovery', { sourceId, item, options }),
  taskAttachmentRecoveryStatus: (id: string) => invoke<AttachmentRecoveryStatus>('task_attachment_recovery_status', { id }),
  previewEnqueue: (items: MediaItem[], options: DownloadOptions, preferences: EnqueuePreferences & { allowDuplicate?: true }) =>
    invoke<EnqueuePreview>('preview_enqueue', { items, options, ...preferences }),
  checkLibraryMatches: (items: MediaItem[], kind: LibraryMediaKind) =>
    invoke<LibraryMatch[]>('check_library_matches', { kind, items: items.map(item => ({
      key: mediaIdentity(item), mediaId: item.mediaId, archiveKeys: item.archiveKeys,
      live: item.liveStatus === 'is_live' || item.liveStatus === 'is_upcoming',
    })) }),
  checkDownloadDestination: (destination: string, requireExisting: boolean) =>
    invoke<DownloadStorage>('check_download_destination', { destination, requireExisting }),
  simulateDownloadPlan: (items: MediaItem[], options: DownloadOptions) =>
    invoke<SimulatedPlan>('simulate_download_plan', { items, options }),
  taskAction: (id: string, action: TaskAction) => action === 'restart_from_start'
    ? invoke<void>('restart_task_from_start', { id }) : invoke<void>('task_action', { id, action }),
  applyQueueSelection: (ids: string[], action: QueueSelectionAction) =>
    invoke<QueueSelectionResult>('apply_queue_selection', { ids, action }),
  previewPendingMove: (ids: string[], destination: string) => invoke<PendingMovePlan>('preview_pending_move', { ids, destination }),
  previewPendingPreset: (ids: string[], options: DownloadOptions) => invoke<PendingPresetPlan>('preview_pending_preset', { ids, options }),
  applyPendingPreset: (ids: string[], options: DownloadOptions, token: string, restart: boolean) =>
    invoke<PendingPresetResult>('apply_pending_preset', { ids, options, token, restart }),
  movePendingTasks: (ids: string[], destination: string, token: string, restartUnavailable: boolean, jobId: string,
    update: (progress: PendingMoveProgress) => void) => invoke<PendingMoveReceipt | null>('move_pending_tasks', {
      request: { ids, destination, token, restartUnavailable }, jobId, onProgress: new Channel(update),
    }),
  taskDiagnostics: (id: string) => invoke<TaskDiagnostics>('task_diagnostics', { id }),
  rescheduleTask: (id: string, scheduledAt: number) => invoke<void>('reschedule_task', { id, scheduledAt }),
  retryFailed: (subscriptionId?: string) => invoke<number>('retry_failed', { subscriptionId }),
  exportBatchResult: (id: string, taskIds?: string[]) => invoke<number | null>('export_batch_result', { id, taskIds }),
  previewGuidedRetries: (ids: string[]) => invoke<GuidedRetryPreview>('preview_guided_retries', { ids }),
  applyGuidedRetries: (requests: GuidedRetryRequest[]) => invoke<GuidedRetryResult>('apply_guided_retries', { requests }),
  retryWithOptions: (id: string, item: MediaItem, options: DownloadOptions, preferences?: EnqueuePreferences, useDefaultDestination = false, replaceSource?: true) =>
    invoke<string>('retry_with_options', { id, item, options, useDefaultDestination, replaceSource, ...preferences }),
  setPaused: (paused: boolean) => invoke<void>('set_queue_paused', { paused }),
  setPreventIdleSleep: (enabled: boolean) => invoke<void>('set_prevent_idle_sleep', { enabled }),
  setTaskNotifications: (enabled: boolean) => invoke<void>('set_task_notifications', { enabled }),
  testTaskNotification: () => invoke<void>('test_task_notification'),
  resumeDownloadBatch: (id: string) => invoke<void>('resume_download_batch', { id }),
  saveSettings: (settings: Settings) => invoke<void>('save_settings', { settings }),
  transcriptionSetup: () => invoke<TranscriptionSetup>('transcription_setup'),
  applyTranscriptionSettings: (settings: TranscriptionSettingsValue) =>
    invoke<TranscriptionSettingsValue>('apply_transcription_settings', { settings }),
  installTranscriptionModel: (quality: TranscriptionQuality, language: TranscriptionLanguage) =>
    invoke<TranscriptionSettingsValue | null>('install_transcription_model', { quality, language }),
  cancelTranscriptionModel: () => invoke<void>('cancel_transcription_model'),
  revealTask: (id: string) => invoke<'opened' | 'showFiles'>('reveal_task', { id }),
  taskOutputs: (id: string) => invoke<TaskOutputs>('task_outputs', { id }),
  prepareHistoryPlaylist: (ids: string[]) => invoke<HistoryPlaylistPreview>('prepare_history_playlist', { ids }),
  exportHistoryPlaylist: (files: HistoryMergeSource[], relative: boolean, jobId: string) =>
    invoke<HistoryMergeOutput | null>('export_history_playlist', { request: { files, relative, jobId } }),
  prepareHistoryDelivery: (ids: string[], batchId?: string) => invoke<DeliveryPreview>('prepare_history_delivery', { ids, batchId }),
  exportHistoryDelivery: (files: DeliverySelection[], includeLinks: boolean, jobId: string,
    update: (progress: DeliveryProgress) => void, batchId?: string, batchTaskIds?: string[]) => invoke<DeliveryReceipt | null>('export_history_delivery', {
      request: { files, includeLinks, jobId, batchId, batchTaskIds }, onProgress: new Channel(update),
    }),
  verifyHistoryDelivery: (jobId: string, exportedJobId: string | undefined, update: (progress: DeliveryProgress) => void) =>
    invoke<DeliveryVerification | null>('verify_history_delivery', { request: { jobId, exportedJobId }, onProgress: new Channel(update) }),
  previewHistoryRelink: (ids: string[], single: boolean) => invoke<HistoryRelinkPlan | null>('preview_history_relink', { ids, single }),
  confirmHistoryRelink: (token: string, ids: string[]) => invoke<HistoryRelinkReceipt>('confirm_history_relink', { token, ids }),
  revealTaskFile: (id: string, name: string) => invoke<void>('reveal_task_file', { id, name }),
  openTaskCover: (id: string, name: string) => invoke<void>('open_task_cover', { id, name }),
  reviewTaskOutput: (id: string, name: string) => invoke<OutputReview>('review_task_output', { id, name }),
  previewEmbeddedSource: (id: string, name: string) => invoke<OutputSourceReview>('preview_embedded_source', { id, name }),
  exportEmbeddedSource: (id: string, name: string) => invoke<boolean>('export_embedded_source', { id, name }),
  previewEmbeddedSubtitle: (id: string, name: string, track: number) =>
    invoke<OutputSubtitleReview & { selection: PreviewedSubtitleTrack }>('preview_embedded_subtitle', { id, name, track }),
  readSavedComments: (id: string, name: string, filter: SavedCommentFilter, page: number) =>
    invoke<SavedCommentPage>('read_saved_comments', { id, name, filter, page }),
  exportSavedComments: (id: string, name: string, filter: SavedCommentFilter) =>
    invoke<number | null>('export_saved_comments', { id, name, filter }),
  readReplayChat: (id: string, name: string, filter: ReplayChatFilter, cursor: ReplayChatCursor | null) =>
    invoke<ReplayChatPage>('read_replay_chat', { id, name, filter, cursor }),
  exportReplayChat: (id: string, name: string, filter: ReplayChatFilter) =>
    invoke<number | null>('export_replay_chat', { id, name, filter }),
  exportChapterTimeline: (chapters: Chapter[], duration: number | null, name: string, source: ChapterTimelineSource, format: ChapterExportFormat) =>
    invoke<boolean>('export_chapter_timeline', { chapters, duration, name, source, format }),
  openTaskMedia: (id: string, name: string, original = false) => invoke<TaskPlayback>('open_task_media', { id, name, original }),
  playCompletedTask: (id: string) => invoke<TaskPlayback>('play_completed_task', { id }),
  mergeHistory: (files: HistoryMergeSource[], mode: HistoryMergeMode, jobId: string) =>
    invoke<HistoryMergeOutput | null>('merge_history', { files, mode, jobId }),
  convertHistoryVideo: (id: string, name: string, format: HistoryVideoFormat, jobId: string, forPlayback = false) =>
    invoke<HistoryMergeOutput | null>('convert_history_video', { request: { id, name, format, jobId, forPlayback } }),
  exportHistoryTags: (id: string, name: string, tags: MediaTags, jobId: string) =>
    invoke<HistoryMergeOutput | null>('export_history_tags', { request: { id, name, tags, jobId } }),
  prepareHistoryVideoBatch: (ids: string[]) => invoke<BatchVideoDiscovery>('prepare_history_video_batch', { ids }),
  convertHistoryVideoBatch: (sources: HistoryMergeSource[], format: HistoryVideoFormat, jobId: string, update: (progress: BatchFileProgress) => void) =>
    invoke<BatchVideoReceipt | null>('convert_history_video_batch', { request: { sources, format, jobId }, onProgress: new Channel(update) }),
  openHistoryVideo: (jobId: string, index?: number) => invoke<void>('open_history_video', { jobId, index }),
  cancelHistoryOperation: (jobId: string) => invoke<void>('cancel_history_operation', { jobId }),
  revealHistoryVideo: (jobId: string, index?: number) => invoke<void>('reveal_history_video', { jobId, index }),
  exportHistoryClips: (id: string, name: string, ranges: ClipRange[], format: HistoryVideoFormat, subtitles: boolean,
    jobId: string, update: (progress: BatchFileProgress) => void, subtitle?: ClipSubtitleSelection) =>
    invoke<HistoryClipsReceipt | null>('export_history_clips', { request: { id, name, ranges, format, subtitles, jobId, ...subtitle }, onProgress: new Channel(update) }),
  exportHistoryAudioClips: (id: string, name: string, ranges: ClipRange[], audio: HistoryAudioClipOptions,
    jobId: string, update: (progress: BatchFileProgress) => void, subtitle?: ClipSubtitleSelection) =>
    invoke<HistoryClipsReceipt | null>('export_history_clips', { request: { id, name, ranges, audio, jobId, ...subtitle }, onProgress: new Channel(update) }),
  previewHistoryFrame: (id: string, name: string, track: number, time: number, jobId: string) =>
    invoke<ArrayBuffer>('preview_history_frame', { request: { id, name, track, time, jobId } }),
  exportHistoryFrames: (id: string, name: string, times: number[], options: HistoryFrameOptions, jobId: string,
    update: (progress: BatchFileProgress) => void) => invoke<HistoryFramesReceipt | null>('export_history_frames', {
    request: { id, name, times, options, jobId }, onProgress: new Channel(update),
  }),
  openHistoryFrame: (jobId: string, index: number) => invoke<void>('open_history_frame', { jobId, index }),
  exportHistoryTracks: (id: string, name: string, indices: number[], options: TrackExportOptions, jobId: string) =>
    invoke<TrackExportReceipt | null>('export_history_tracks', { request: { id, name, indices, ...options, jobId } }),
  prepareHistoryMedia: (ids: string[]) => invoke<BatchMediaDiscovery>('prepare_history_transcription', { ids }),
  pickTranscriptionMedia: () => invoke<BatchMediaDiscovery | null>('pick_transcription_media'),
  transcriptionAudioTracks: (source: BatchMediaSource) => invoke<OutputTrack[]>('transcription_audio_tracks', { source }),
  pickTrackBatchMedia: () => invoke<BatchMediaDiscovery | null>('pick_audio_batch_media'),
  prepareBatchMediaTags: (ids: string[]) => invoke<BatchMediaDiscovery>('prepare_batch_media_tags', { ids }),
  pickBatchTagMedia: () => invoke<BatchMediaDiscovery | null>('pick_batch_tag_media'),
  exportBatchMediaTags: (sources: BatchMediaSource[], positions: BatchTagPosition[], tags: MediaTags, jobId: string,
    resumeJobId: string | undefined, update: (progress: BatchFileProgress) => void) =>
    invoke<BatchTagReceipt | null>('export_batch_media_tags', {
      request: { sources, positions, tags, jobId, resumeJobId }, onProgress: new Channel(update),
    }),
  exportAudioBatch: (sources: BatchMediaSource[], options: BatchAudioOptions,
    jobId: string, update: (progress: BatchFileProgress) => void) =>
    invoke<BatchTrackReceipt | null>('export_audio_batch', {
      request: { sources, ...options, jobId }, onProgress: new Channel(update),
    }),
  exportSubtitleBatch: (sources: BatchMediaSource[], options: BatchSubtitleOptions,
    jobId: string, update: (progress: BatchFileProgress) => void) =>
    invoke<BatchTrackReceipt | null>('export_track_batch', {
      request: { sources, kind: 'subtitle', ...options, jobId }, onProgress: new Channel(update),
    }),
  deepSeekTranslationStatus: () => invoke<boolean>('deepseek_translation_status'),
  onDeepSeekKeyChange: (listener: (configured: boolean) => void) => {
    const handle = (event: Event) => listener((event as CustomEvent<boolean>).detail)
    deepSeekKeyChanges.addEventListener('change', handle)
    return () => deepSeekKeyChanges.removeEventListener('change', handle)
  },
  checkDeepSeekTranslationConnection: () => invoke<void>('check_deepseek_translation_connection'),
  cancelAutomaticTranscription: (id: string) => invoke<void>('cancel_automatic_transcription', { id }),
  setQueuedTranscription: (targets: QueuedTranscriptionTarget[], options: AutomaticTranscriptionOptions | null) =>
    invoke<QueuedTranscriptionResult>('set_queued_transcription', { targets, options }),
  resumeAutomaticTranscription: (id: string, originalLanguage = false) =>
    invoke<void>('resume_automatic_transcription', { id, originalLanguage }),
  saveDeepSeekTranslationKey: async (apiKey: string | null) => {
    const configured = await invoke<boolean>('save_deepseek_translation_key', { apiKey })
    deepSeekKeyChanges.dispatchEvent(new CustomEvent('change', { detail: configured }))
    return configured
  },
  prepareHistorySubtitles: (ids: string[], bilingual: boolean) => invoke<HistorySubtitleDiscovery>('prepare_history_subtitles', { ids, bilingual }),
  translateHistorySubtitles: (sources: HistorySubtitle[], skipExisting: boolean, bilingual: boolean, embeddedTrack: number | undefined,
    jobId: string, update: (progress: BatchTranscriptionProgress) => void) =>
    invoke<BatchTranscriptionReceipt>('translate_history_subtitles', { sources, skipExisting, bilingual, embeddedTrack, jobId, onProgress: new Channel(update) }),
  transcribeHistoryBatch: (sources: BatchMediaSource[], output: BatchTranscriptionOutput,
    jobId: string, update: (progress: BatchTranscriptionProgress) => void) =>
    invoke<BatchTranscriptionReceipt | null>('transcribe_history_batch', {
      request: { sources, ...output, jobId, saveNextToSource: true }, onProgress: new Channel(update),
    }),
  listManualTranscriptionJobs: () => invoke<ManualTranscriptionJob[]>('list_manual_transcription_jobs'),
  resumeManualTranscriptionJob: (jobId: string, update: (progress: BatchTranscriptionProgress) => void, originalLanguage = false) =>
    invoke<BatchTranscriptionReceipt>('resume_manual_transcription_job', { jobId, originalLanguage, onProgress: new Channel(update) }),
  revealManualTranscriptionFile: (jobId: string, sourceIndex: number, fileIndex: number) =>
    invoke<void>('reveal_manual_transcription_file', { jobId, sourceIndex, fileIndex }),
  replaceLocalManualTranscriptionSource: (jobId: string, localId: string) =>
    invoke<boolean>('replace_local_manual_transcription_source', { jobId, localId }),
  removeManualTranscriptionJob: (jobId: string) => invoke<void>('remove_manual_transcription_job', { jobId }),
  revealHistoryTrackExport: (jobId: string) => invoke<void>('reveal_history_track_export', { jobId }),
  pickHistorySubtitleFiles: (id: string, name: string) =>
    invoke<SubtitleAttachmentFile[]>('pick_history_subtitle_files', { id, name }),
  attachHistorySubtitles: (id: string, name: string, options: SubtitleAttachmentOptions, jobId: string) =>
    invoke<HistoryMergeOutput | null>('attach_history_subtitles', { request: { id, name, ...options, jobId } }),
  saveTranscriptionSubtitleVideo: (source: HistorySubtitle, subtitle: string, video: NonNullable<BatchTranscriptionOutput['video']>,
    jobId: string, update: (progress: BatchTranscriptionProgress) => void) =>
    invoke<BatchTranscriptionReceipt>('save_transcription_subtitle_video', {
      request: { id: source.taskId, original: source.name, subtitle, video, jobId }, onProgress: new Channel(update),
    }),
  exportHistory: (format: HistoryExportFormat, taskIds?: string[]) =>
    invoke<number | null>('export_history', { format, taskIds }),
  exportTaskFile: (taskIds: string[]) => invoke<number | null>('export_task_file', { taskIds }),
  exportDownloadPlan: (items: MediaItem[], options: DownloadOptions, preferences: EnqueuePreferences, format: PlanExportFormat) => {
    const portablePreferences = { ...preferences }
    delete portablePreferences.destinationOverride
    return invoke<number | null>('export_download_plan', { request: { items, options, preferences: portablePreferences, format } })
  },
  exportDownloadPlanReview: (rows: PlanReviewRow[], includesMedia: boolean) =>
    invoke<number | null>('export_download_plan_review', { request: { rows, includesMedia } }),
  exportPlaylistCatalog: ({ title, sourceUrl, author, description, total }: PlaylistPageInfo, items: MediaItem[],
    format: PlanExportFormat, includeLinks: boolean) =>
    invoke<number | null>('export_playlist_catalog', {
      request: { title, sourceUrl, author, description, total, items, format, includeLinks },
    }),
  importTaskFile: () => invoke<TaskFile | null>('import_task_file'),
  previewTaskFile: (tasks: PortableTask[]) => invoke<TaskFilePreview>('preview_task_file', { tasks }),
  addTaskFile: (tasks: PortableTask[]) => invoke<TaskFileResult>('add_task_file', { tasks }),
  archiveInfo: () => invoke<ArchiveInfo>('download_archive_info'),
  setArchiveSkipping: (enabled: boolean) => invoke<ArchiveInfo>('set_archive_skipping', { enabled }),
  importArchive: () => invoke<ArchiveImport | null>('import_download_archive'),
  exportArchive: () => invoke<number | null>('export_download_archive'),
  openFolder: () => invoke<void>('open_download_folder'),
  exportBrowserExtension: () => invoke<boolean>('export_browser_extension'),
  prepareBrowserExtension: (openFolder = false) =>
    invoke<PreparedBrowserExtension>('prepare_browser_extension', { openFolder }),
  updateBrowserExtension: () => invoke<PreparedBrowserExtension | null>('update_browser_extension'),
  openBrowserExtensionGuide: (browser: ExtensionBrowser) => invoke<void>('open_browser_extension_guide', { browser }),
  tools: () => invoke<Tools>('get_tools'),
  setAria2Path: (path: string | null) => invoke<Tools>('set_aria2_path', { path }),
  installAria2: (update: (progress: Aria2InstallProgress) => void) =>
    invoke<Tools>('install_aria2', { onProgress: new Channel(update) }),
  engineReference: () => invoke<string>('engine_reference'),
  engineCacheUsage: () => invoke<{ files: number; bytes: number }>('engine_cache_usage'),
  clearEngineCache: () => invoke<{ files: number; bytes: number }>('clear_engine_cache'),
  videoPasswordStatus: (url: string) => invoke<'none' | 'session' | 'remembered'>('video_password_status', { url }),
  setVideoPassword: (url: string, password: string | null, remember: boolean) =>
    invoke<'none' | 'session' | 'remembered'>('set_video_password', { url, password, remember }),
  engineExtractorCatalog: () => invoke<EngineExtractorCatalog>('engine_extractor_catalog'),
  matchEngineExtractor: (url: string) => invoke<EngineExtractorMatch>('match_engine_extractor', { url }),
  subscriptions: () => invoke<Subscription[]>('list_subscriptions'),
  exportSubscriptionFile: (ids: string[], includeChecked: boolean) =>
    invoke<number | null>('export_subscription_file', { ids, includeChecked }),
  importSubscriptionFile: () => invoke<SubscriptionFile | null>('import_subscription_file'),
  addSubscriptionFile: (token: string, positions: number[]) =>
    invoke<SubscriptionFileResult>('add_subscription_file', { token, positions }),
  addSubscription: (input: NewSubscription) => invoke<void>('add_subscription', { input }),
  subscriptionAction: (id: string, action: 'enable' | 'disable' | 'remove') => invoke<void>('subscription_action', { id, action }),
  updateSubscriptionRules: (id: string, rules: SubscriptionRules, recheckExisting: boolean) =>
    invoke<void>('update_subscription_rules', { id, rules, recheckExisting }),
  updateSubscriptionAudioPreference: (id: string, audioPreference?: AudioPreference) =>
    invoke<void>('update_subscription_audio_preference', { id, audioPreference }),
  updateSubscriptionSubtitles: (id: string, settings: SubscriptionSubtitleSettings) =>
    invoke<void>('update_subscription_subtitles', { id, settings }),
  updateSubscriptionDestination: (id: string, destination: SubscriptionDestination) =>
    invoke<void>('update_subscription_destination', { id, destination }),
  openSubscriptionFolder: (id: string) => invoke<void>('open_subscription_folder', { id }),
  previewSubscription: (request: SubscriptionPreviewRequest) => invoke<SubscriptionPreview>('preview_subscription', { request }),
  subscriptionRuns: (id: string) => invoke<SubscriptionRun[]>('list_subscription_runs', { id }),
  subscriptionRunRows: (id: string, runId: number) => invoke<SubscriptionPreviewRow[]>('read_subscription_run', { id, runId }),
  checkSubscription: (id: string, forceFull = false) =>
    invoke<void>('check_subscription', { id, forceFull }),
}

export function message(error: unknown) {
  if (typeof error === 'string') return error
  if (error && typeof error === 'object' && 'message' in error && typeof error.message === 'string') return error.message
  return '操作失败，请重试。'
}

export function rateLimitedUntil(error: unknown) {
  if (!error || typeof error !== 'object' || !('rateLimitedUntil' in error)) return undefined
  const until = error.rateLimitedUntil
  return typeof until === 'number' && Number.isSafeInteger(until) && until > 0 && until <= 8_640_000_000_000
    ? until : undefined
}

export function safeWebUrl(value: string | null) {
  if (!value) return null
  try {
    const url = new URL(value)
    if (url.protocol !== 'https:' && url.protocol !== 'http:') return null
    if (url.username || url.password) return null
    return url.href
  } catch {
    return null
  }
}
