import { lazy, Suspense, useCallback, useEffect, useEffectEvent, useMemo, useRef, useState } from 'react'
import type { DragEvent, FormEvent } from 'react'
import { isTauri } from '@tauri-apps/api/core'
import { api, batchLinkLimit, inboxLinkLimit, mediaIdentity, message, rateLimitedUntil, safeWebUrl } from './api'
import { FailureDiagnostics } from './FailureDiagnostics'
import { RestartDownloadDialog } from './RestartDownloadDialog'
import type { Aria2InstallProgress, GuidedRetryRequest, InboxImportReceipt } from './api'
import type { BatchImport, DownloadOptions, EnqueuePreferences, EnqueueResult, ExternalLink, LinkAnalysis, LinkFailure, MediaItem, PlaylistPageInfo, QueueSelectionAction, Settings as SettingsValue, Snapshot, SourceInfoImport, SubscriptionOrigin, Task, TaskAction, TaskFileResult, TaskProgress, Tools, WorkbookPreview } from './api'
import { AnalysisFailures } from './AnalysisFailures'
import { VideoPasswordDialog } from './VideoPasswordDialog'
import { WebsiteRecoveryDialog, type WebsiteRetryLink } from './WebsiteRecoveryDialog'
import type { WebsiteSetting } from './connection'
import { ReplacementSourceDialog } from './ReplacementSourceDialog'
import { replacementSettings } from './retry-suggestion'
import { BatchWorkbookPicker } from './BatchWorkbookPicker'
import { BackgroundTranscriptionProvider, TranscriptionStatus } from './BackgroundTranscription'
import {
  insertRecovered, linksInText, mergePlaylistMembers, mergePlaylistPage, nextLinkRetryAt, playlistPageSize,
  recordInputPositions, scheduleWebsiteLinkRetries, websiteFailureKind, websiteFailureUrl, type PlaylistLoading,
} from './link-analysis'
import { mergeLinkTimes } from './clips'
import { Inspector } from './Inspector'
import { inboxDraftTargets, useDownloadDraft } from './download-draft'
import type { DownloadDraftEditor, SavedDraft } from './download-draft'
import { displaySchedule } from './SchedulePicker'
import { PlaylistPages, type PlaylistRangeSelection } from './PlaylistPages'
import { PlaylistCatalog, type PlaylistCatalogSnapshot } from './PlaylistCatalog'
import { activeSiteLimit, History, LibraryTaskDialog, Queue, TaskCard } from './Queue'
import type { Filter } from './Queue'
import { RetryTime, useRetryClock } from './RetryTime'
import { Settings } from './Settings'
import { SourceInfoPicker, type SavedPlaylistRun } from './SourceInfoPicker'
import { SourceSearch } from './SourceSearch'
import { accountListItemKeys, isAccountList } from './account-lists'
import { TaskFiles } from './TaskFiles'
import { TaskOutputs } from './TaskOutputs'
import { TaskPages } from './TaskPages'
import { ParkedDraftDialog } from './ParkedDraftDialog'
import { TranscriptionPage } from './TranscriptionPage'
import { belongsToSubscription, canMoveTask, canRestartTask } from './task-origin'
import type { SubscriptionTaskView } from './task-origin'
import { defaultOptions, readAvailablePresets, readDefaultPresetId, storeDefaultPresetId } from './Presets'
import type { DownloadPreset } from './Presets'
import { presetForNewLinks, readWebsitePresets, recommendedPreset, storeWebsitePresets, websitePresetLabels } from './website-presets'
import type { CaptionVersionsView, TranscriptionSettingsValue } from './transcription'
import { ActionMenu, formatSpeed, Icon, Modal } from './ui'

const ExternalLinkDialog = lazy(() => import('./ExternalLinkDialog'))
const ExtractorCatalogDialog = lazy(() => import('./ExtractorCatalogDialog'))
const BatchResults = lazy(() => import('./BatchResults'))
const PendingMoveDialog = lazy(() => import('./PendingMoveDialog'))
const Subscriptions = lazy(() => import('./Subscriptions').then(module => ({ default: module.Subscriptions })))

const navigation = [
  { view: 'queue', label: '下载队列', icon: 'list' },
  { view: 'history', label: '历史记录', icon: 'history' },
  { view: 'transcription', label: '语音转写', icon: 'audio' },
  { view: 'subscriptions', label: '来源订阅', icon: 'link' },
  { view: 'settings', label: '设置', icon: 'settings' },
] as const
type View = typeof navigation[number]['view']
const settingFocusTargets = {
  login: 'website-login', extension: 'export-browser-extension', wechat: 'wechat-share-link',
  engine: 'engine-maintenance-title', installer: 'app-installer-repair',
} as const
type WebsiteRecovery = { url: string; label: string; field: WebsiteSetting['kind'] } &
  ({ target: 'task'; id: string } | { target: 'link'; position: number; revision: number; candidates: WebsiteRetryLink[] })
const playlistIdentity = (playlist: PlaylistPageInfo) => playlist.sourceUrl

function updateTaskProgress(tasks: Task[], progress?: TaskProgress[]) {
  if (!progress?.length) return tasks
  const byId = new Map(progress.map(update => [update.id, update]))
  let changed = false
  const next = tasks.map(task => {
    const update = byId.get(task.id)
    const stage = update?.automaticTranscriptionProgress
    const previousStage = task.automaticTranscriptionProgress
    const step = update?.downloadStep
    const previousStep = task.downloadStep
    if (!update || (update.status === task.status && update.progress === task.progress && update.speed === task.speed &&
      update.eta === task.eta && update.recordingSeconds === task.recordingSeconds &&
      (update.nextLiveCheckAt ?? null) === (task.nextLiveCheckAt ?? null) &&
      step?.kind === previousStep?.kind && step?.track?.index === previousStep?.track?.index &&
      step?.track?.total === previousStep?.track?.total &&
      stage?.stage === previousStage?.stage && stage?.percent === previousStage?.percent && stage?.finished === previousStage?.finished &&
      stage?.total === previousStage?.total && stage?.current === previousStage?.current)) return task
    changed = true
    return { ...task, ...update }
  })
  return changed ? next : tasks
}

function hasLinkText(transfer: DataTransfer) {
  return Array.from(transfer.types).some(type => type === 'text/plain' || type === 'text/uri-list')
}

export function App() {
  const [snapshot, setSnapshot] = useState<Snapshot | null>(null)
  const [snapshotError, setSnapshotError] = useState('')
  const [tools, setTools] = useState<Tools | null>(null)
  const [toolsError, setToolsError] = useState('')
  const [checkingTools, setCheckingTools] = useState(false)
  const [aria2Progress, setAria2Progress] = useState<Aria2InstallProgress>()
  const [aria2InstallError, setAria2InstallError] = useState('')
  const installingAria2 = useRef(false)
  const [view, setActiveView] = useState<View>('queue')
  const navigationRevision = useRef(0)
  const setView = useCallback((next: View) => {
    navigationRevision.current++
    setActiveView(next)
  }, [])
  const [filter, setFilter] = useState<Filter>('all')
  const [queueQuery, setQueueQuery] = useState('')
  const [batchScope, setBatchScope] = useState<string>()
  const [libraryTaskId, setLibraryTaskId] = useState<string>()
  const [transcriptionOutput, setTranscriptionOutput] = useState<{ id: string; captionView?: CaptionVersionsView }>()
  const [batchResultsOpen, setBatchResultsOpen] = useState(false)
  const [subscriptionScope, setSubscriptionScope] = useState<SubscriptionOrigin>()
  const [historyQuery, setHistoryQuery] = useState('')
  const [link, setLink] = useState('')
  const [linkError, setLinkError] = useState('')
  const [warnings, setWarnings] = useState<string[]>([])
  const [analysisInputs, setAnalysisInputs] = useState<string[]>([])
  const [failures, setFailures] = useState<LinkFailure[]>([])
  const [retryingLinks, setRetryingLinks] = useState<number[]>([])
  const [items, setItems] = useState<MediaItem[]>([])
  const [optionsCollapsed, setOptionsCollapsed] = useState(false)
  const [playlists, setPlaylists] = useState<PlaylistPageInfo[]>([])
  const [playlistCatalog, setPlaylistCatalog] = useState<PlaylistCatalogSnapshot | null>(null)
  const [loadingPlaylist, setLoadingPlaylist] = useState<PlaylistLoading | null>(null)
  const [subscriptionSource, setSubscriptionSource] = useState<PlaylistPageInfo>()
  const activePlaylistLoad = useRef<{ revision: number; stop: AbortController } | null>(null)
  const [preparedRevision, setPreparedRevision] = useState(0)
  const [restoredDraft, setRestoredDraft] = useState<DownloadDraftEditor>()
  const [availablePresets, setAvailablePresets] = useState(readAvailablePresets)
  const [defaultPresetId, setDefaultPresetId] = useState(readDefaultPresetId)
  const defaultPreset = availablePresets.find(preset => preset.id === defaultPresetId)
  const [websitePresets, setWebsitePresets] = useState(readWebsitePresets)
  const chooseStartingPreset = (urls: string[]) => presetForNewLinks(urls, websitePresets, availablePresets, defaultPresetId)
  const [initialPreset, setInitialPreset] = useState<DownloadPreset>()
  const [quickRequested, setQuickRequested] = useState(false)
  const [selectionRequest, setSelectionRequest] = useState<ReadonlySet<string>>()
  const [recoveredUnchecked, setRecoveredUnchecked] = useState<ReadonlySet<string>>()
  const [currentOptions, setCurrentOptions] = useState<DownloadOptions>(defaultOptions)
  const [analyzing, setAnalyzing] = useState(false)
  const [enqueueing, setEnqueueing] = useState(false)
  const [intakeSubmission, setIntakeSubmission] = useState<{ revision: number; scheduled: boolean; taskId?: string; batchId?: string }>()
  const [duplicateReport, setDuplicateReport] = useState<(Pick<EnqueueResult, 'added' | 'skipped'> & {
    repeat?: { options: DownloadOptions; preferences?: EnqueuePreferences }
  }) | null>(null)
  const [duplicateError, setDuplicateError] = useState('')
  const [sourceSearchOpen, setSourceSearchOpen] = useState(false)
  const [batchDraft, setBatchDraft] = useState<BatchDraft | null>(null)
  const [inboxDialog, setInboxDialog] = useState<ExternalLink[] | null>(null)
  const [draftLibraryOpen, setDraftLibraryOpen] = useState(false)
  const [switchingDraft, setSwitchingDraft] = useState(false)
  const [switchDraftError, setSwitchDraftError] = useState('')
  const [openingExternal, setOpeningExternal] = useState(false)
  const [taskError, setTaskError] = useState<Task | null>(null)
  const [passwordPrompt, setPasswordPrompt] = useState<{ url: string; label?: string; retry?: () => void } | null>(null)
  const [restartTask, setRestartTask] = useState<Task | null>(null)
  const [movingTasks, setMovingTasks] = useState<Task[]>()
  const [recoveryTask, setRecoveryTask] = useState<{ task: Task; options: DownloadOptions; note?: string; replacement?: MediaItem } | null>(null)
  const [replacementTask, setReplacementTask] = useState<Task | null>(null)
  const [retryError, setRetryError] = useState('')
  const [websiteRecovery, setWebsiteRecovery] = useState<WebsiteRecovery>()
  const [busy, setBusy] = useState<ReadonlySet<string>>(new Set())
  const [queueBusy, setQueueBusy] = useState(false)
  const [toast, setToast] = useState<{ text: string; error: boolean } | null>(null)
  const [focusLink, setFocusLink] = useState(false)
  const [focusSearch, setFocusSearch] = useState(false)
  const [focusSettings, setFocusSettings] = useState<keyof typeof settingFocusTargets>()
  const [extensionCreatorUrl, setExtensionCreatorUrl] = useState<string>()
  const [extractorCatalog, setExtractorCatalog] = useState<{ url?: string; failure?: LinkFailure }>()
  const [loginSite, setLoginSite] = useState<string>()
  const [wechatSetup, setWeChatSetup] = useState<{ url: string; failure: LinkFailure; revision: number }>()
  const [returnToQueueAfterSettings, setReturnToQueueAfterSettings] = useState(false)
  const [dragging, setDragging] = useState(false)
  const linkRef = useRef<HTMLInputElement>(null)
  const optionsToggleRef = useRef<HTMLButtonElement>(null)
  const searchRef = useRef<HTMLInputElement>(null)
  const mainRef = useRef<HTMLElement>(null)
  const dragDepth = useRef(0)
  const request = useRef(0)
  const snapshotRevision = useRef<number>(undefined)
  const analysisRevision = useRef(0)
  const activeLinkRetry = useRef<number>(undefined)
  const itemOrigins = useRef(new Map<string, number>())
  const playlistOrigins = useRef(new Map<string, number>())
  const retainedBatchDraft = useRef<BatchDraft>({ text: '' })
  const playlistEditor = useRef<{ analyzed: MediaItem[]; items: MediaItem[]; unchecked: string[] }>(undefined)
  const inboxOrigins = useRef<(number | undefined)[]>([])
  const submittedItems = useRef(new Set<string>())
  const toastTimer = useRef<number | undefined>(undefined)
  const desktop = isTauri()
  const { saved: savedDownloadDraft, parked: parkedDrafts, save: saveDownloadDraft, error: draftError,
    cancelScheduledRetries, switchTo: switchDownloadDraft, removeParked: removeParkedDrafts } = useDownloadDraft(desktop)
  const hasSnapshot = snapshot !== null
  const shortcut = /Mac/i.test(navigator.platform) ? '⌘' : 'Ctrl+'

  const persistDownloadDraft = useCallback((editedItems: MediaItem[], editor?: DownloadDraftEditor) => {
    const remaining = editedItems.filter(item => !submittedItems.current.has(mediaIdentity(item)))
    const keys = new Set(remaining.map(mediaIdentity))
    const itemPositions = [...itemOrigins.current].filter(([key]) => keys.has(key))
    const positions = new Set(itemPositions.map(([, position]) => position))
    const pendingPlaylists = playlists.flatMap(playlist => {
      const members = playlist.members?.filter(([, key]) => keys.has(key))
      const position = playlistOrigins.current.get(playlistIdentity(playlist))
      if (playlist.nextStart === null && !members?.length && (position === undefined || !positions.has(position))) return []
      return [{ ...playlist, members }]
    })
    if (!remaining.length && !pendingPlaylists.length && !failures.length) return saveDownloadDraft(null)
    const retainedPlaylists = new Set(pendingPlaylists.map(playlistIdentity))
    return saveDownloadDraft({
      editor: remaining.length || pendingPlaylists.length ? editor : undefined,
      items: remaining, link, urls: analysisInputs, playlists: pendingPlaylists, failures, warnings, itemPositions,
      playlistPositions: [...playlistOrigins.current].filter(([key]) => retainedPlaylists.has(key)),
      inboxIds: inboxOrigins.current.some(id => id !== undefined) ? inboxOrigins.current.map(id => id ?? null) : undefined,
    })
  }, [saveDownloadDraft, link, analysisInputs, playlists, failures, warnings])

  const captureDownloadDraft = useCallback((editor: DownloadDraftEditor, editedItems: MediaItem[]) => {
    playlistEditor.current = { analyzed: items, items: editedItems, unchecked: editor.unchecked }
    void persistDownloadDraft(editedItems, editor)
  }, [items, persistDownloadDraft])

  useEffect(() => {
    if (desktop && !items.length && (!analyzing || retryingLinks.length > 0) && (failures.length || playlists.some(playlist => playlist.nextStart !== null))) {
      void persistDownloadDraft([], restoredDraft)
    }
  }, [desktop, items.length, analyzing, retryingLinks.length, failures.length, playlists, persistDownloadDraft, restoredDraft])

  const finishDownloadDraft = useCallback(() => saveDownloadDraft(null), [saveDownloadDraft])

  const refresh = useCallback(async () => {
    const id = ++request.current
    try {
      const next = await api.snapshot(snapshotRevision.current)
      if (request.current === id) {
        snapshotRevision.current = next.revision
        if ('tasks' in next) setSnapshot(next)
        else setSnapshot(previous => {
          if (!previous) return previous
          const tasks = updateTaskProgress(previous.tasks, next.taskProgress)
          const before = previous.externalLinks
          const after = next.externalLinks
          if (tasks === previous.tasks && before?.count === after?.count && before?.rejected === after?.rejected &&
            before?.storageError === after?.storageError) return previous
          return { ...previous, tasks, externalLinks: after }
        })
        setSnapshotError('')
      }
    } catch (error) {
      if (request.current === id) setSnapshotError(message(error))
    }
  }, [])

  const checkTools = useCallback(async () => {
    setCheckingTools(true)
    try {
      setTools(await api.tools())
      setToolsError('')
    } catch (error) {
      setTools(null)
      setToolsError(message(error))
    } finally {
      setCheckingTools(false)
    }
  }, [])

  useEffect(() => {
    if (!desktop) return
    let stopped = false
    let timer: number | undefined
    const poll = async () => {
      await refresh()
      if (!stopped) timer = window.setTimeout(poll, 800)
    }
    void poll()
    void checkTools()
    return () => {
      stopped = true
      window.clearTimeout(timer)
      request.current++
    }
  }, [desktop, refresh, checkTools])

  useEffect(() => () => window.clearTimeout(toastTimer.current), [])

  useEffect(() => { mainRef.current?.scrollTo({ top: 0 }) }, [view])

  useEffect(() => {
    if (view !== 'subscriptions') setSubscriptionSource(undefined)
  }, [view])

  useEffect(() => {
    if (view !== 'settings') {
      setReturnToQueueAfterSettings(false)
      setLoginSite(undefined)
      setWeChatSetup(undefined)
      setExtensionCreatorUrl(undefined)
    }
  }, [view])

  useEffect(() => {
    if (view === 'settings' && focusSettings && snapshot) {
      const control = document.getElementById(settingFocusTargets[focusSettings])
      if (focusSettings === 'wechat') control?.closest('details')?.setAttribute('open', '')
      control?.focus({ preventScroll: true })
      control?.scrollIntoView({ block: 'center' })
      setFocusSettings(undefined)
    }
  }, [view, focusSettings, snapshot])

  useEffect(() => {
    if (focusLink && view === 'queue') {
      linkRef.current?.focus()
      setFocusLink(false)
    }
  }, [focusLink, view])

  useEffect(() => {
    if (focusSearch && (view === 'queue' || view === 'history')) {
      searchRef.current?.focus()
      searchRef.current?.select()
      setFocusSearch(false)
    }
  }, [focusSearch, view])

  const hasPreparedItems = items.length > 0
  const showDownloadOptions = view === 'queue' && hasPreparedItems && !optionsCollapsed && !recoveryTask
  const intakeLinks = linksInText(link)
  const hasSingleLink = desktop && intakeLinks.length === 1
  const inputPreset = chooseStartingPreset(hasSingleLink ? intakeLinks : [])
  const inputWebsite = inputPreset.website && (websitePresetLabels.get(inputPreset.website) ?? inputPreset.website)
  const parsingCount = retryingLinks.length || analysisInputs.length
  const intakeUrl = safeWebUrl(analysisInputs.length === 1 ? analysisInputs[0] : null)
  const intakeHost = intakeUrl ? new URL(intakeUrl).host.replace(/^www\./i, '') : undefined
  const preparedCount = items.filter(item => !submittedItems.current.has(mediaIdentity(item))).length
  const latestSubmission = intakeSubmission?.revision === analysisRevision.current ? intakeSubmission : undefined
  useEffect(() => {
    if (!showDownloadOptions || quickRequested || enqueueing || restoredDraft) return
    const options = document.getElementById('download-options')
    const active = document.activeElement
    if (options && (active === document.body || active === optionsToggleRef.current || active?.closest('.intake'))) {
      options.focus({ preventScroll: true })
      if (window.matchMedia('(max-width: 730px)').matches) options.scrollIntoView({ block: 'start' })
    }
  }, [showDownloadOptions, preparedRevision, quickRequested, enqueueing, restoredDraft])

  function notify(text: string, error = false) {
    window.clearTimeout(toastTimer.current)
    setToast({ text, error })
    toastTimer.current = window.setTimeout(() => setToast(null), error ? 6500 : 3500)
  }

  const editLink = useCallback((next: string, restoringDraft = false) => {
    if (!restoringDraft) cancelScheduledRetries()
    analysisRevision.current++
    setRecoveryTask(null)
    setRestoredDraft(undefined)
    setLink(next)
    setItems([])
    setSelectionRequest(undefined)
    setPlaylists([])
    setLoadingPlaylist(null)
    setAnalyzing(false)
    setLinkError('')
    setWarnings([])
    setAnalysisInputs([])
    setFailures([])
    setRetryingLinks([])
    setRecoveredUnchecked(undefined)
    itemOrigins.current.clear()
    playlistOrigins.current.clear()
    inboxOrigins.current = []
    submittedItems.current.clear()
  }, [cancelScheduledRetries])

  const openBatch = useCallback((text?: string) => {
    setBatchDraft(text === undefined ? retainedBatchDraft.current : { text })
    if (text === undefined) retainedBatchDraft.current = { text: '' }
  }, [])

  const receiveText = useCallback((text: string) => {
    const urls = linksInText(text)
    if (!urls.length) return false
    setView('queue')
    if (urls.length > 1) {
      openBatch(urls.join('\n'))
    } else {
      editLink(urls[0])
      setFocusLink(true)
    }
    return true
  }, [editLink, openBatch, setView])

  useEffect(() => {
    if (!desktop) return
    function onPaste(event: ClipboardEvent) {
      if (analyzing || enqueueing || document.querySelector('dialog[open]')) return
      const target = event.target instanceof Element ? event.target : null
      if (target !== linkRef.current && target?.closest('input,textarea,[contenteditable="true"]')) return
      const text = event.clipboardData?.getData('text/plain')
      if (text && receiveText(text)) event.preventDefault()
    }
    function onShortcut(event: KeyboardEvent) {
      if (!(event.metaKey || event.ctrlKey) || event.altKey || event.repeat || document.querySelector('dialog[open]')) return
      switch (event.key.toLowerCase()) {
        case 'l':
          if (analyzing || enqueueing) return
          event.preventDefault()
          if (event.shiftKey) openBatch()
          else { setView('queue'); setFocusLink(true) }
          break
        case 'k':
          if (event.shiftKey) return
          event.preventDefault()
          if (view !== 'history') setView('queue')
          setFocusSearch(true)
          break
      }
    }
    document.addEventListener('paste', onPaste)
    document.addEventListener('keydown', onShortcut)
    return () => {
      document.removeEventListener('paste', onPaste)
      document.removeEventListener('keydown', onShortcut)
    }
  }, [desktop, analyzing, enqueueing, receiveText, openBatch, view, setView])

  function focusIntake() {
    setView('queue')
    setFocusLink(true)
  }

  function restoreDownloadDraft() {
    if (!savedDownloadDraft || externalBusy) return
    applyDownloadDraft(savedDownloadDraft)
  }

  function applyDownloadDraft(draft: SavedDraft) {
    editLink(draft.link, true)
    itemOrigins.current = new Map(draft.itemPositions)
    playlistOrigins.current = new Map(draft.playlistPositions)
    inboxOrigins.current = draft.inboxIds?.map(id => id ?? undefined) ?? []
    setItems(draft.items)
    setPlaylists(draft.playlists.map(playlist => {
      const position = playlistOrigins.current.get(playlist.sourceUrl)
      if (playlist.members || position === undefined) return playlist
      return mergePlaylistMembers(playlist, draft.items.filter(item => itemOrigins.current.get(mediaIdentity(item)) === position))
    }))
    setAnalysisInputs(draft.urls)
    setFailures(draft.failures)
    setWarnings(draft.warnings)
    const urls = draft.urls.length ? draft.urls : draft.items.map(item => item.url)
    setInitialPreset(draft.editor ? undefined : chooseStartingPreset(urls).preset)
    setQuickRequested(false)
    setOptionsCollapsed(false)
    setRestoredDraft(draft.editor)
    setPreparedRevision(previous => previous + 1)
  }

  async function resumeParkedDraft(id: number) {
    if (externalBusy) return
    setSwitchDraftError('')
    setSwitchingDraft(true)
    try {
      const { draft } = await switchDownloadDraft(id)
      if (!draft) throw new Error('这份暂存草稿已不可用。')
      setDraftLibraryOpen(false)
      setInboxDialog(null)
      setView('queue')
      applyDownloadDraft(draft)
    } catch (failure) {
      setSwitchDraftError(message(failure))
    } finally {
      setSwitchingDraft(false)
    }
  }

  const resumeScheduledDraft = useEffectEvent(restoreDownloadDraft)
  useEffect(() => {
    if (desktop && hasSnapshot && analysisRevision.current === 0 &&
      savedDownloadDraft?.failures.some(failure => failure.scheduledRetryAt !== undefined)) {
      resumeScheduledDraft()
    }
  }, [desktop, hasSnapshot, savedDownloadDraft])

  async function viewExternalLinks() {
    if (openingExternal || document.querySelector('dialog[open]')) return
    const revision = analysisRevision.current
    setOpeningExternal(true)
    try {
      const links = await api.getExternalLinks()
      if (analysisRevision.current !== revision || document.querySelector('dialog[open]')) return
      setSwitchDraftError('')
      setInboxDialog(links)
    } catch (failure) {
      notify(message(failure), true)
    } finally {
      setOpeningExternal(false)
    }
  }

  async function analyzeInboxLinks(entries: ExternalLink[]) {
    if (externalBusy) return
    setSwitchDraftError('')
    setSwitchingDraft(true)
    try {
      const result = await switchDownloadDraft(null)
      if (result.parked.length > parkedDrafts.length) notify('已暂存上一份下载草稿。')
      setInboxDialog(null)
      const urls = entries.map(entry => entry.url)
      setLink(urls.length === 1 ? urls[0] : '')
      void analyze(urls, false, entries)
    } catch (failure) {
      setSwitchDraftError(message(failure))
    } finally {
      setSwitchingDraft(false)
    }
  }

  function resumeInboxDraft(target: 'active' | number) {
    if (externalBusy) return
    if (target !== 'active') {
      void resumeParkedDraft(target)
      return
    }
    if (!savedDownloadDraft) {
      setSwitchDraftError('这份下载草稿已不可用。')
      return
    }
    setInboxDialog(null)
    setView('queue')
    applyDownloadDraft(savedDownloadDraft)
  }

  async function dismissExternalLinks(ids: number[], clearRejected = false) {
    await api.dismissExternalLinks(ids, clearRejected)
    await refresh()
  }

  async function pasteFromClipboard() {
    try {
      if (!navigator.clipboard) throw new Error('Clipboard unavailable')
      const text = await navigator.clipboard.readText()
      if (!receiveText(text)) {
        linkRef.current?.focus()
        setLinkError('剪贴板里没有可识别的媒体链接。')
      }
    } catch {
      linkRef.current?.focus()
      setLinkError('请按 ' + shortcut + 'V 将链接粘贴到输入框。')
    }
  }

  function dropLinks(event: DragEvent<HTMLDivElement>) {
    if (!hasLinkText(event.dataTransfer)) return
    event.preventDefault()
    dragDepth.current = 0
    setDragging(false)
    if (!desktop || analyzing || enqueueing) return
    const text = event.dataTransfer.getData('text/plain') || event.dataTransfer.getData('text/uri-list')
    if (!receiveText(text)) notify('拖入的文本里没有可识别的链接。', true)
  }

  async function analyze(urls: string[], quick = false, inbox: ExternalLink[] = []) {
    cancelScheduledRetries()
    const revision = ++analysisRevision.current
    const { preset } = chooseStartingPreset(urls)
    setInitialPreset(preset)
    setRestoredDraft(undefined)
    setQuickRequested(false)
    setOptionsCollapsed(false)
    setRecoveryTask(null)
    setLinkError('')
    setWarnings([])
    setAnalysisInputs(urls)
    setFailures([])
    setRetryingLinks([])
    setRecoveredUnchecked(undefined)
    itemOrigins.current.clear()
    playlistOrigins.current.clear()
    inboxOrigins.current = inbox.map(link => link.id)
    submittedItems.current.clear()
    setItems([])
    setSelectionRequest(undefined)
    setPlaylists([])
    setLoadingPlaylist(null)
    setPreparedRevision(previous => previous + 1)
    setAnalyzing(true)
    setView('queue')
    try {
      const result = await api.analyze(urls, undefined, inbox.length ? inbox.map(link => link.id) : undefined)
      if (analysisRevision.current !== revision) return
      recordAnalysisOrigins(result)
      const accountItems = accountListItemKeys(result, urls, urls.length === 1 ? 1 : undefined)
      if (accountItems.size) setRecoveredUnchecked(accountItems)
      setItems(result.items)
      setPlaylists(result.playlists ?? [])
      setWarnings(result.warnings)
      setFailures(result.failures ?? [])
      if (!result.items.length && !result.warnings.length && !result.failures?.length) setLinkError('这个链接没有可下载的条目。')
      if (quick && result.items.length) {
        const [item] = result.items
        const needsReview = result.items.length !== 1 || Boolean(accountItems.size || result.playlists?.length || result.failures?.length) ||
          Boolean(preset?.options.recordLive && preset.options.liveLimitSeconds) ||
          result.warnings.length > 0 || item.isFlat || ['is_live', 'is_upcoming', 'post_live'].includes(item.liveStatus ?? '')
        if (needsReview) notify('请在下载选项中确认要保存的内容。')
        else setQuickRequested(true)
      }
    } catch (failure) {
      if (analysisRevision.current === revision) setLinkError(message(failure))
    } finally {
      if (analysisRevision.current === revision) setAnalyzing(false)
    }
  }

  function recordAnalysisOrigins(result: LinkAnalysis) {
    recordInputPositions(itemOrigins.current, result.items, mediaIdentity, result.itemPositions ?? [])
    recordInputPositions(playlistOrigins.current, result.playlists ?? [], playlistIdentity, result.playlistPositions ?? [])
  }

  async function retryLinks(toRetry: LinkFailure[]) {
    const revision = analysisRevision.current
    if (!toRetry.length || analyzing || enqueueing || loadingPlaylist !== null || activeLinkRetry.current === revision) return
    activeLinkRetry.current = revision
    const positions = toRetry.map(failure => failure.position).sort((first, second) => first - second)
    const urls = positions.map(position => analysisInputs[position - 1])
    const retried = new Set(positions)
    const scheduled = new Set(failures.filter(failure => retried.has(failure.position) && failure.scheduledRetryAt !== undefined)
      .map(failure => failure.position))
    setLinkError('')
    setRetryingLinks(positions)
    setAnalyzing(true)
    if (scheduled.size) setFailures(previous => previous.map(failure => scheduled.has(failure.position)
      ? { ...failure, scheduledRetryAt: undefined } : failure))
    try {
      const inboxIds = positions.map(position => inboxOrigins.current[position - 1] ?? null)
      const result = await api.analyze(urls, positions, inboxIds.some(id => id !== null) ? inboxIds : undefined)
      if (analysisRevision.current !== revision) return
      const remaining = new Map((result.failures ?? []).map(failure => [failure.position, failure]))
      setFailures(previous => previous.flatMap(failure => {
        if (!retried.has(failure.position)) return [failure]
        const updated = remaining.get(failure.position)
        if (!updated) return []
        if (updated.siteProbeDeferred && scheduled.has(updated.position)) {
          return [{ ...updated, scheduledRetryAt: updated.rateLimitedUntil ?? Math.floor(Date.now() / 1000) + 5 }]
        }
        return [updated]
      }))
      recordAnalysisOrigins(result)
      const mediaPositions = new Map(itemOrigins.current)
      const playlistPositions = new Map(playlistOrigins.current)
      const previousItems = new Set(items.map(mediaIdentity))
      const additions = new Set(result.items.map(mediaIdentity).filter(key => !previousItems.has(key)))
      const reviewAdditions = previousItems.size ? additions
        : accountListItemKeys(result, analysisInputs, positions.length === 1 ? positions[0] : undefined)
      if (reviewAdditions.size) setRecoveredUnchecked(reviewAdditions)
      if (result.items.length) {
        const timings = new Map(result.items.filter(item => item.linkTimes?.length)
          .map(item => [mediaIdentity(item), item.linkTimes]))
        setItems(previous => insertRecovered(
          previous.map(item => {
            const recoveredTimes = timings.get(mediaIdentity(item))
            return recoveredTimes ? { ...item, linkTimes: mergeLinkTimes(item.linkTimes, recoveredTimes) } : item
          }),
          result.items, mediaIdentity, mediaPositions,
        ))
      }
      if (result.playlists?.length) setPlaylists(previous => insertRecovered(previous, result.playlists, playlistIdentity, playlistPositions))
      if (result.warnings.length) setWarnings(previous => [...new Set([...previous, ...result.warnings])])
      if (desktop && !items.length && !playlists.length && !result.items.length && !result.playlists?.length &&
        !remaining.size && failures.every(failure => retried.has(failure.position))) {
        void finishDownloadDraft()
      }
      const recovered = positions.length - remaining.size
      if (recovered > 0) notify(`已重新解析 ${recovered} 条链接，新增 ${additions.size} 项${reviewAdditions.size ? '。请在下载选项中勾选新增条目。' : '。'}`)
    } catch (failure) {
      if (analysisRevision.current === revision) setLinkError(message(failure))
    } finally {
      if (activeLinkRetry.current === revision) activeLinkRetry.current = undefined
      if (analysisRevision.current === revision) {
        setRetryingLinks([])
        setAnalyzing(false)
      }
    }
  }

  function scheduleLinkRetries(entries: LinkFailure[]) {
    const positions = new Set(entries.map(failure => failure.position))
    const now = Date.now() / 1000
    setFailures(previous => previous.map(failure => {
      if (!positions.has(failure.position) || failure.rateLimitedUntil === undefined) return failure
      return { ...failure, scheduledRetryAt: Math.max(failure.rateLimitedUntil, Math.ceil(now)) }
    }))
  }

  function cancelLinkRetry(position: number) {
    setFailures(previous => previous.map(failure => failure.position === position
      ? { ...failure, scheduledRetryAt: undefined } : failure))
  }

  const runScheduledLinkRetry = useEffectEvent(() => {
    const now = Date.now() / 1000
    const due = failures.filter(failure => (nextLinkRetryAt(failure) ?? Infinity) <= now)
    if (due.length) void retryLinks(due)
  })

  useEffect(() => {
    if (!desktop || !hasSnapshot || analyzing || enqueueing || loadingPlaylist !== null) return
    const next = Math.min(...failures.map(failure => nextLinkRetryAt(failure) ?? Infinity))
    if (!Number.isFinite(next)) return
    const revision = analysisRevision.current
    const deadline = next * 1000
    const delay = () => Math.max(0, Math.min(deadline - Date.now() + 10, 2_147_483_647))
    let timer = window.setTimeout(check, delay())
    function check() {
      if (analysisRevision.current !== revision) return
      if (Date.now() < deadline) timer = window.setTimeout(check, delay())
      else if (document.querySelector('dialog[open]')) timer = window.setTimeout(check, 1000)
      else runScheduledLinkRetry()
    }
    return () => window.clearTimeout(timer)
  }, [desktop, hasSnapshot, failures, analyzing, enqueueing, loadingPlaylist])

  function appendPlaylistItems(results: MediaItem[], url: string, prioritize = false) {
    const position = playlistOrigins.current.get(url)
    if (position !== undefined) recordInputPositions(itemOrigins.current, results, mediaIdentity, results.map(() => position))
    setItems(previous => {
      const seen = new Set(prioritize ? [] : previous.map(mediaIdentity))
      const incoming = results.filter(item => {
        const identity = mediaIdentity(item)
        if (seen.has(identity)) return false
        seen.add(identity)
        return true
      })
      if (!incoming.length) return previous
      if (!prioritize) return [...previous, ...incoming]
      const timings = new Map(previous.filter(item => item.linkTimes?.length)
        .map(item => [mediaIdentity(item), item.linkTimes]))
      return [
        ...incoming.map(item => ({ ...item, linkTimes: mergeLinkTimes(timings.get(mediaIdentity(item)), item.linkTimes) })),
        ...previous.filter(item => !seen.has(mediaIdentity(item))),
      ]
    })
  }

  function appendPlaylistWarnings(title: string, messages: string[]) {
    if (messages.length) setWarnings(previous => [...new Set([...previous,
      ...messages.map(warning => title + ' · ' + warning)])])
  }

  function openPlaylistCatalog(playlist: PlaylistPageInfo) {
    const editor = playlistEditor.current?.analyzed === items ? playlistEditor.current : undefined
    const byIdentity = new Map((editor?.items ?? items).map(item => [mediaIdentity(item), item]))
    const unchecked = new Set(editor?.unchecked ?? restoredDraft?.unchecked)
    const loaded: MediaItem[] = []
    const checked: MediaItem[] = []
    for (const [sourceIndex, key] of playlist.members ?? []) {
      const item = byIdentity.get(key)
      if (!item) continue
      const row = { ...item, sourceIndex, playlistTitle: playlist.title }
      loaded.push(row)
      if (!unchecked.has(key)) checked.push(row)
    }
    if (loaded.length) setPlaylistCatalog({ playlist, items: loaded, checked })
  }

  function choosePlaylistRange(playlist: PlaylistPageInfo, start: number, end: number, available: MediaItem[]) {
    const pending = available.filter(item => !submittedItems.current.has(mediaIdentity(item)))
      .sort((left, right) => (left.sourceIndex ?? 0) - (right.sourceIndex ?? 0))
    const chosen = new Set(pending.map(mediaIdentity))
    if (!chosen.size) {
      notify('本段没有可选作品，原有勾选已保留。', true)
      return
    }
    appendPlaylistItems(pending, playlist.sourceUrl, true)
    setSelectionRequest(chosen)
    setOptionsCollapsed(false)
    const range = start === end ? `第 ${start} 项` : `第 ${start} 至 ${end} 项`
    notify(chosen.size === end - start + 1 ? `已勾选${range}，共 ${chosen.size} 项` : `${range}中已勾选 ${chosen.size} 个作品`)
  }

  async function loadPlaylist(playlist: PlaylistPageInfo, start: number, end: number, selection?: PlaylistRangeSelection) {
    const revision = analysisRevision.current
    if (loadingPlaylist !== null || activePlaylistLoad.current?.revision === revision) return
    const url = playlist.sourceUrl
    const chooseOnly = selection === 'replace'
    if (chooseOnly && (playlist.members?.length ?? 0) >= end - start + 1) {
      const byIndex = new Map(playlist.members)
      const byIdentity = new Map(items.map(item => [mediaIdentity(item), item]))
      const loaded: MediaItem[] = []
      for (let position = start; position <= end; position++) {
        const item = byIdentity.get(byIndex.get(position) ?? '')
        if (!item) break
        loaded.push({ ...item, sourceIndex: position, playlistTitle: playlist.title })
      }
      if (loaded.length === end - start + 1) {
        choosePlaylistRange(playlist, start, end, loaded)
        return
      }
    }
    const stop = new AbortController()
    activePlaylistLoad.current = { revision, stop }
    const showProgress = chooseOnly || end - start >= playlistPageSize
    const range = { start, end, checked: start - 1 }
    const staged: MediaItem[] | undefined = chooseOnly ? [] : undefined
    const alreadyLoaded = selection === 'keep' || isAccountList(url) ? new Set(items.map(mediaIdentity)) : undefined
    const loadedUnchecked = new Set<string>()
    let updated = playlist
    let checked = range.checked
    let next = start
    let interrupted = false
    setLoadingPlaylist({ url, range: showProgress ? range : undefined })
    try {
      while (next <= end && !stop.signal.aborted) {
        const requestedEnd = Math.min(next + playlistPageSize - 1, end)
        const result = await api.analyzePlaylistPage(url, next, requestedEnd)
        if (analysisRevision.current !== revision) return
        const page = result.playlist
        const mergePage = (row: PlaylistPageInfo) => mergePlaylistMembers(mergePlaylistPage(row, page, requestedEnd), result.items)
        if (staged) {
          // Keep the current selection usable if a later page fails or the user stops.
          updated = mergePage(updated)
          staged.push(...result.items.filter(item => item.sourceIndex != null && item.sourceIndex >= next && item.sourceIndex <= requestedEnd))
          if (page.rateLimitedUntil) setPlaylists(previous => previous.map(row =>
            row.sourceUrl === url ? { ...row, rateLimitedUntil: page.rateLimitedUntil } : row))
        } else {
          appendPlaylistItems(result.items, url)
          setPlaylists(previous => previous.map(row => row.sourceUrl === url ? mergePage(row) : row))
          if (alreadyLoaded) {
            for (const item of result.items) {
              const identity = mediaIdentity(item)
              if (!alreadyLoaded.has(identity)) loadedUnchecked.add(identity)
            }
          }
        }
        appendPlaylistWarnings(page.title || playlist.title, result.warnings)
        checked = Math.max(checked, page.end)
        if (showProgress && !stop.signal.aborted) {
          setLoadingPlaylist({ url, range: { ...range, checked } })
        }
        interrupted = result.interrupted
        if (interrupted || page.nextStart === null || page.nextStart <= next) break
        next = page.nextStart
      }
      if (staged) {
        if (stop.signal.aborted || interrupted) {
          notify(stop.signal.aborted ? '已停止加载，原有勾选已保留。' : '加载中断，原有勾选已保留。', interrupted)
          return
        }
        setPlaylists(previous => previous.map(row => row.sourceUrl === url ? updated : row))
        choosePlaylistRange(playlist, start, end, staged)
      } else if (interrupted) notify(checked >= start ? `加载中断，已保留第 ${start} 至 ${checked} 项的结果。` : '加载中断，请查看解析提示。', true)
      else if (stop.signal.aborted) notify(checked >= start ? `已停止加载并保留第 ${start} 至 ${checked} 项的结果。` : '已停止加载。')
      else if (checked >= start) notify(`已检查第 ${start} 至 ${checked} 项`)
    } catch (failure) {
      if (analysisRevision.current === revision) {
        const detail = message(failure)
        const until = rateLimitedUntil(failure)
        if (until) setPlaylists(previous => previous.map(row =>
          row.sourceUrl === url ? { ...row, rateLimitedUntil: until } : row))
        if (chooseOnly || checked >= start || until) appendPlaylistWarnings(playlist.title, [detail])
        notify(chooseOnly ? '加载中断，原有勾选已保留。' :
          checked >= start ? `加载中断，已保留第 ${start} 至 ${checked} 项的结果。` : detail, true)
      }
    } finally {
      if (activePlaylistLoad.current?.stop === stop) activePlaylistLoad.current = null
      if (analysisRevision.current === revision) {
        if (loadedUnchecked.size) setRecoveredUnchecked(loadedUnchecked)
        setLoadingPlaylist(null)
      }
    }
  }

  function stopPlaylistLoad() {
    const run = activePlaylistLoad.current
    if (run?.revision !== analysisRevision.current) return
    run.stop.abort()
    setLoadingPlaylist(previous => previous?.range
      ? { ...previous, range: { ...previous.range, stopping: true } } : previous)
  }

  async function loadPlaylistSelection(playlist: PlaylistPageInfo, expression: string, chooseOnly: boolean) {
    if (loadingPlaylist !== null) return
    const revision = analysisRevision.current
    setLoadingPlaylist({ url: playlist.sourceUrl })
    try {
      const result = await api.analyzePlaylistSelection(playlist.sourceUrl, expression, playlist.total)
      if (analysisRevision.current !== revision) return
      appendPlaylistItems(result.items, playlist.sourceUrl, chooseOnly)
      const chosen = chooseOnly && result.items.length ? new Set(result.items.map(mediaIdentity)) : null
      if (chosen) setSelectionRequest(chosen)
      else if (isAccountList(playlist.sourceUrl)) {
        const loaded = new Set(items.map(mediaIdentity))
        const unchecked = new Set(result.items.map(mediaIdentity).filter(key => !loaded.has(key)))
        if (unchecked.size) setRecoveredUnchecked(unchecked)
      }
      const total = result.total
      setPlaylists(previous => previous.map(row => {
        if (row.sourceUrl !== playlist.sourceUrl) return row
        const updated = mergePlaylistMembers(row, result.items)
        if (total === null || row.total === total) return updated
        const end = Math.min(row.end, total)
        return { ...updated, total, end, nextStart: end < total ? end + 1 : null }
      }))
      const missing = result.missingIndices
      appendPlaylistWarnings(playlist.title, missing.length ? [...result.warnings,
        '未能加载编号 ' + missing.join('、')] : result.warnings)
      notify(chosen ? `已勾选本次返回的 ${chosen.size} 项` : `已检查 ${result.selectedCount} 个编号，返回 ${result.items.length} 项`)
    } catch (failure) {
      if (analysisRevision.current === revision) throw failure
    } finally {
      if (analysisRevision.current === revision) setLoadingPlaylist(null)
    }
  }

  function prepareSearchResults(results: MediaItem[], searchWarnings: string[], urls = results.map(item => item.url)) {
    cancelScheduledRetries()
    analysisRevision.current++
    setInitialPreset(chooseStartingPreset(urls).preset)
    setRestoredDraft(undefined)
    setQuickRequested(false)
    setOptionsCollapsed(false)
    setRecoveryTask(null)
    setView('queue')
    setLink('')
    setLinkError('')
    setPreparedRevision(previous => previous + 1)
    setSelectionRequest(undefined)
    setItems(results)
    setPlaylists([])
    setLoadingPlaylist(null)
    setAnalyzing(false)
    setWarnings(searchWarnings)
    setAnalysisInputs([])
    setFailures([])
    setRetryingLinks([])
    setRecoveredUnchecked(undefined)
    itemOrigins.current.clear()
    playlistOrigins.current.clear()
    inboxOrigins.current = []
    submittedItems.current.clear()
  }

  function prepareRestoredPlaylist(run: SavedPlaylistRun, remaining: BatchDraft) {
    const byIdentity = new Map<string, MediaItem>()
    const verified = new Set<string>()
    const members: [number, string][] = []
    for (const result of run.items) {
      const item = { ...result.item, playlistTitle: run.playlist.title }
      const identity = mediaIdentity(item)
      if (!byIdentity.has(identity)) byIdentity.set(identity, item)
      if (result.verified) verified.add(identity)
      if (item.sourceIndex) members.push([item.sourceIndex, identity])
    }
    const unchecked = new Set([...byIdentity.keys()].filter(identity => !verified.has(identity)))
    const warnings = [...run.warnings]
    if (unchecked.size) warnings.push(`${unchecked.size} 项需核对作品身份，已取消勾选。`)
    retainedBatchDraft.current = remaining
    setBatchDraft(null)
    prepareSearchResults([...byIdentity.values()], warnings, [run.playlist.url])
    setLink(run.playlist.url)
    setAnalysisInputs([run.playlist.url])
    setPlaylists([{ sourceUrl: run.playlist.url, title: run.playlist.title,
      start: 1, end: 0, total: run.total, nextStart: run.total === 0 ? null : 1,
      rateLimitedUntil: run.rateLimitedUntil, members }])
    playlistOrigins.current.set(run.playlist.url, 1)
    for (const key of byIdentity.keys()) itemOrigins.current.set(key, 1)
    if (unchecked.size) setRecoveredUnchecked(unchecked)
    notify(`已恢复 ${members.length} 个选集编号`)
  }

  function processLink(quick = false) {
    if (!desktop || analyzing || enqueueing || (quick && !snapshot)) return
    const urls = linksInText(link)
    if (!urls.length) {
      setLinkError('请粘贴视频或播放列表的链接，也可以粘贴带链接的分享文字。')
      linkRef.current?.focus()
      return
    }
    if (urls.length > 1) openBatch(urls.join('\n'))
    else {
      setLink(urls[0])
      if (linkRef.current) linkRef.current.scrollLeft = 0
      void analyze(urls, quick)
    }
  }

  function submitLink(event: FormEvent) {
    event.preventDefault()
    processLink()
  }

  async function enqueue(selected: MediaItem[], options: DownloadOptions, preferences?: EnqueuePreferences, allowDuplicate?: true) {
    const revision = analysisRevision.current
    const navigationAtSubmit = navigationRevision.current
    const revealQueue = !quickRequested || view === 'queue'
    const selectedKeys = selected.map(mediaIdentity)
    const processed = new Set([...submittedItems.current, ...selectedKeys])
    const inboxIds = new Set<number>()
    if (inboxOrigins.current.length) {
      const remaining = new Set(items.filter(item => !processed.has(mediaIdentity(item)))
        .map(item => itemOrigins.current.get(mediaIdentity(item))))
      for (const playlist of playlists) {
        if (playlist.nextStart !== null) remaining.add(playlistOrigins.current.get(playlistIdentity(playlist)))
      }
      for (const key of selectedKeys) {
        const position = itemOrigins.current.get(key)
        if (position === undefined || remaining.has(position)) continue
        const id = inboxOrigins.current[position - 1]
        if (id !== undefined) inboxIds.add(id)
      }
    }
    setEnqueueing(true)
    setDuplicateError('')
    try {
      const result = await api.enqueue(selected, options, { ...preferences, allowDuplicate })
      if (revealQueue && navigationRevision.current === navigationAtSubmit) {
        setView('queue')
        setFilter('all')
        setQueueQuery('')
        setBatchScope(undefined)
        setSubscriptionScope(undefined)
      }
      if (result.mergeId || preferences?.batchMerge) {
        setDuplicateReport(null)
        if (result.added || result.mergeId) await refresh()
        if (!result.mergeId) {
          notify('合并任务未创建。请核对下载计划后重试。', true)
          return false
        }
        const details = [
          '已创建合并任务',
          result.added ? '新增 ' + result.added + ' 项下载' : '',
          result.reused ? '复用 ' + result.reused + ' 项' : '',
        ].filter(Boolean)
        notify(details.join(' · '))
      } else {
        if (result.added) await refresh()
        setDuplicateReport(result.skipped.length ? { ...result, repeat: { options, preferences } } : null)
        if (!result.skipped.length) notify(result.added + (preferences?.scheduledAt ? ' 项已计划下载' : ' 项已加入队列'))
      }
      if (result.added || result.mergeId || result.skipped.length) {
        if (analysisRevision.current === revision) {
          submittedItems.current = processed
          if (result.added || result.mergeId) {
            setIntakeSubmission({ revision, scheduled: Boolean(preferences?.scheduledAt),
              taskId: result.mergeId ?? result.taskId, batchId: result.batchId })
          }
          if ((result.added || result.mergeId) && !result.skipped.length && !failures.length &&
            playlists.every(playlist => playlist.nextStart === null) &&
            items.every(item => processed.has(mediaIdentity(item)))) {
            if (document.activeElement?.closest('#download-options') && !document.querySelector('dialog[open]')) {
              optionsToggleRef.current?.focus()
            }
            setOptionsCollapsed(true)
          }
        }
        if (inboxIds.size) {
          try {
            await dismissExternalLinks([...inboxIds])
            if (analysisRevision.current === revision) {
              inboxOrigins.current = inboxOrigins.current.map(id => id !== undefined && inboxIds.has(id) ? undefined : id)
            }
          } catch {
            notify('任务已保存，链接收件箱更新失败。可以稍后移除这些链接。', true)
          }
        }
      }
      return analysisRevision.current === revision
    } catch (error) {
      if (allowDuplicate) setDuplicateError(message(error))
      else notify(message(error), true)
      return false
    } finally {
      setEnqueueing(false)
    }
  }

  function editFailedTask(task: Task, options = task.options, note?: string) {
    if (task.batchMerge) return
    setTaskError(null)
    setRecoveryTask({ task, options, note })
    setView('queue')
  }

  function chooseReplacementSource(task: Task) {
    if (task.batchMerge || task.outputPath) return
    setTaskError(null)
    setReplacementTask(task)
  }

  function cancelFailedTaskEdit() {
    const original = snapshot?.tasks.find(task => task.id === recoveryTask?.task.id)
    setRecoveryTask(null)
    if (original?.status === 'failed' || original?.status === 'filtered') {
      setRetryError('')
      setTaskError(original)
    }
  }

  async function retryWithOptions(selected: MediaItem[], options: DownloadOptions, preferences?: EnqueuePreferences) {
    if (!recoveryTask || selected.length !== 1) return false
    const navigationAtSubmit = navigationRevision.current
    setEnqueueing(true)
    try {
      await api.retryWithOptions(recoveryTask.task.id, selected[0], options, preferences,
        preferences?.destinationOverride === undefined, recoveryTask.replacement ? true : undefined)
      setRecoveryTask(null)
      await refresh()
      if (navigationRevision.current === navigationAtSubmit) setLibraryTaskId(recoveryTask.task.id)
      notify(recoveryTask.replacement ? preferences?.scheduledAt ? '已更换链接并设置重试时间' : '已更换链接并重新排队' :
        preferences?.scheduledAt ? '已保存选项并设置重试时间' : '已保存选项并重新排队')
      return true
    } finally {
      setEnqueueing(false)
    }
  }

  async function taskAction(id: string, action: TaskAction) {
    const retrying = action === 'retry' || action === 'restart_from_start' || action === 'retry_site_once'
    const retryFromDetails = retrying && (taskError?.id === id || restartTask?.id === id)
    const navigationAtSubmit = navigationRevision.current
    if (retrying) setRetryError('')
    setBusy(previous => new Set(previous).add(id))
    try {
      await api.taskAction(id, action)
      await refresh()
      if (action === 'remove') notify('已移出队列')
      if (action === 'prioritize') notify('已置顶等待任务')
      if (action === 'start_now') notify('已取消定时，任务已排队')
      if (action === 'retry_archived') notify('已忽略本次归档，任务重新排队')
      if (action === 'retry_limited') notify('已解除本次大小限制')
      if (retrying) {
        setRestartTask(current => current?.id === id ? null : current)
        setTaskError(current => current?.id === id ? null : current)
        if (navigationRevision.current === navigationAtSubmit) {
          if (retryFromDetails) setLibraryTaskId(id)
          else if (filter === 'attention' && action === 'retry_site_once') setFilter('all')
        }
        notify(action === 'restart_from_start' ? '已重新排队，将从头下载' :
          action === 'retry_site_once' ? '已安排一次重试，沿用原进度和站点等待时间' : '任务已重新排队')
      }
    } catch (error) {
      if (retryFromDetails) setRetryError(message(error))
      else notify(message(error), true)
    } finally {
      setBusy(previous => {
        const next = new Set(previous)
        next.delete(id)
        return next
      })
    }
  }

  function openRestart(task: Task) {
    setRetryError('')
    setRestartTask(task)
  }

  function closeRestart() {
    setRetryError('')
    setRestartTask(null)
  }

  async function toggleQueueControl(control: 'pause' | 'sleep') {
    if (!snapshot || queueBusy) return
    setQueueBusy(true)
    try {
      if (control === 'pause') await api.setPaused(!snapshot.paused)
      else await api.setPreventIdleSleep(!snapshot.preventIdleSleep)
      await refresh()
    } catch (error) {
      notify(message(error), true)
    } finally {
      setQueueBusy(false)
    }
  }

  async function reschedule(id: string, at: number) {
    await api.rescheduleTask(id, at)
    await refresh()
    notify('计划开始时间已更新')
  }

  async function runQueueSelection(ids: string[], action: QueueSelectionAction) {
    setQueueBusy(true)
    try {
      const result = await api.applyQueueSelection(ids, action)
      await refresh()
      return result
    } finally {
      setQueueBusy(false)
    }
  }

  async function applyQueueSelection(ids: string[], action: QueueSelectionAction) {
    const { applied, skipped } = await runQueueSelection(ids, action)
    if (!applied) {
      notify('所选任务状态已变化，请重新勾选。', true)
      return
    }
    const status = {
      prioritize: '已置顶',
      pause: '已暂停',
      resume: '已继续',
      retry: '已重新排队',
      retryNetwork: '已重新排队',
      retrySiteOnce: '已安排限流重试',
      restartFromStart: '已安排从头下载',
      schedule: '已设置开始时间',
      clearSchedule: '已取消定时',
    }[action.kind]
    notify(`${status} · ${applied} 项${skipped ? ` · ${skipped} 项状态已变化` : ''}`)
  }

  async function resumeDownloadBatch(id: string) {
    try {
      await api.resumeDownloadBatch(id)
      await refresh()
      notify('已解除本批暂停')
    } catch (error) {
      notify(message(error), true)
    }
  }

  async function retryFailed() {
    setQueueBusy(true)
    try {
      const count = activeBatch
        ? (await api.applyQueueSelection(scopedTasks.filter(task => task.status === 'failed').map(task => task.id), { kind: 'retry' })).applied
        : await api.retryFailed(subscriptionScope?.id)
      if (count > 0 && filter === 'attention') setFilter('all')
      await refresh()
      notify(count > 0 ? count + ' 个失败任务已重新排队' : '没有可重试的任务')
    } catch (error) {
      notify(message(error), true)
    } finally {
      setQueueBusy(false)
    }
  }

  async function applyGuidedRetries(requests: GuidedRetryRequest[]) {
    setQueueBusy(true)
    try {
      const result = await api.applyGuidedRetries(requests)
      if (result.applied) await refresh()
      return result
    } finally {
      setQueueBusy(false)
    }
  }

  async function openLocation(id?: string) {
    try {
      if (id) {
        const outcome = await api.revealTask(id)
        if (outcome === 'showFiles') openLibraryTask(id)
      } else await api.openFolder()
    } catch (error) {
      notify(message(error), true)
    }
  }

  async function saveSettings(settings: SettingsValue, retryWeChat: boolean) {
    await api.saveSettings(settings)
    await refresh()
    notify('设置已保存')
    if (returnToQueueAfterSettings) setView('queue')
    if (retryWeChat && wechatSetup?.revision === analysisRevision.current && settings.connection?.wechatChannelsPort) {
      if ((wechatSetup.failure.rateLimitedUntil ?? 0) <= Math.floor(Date.now() / 1000)) {
        void retryLinks([wechatSetup.failure])
      } else {
        notify('设置已保存。请在限流等待结束后重试。')
      }
    }
  }

  function changeDefaultPreset(id: string) {
    try {
      storeDefaultPresetId(id)
      setDefaultPresetId(id)
      notify(id ? '已设置默认下载方案' : '新链接将使用初始选项')
    } catch {
      notify('无法保存默认下载方案。', true)
    }
  }

  function refreshPresets() {
    const next = readAvailablePresets()
    setAvailablePresets(next)
    if (defaultPresetId && !next.some(preset => preset.id === defaultPresetId)) changeDefaultPreset('')
    const ids = new Set(next.map(preset => preset.id))
    const remaining = new Map([...websitePresets].filter(([, id]) => id === recommendedPreset || ids.has(id)))
    if (remaining.size === websitePresets.size) return
    setWebsitePresets(remaining)
    try {
      storeWebsitePresets(remaining)
    } catch {
      notify('无法清理已删除方案的网站设置。', true)
    }
  }

  function changeWebsitePreset(site: string, id: string) {
    const next = new Map(websitePresets)
    if (id) next.set(site, id)
    else next.delete(site)
    try {
      storeWebsitePresets(next)
      setWebsitePresets(next)
      const label = websitePresetLabels.get(site) ?? site
      notify(id ? `已设置 ${label} 的下载方案` : `${label} 将沿用全局下载方案`)
    } catch {
      notify('无法保存网站下载方案。', true)
    }
  }

  async function openSourcePage(url: string) {
    try {
      await api.openSourcePage(url)
    } catch (failure) {
      notify(message(failure), true)
    }
  }

  async function installAria2() {
    if (installingAria2.current) return
    installingAria2.current = true
    setAria2InstallError('')
    setAria2Progress({ phase: 'downloading', downloaded: 0 })
    try {
      setTools(await api.installAria2(setAria2Progress))
      notify('多连接组件已启用')
    } catch (failure) {
      setAria2InstallError(message(failure))
    } finally {
      setAria2Progress(undefined)
      installingAria2.current = false
    }
  }

  async function openWebsiteSettings(url?: string | null) {
    const site = url ? await api.resolveLoginSite(url).catch(() => undefined) : undefined
    setLoginSite(site)
    setFocusSettings('login')
    setReturnToQueueAfterSettings(true)
    setView('settings')
  }

  function editWebsiteForTask(task: Task, field: WebsiteSetting['kind']) {
    setWebsiteRecovery({ target: 'task', id: task.id, url: task.item.url, label: task.item.title, field })
  }

  function editWebsiteForLink(url: string, failure: LinkFailure, field: WebsiteSetting['kind']) {
    const candidates = failures.flatMap(row => {
      if (row.position === failure.position || websiteFailureKind(row) !== field) return []
      const candidate = websiteFailureUrl(row, analysisInputs[row.position - 1])
      return candidate ? [{ id: String(row.position), url: candidate,
        title: `第 ${row.position} 条链接 · ${new URL(candidate).host}`,
        retryAt: nextLinkRetryAt(row) ?? row.rateLimitedUntil }] : []
    })
    setWebsiteRecovery({
      target: 'link', url, field, label: analysisInputs.length === 1 ? '当前链接' : `第 ${failure.position} 条链接`,
      revision: analysisRevision.current, position: failure.position, candidates,
    })
  }

  async function saveWebsiteRecovery(site: string, setting: WebsiteSetting, retry: boolean, relatedIds: string[]) {
    if (!websiteRecovery) return
    const taskId = retry && websiteRecovery.target === 'task' ? websiteRecovery.id : undefined
    const taskIds = taskId ? [taskId, ...relatedIds] : undefined
    const navigationAtSubmit = navigationRevision.current
    const result = await api.saveWebsiteSetting(site, setting, taskIds)
    await refresh()
    setWebsiteRecovery(undefined)
    if (taskId) {
      setTaskError(current => current?.id === taskId ? null : current)
      if (result.applied && navigationRevision.current === navigationAtSubmit) {
        if (!relatedIds.length) setLibraryTaskId(taskId)
        else if (filter === 'attention') setFilter('all')
      }
      notify('网站设置已保存' + (result.applied ? ` · ${result.applied} 项已重新排队` : '') +
        (result.skipped ? ` · ${result.skipped} 项状态已变化` : ''))
      return
    }
    if (retry && websiteRecovery.target === 'link' && websiteRecovery.revision === analysisRevision.current) {
      const selected = new Set(relatedIds)
      const reviewed = new Map([[websiteRecovery.position, websiteRecovery.url]])
      for (const candidate of websiteRecovery.candidates) {
        if (selected.has(candidate.id)) reviewed.set(Number(candidate.id), candidate.url)
      }
      const now = Date.now() / 1000
      setFailures(previous => websiteRecovery.revision === analysisRevision.current
        ? scheduleWebsiteLinkRetries(previous, analysisInputs, reviewed, websiteRecovery.field, now) : previous)
    }
    notify('网站设置已保存')
  }

  function transcriptionInstalled(transcription: TranscriptionSettingsValue) {
    request.current++
    setSnapshot(previous => previous && { ...previous, settings: { ...previous.settings, transcription } })
  }

  function showImportedTasks() {
    setView('queue')
    setFilter('all')
    setQueueQuery('')
    setBatchScope(undefined)
    setSubscriptionScope(undefined)
    void refresh()
  }

  function openLibraryTask(id: string) {
    setLibraryTaskId(id)
    void refresh()
  }

  function closeLibraryTask() {
    setLibraryTaskId(undefined)
  }

  function taskFileAdded(result: TaskFileResult) {
    if (result.added) showImportedTasks()
    notify('已加入 ' + result.added + ' 项' + (result.skipped ? ' · 跳过 ' + result.skipped + ' 项' : ''))
  }

  function planAdded(result: EnqueueResult, planned: boolean) {
    if (result.added || result.mergeId) showImportedTasks()
    if (result.skipped.length) {
      setDuplicateError('')
      setDuplicateReport(result)
    }
    if (result.mergeId) {
      notify(['已创建合并任务', result.added ? '新增 ' + result.added + ' 项下载' : '',
        result.reused ? '复用 ' + result.reused + ' 项' : ''].filter(Boolean).join(' · '))
    } else {
      notify(result.added + (planned ? ' 项已计划下载' : ' 项已加入队列') +
        (result.skipped.length ? ' · 跳过 ' + result.skipped.length + ' 项重复任务' : ''))
    }
  }

  function openSubscriptionTasks(origin: SubscriptionOrigin, target: SubscriptionTaskView) {
    setSubscriptionScope({ id: origin.id, name: origin.name })
    setBatchScope(undefined)
    if (target === 'history') {
      setHistoryQuery('')
      setView('history')
    } else {
      setQueueQuery('')
      setFilter(target === 'attention' ? 'attention' : 'all')
      setView('queue')
    }
  }

  function openBatchTasks(id: string, target: 'history' | 'attention' | 'queue') {
    setBatchResultsOpen(false)
    setBatchScope(id)
    setSubscriptionScope(undefined)
    if (target === 'history') {
      setHistoryQuery('')
      setView('history')
    } else {
      setQueueQuery('')
      setFilter(target === 'attention' ? 'attention' : 'all')
      setView('queue')
    }
  }

  const loginRecovery = !failures.some(failure => failure.loginSettings) &&
    warnings.some(warning => warning.includes('「设置 → 网络与登录」'))
  const [recoveryUrl] = loginRecovery ? linksInText(link) : []
  const tasks = snapshot?.tasks ?? []
  const submittedTask = latestSubmission?.taskId && tasks.find(task => task.id === latestSubmission.taskId)
  const submittedBatch = latestSubmission?.batchId
  const matchedTask = view !== 'queue' && libraryTaskId ? tasks.find(task => task.id === libraryTaskId) : undefined
  const transcriptionTask = transcriptionOutput && tasks.find(task => task.id === transcriptionOutput.id)
  const failedTask = taskError && (tasks.find(task => task.id === taskError.id) ?? taskError)
  const taskRetryAt = failedTask?.rateLimitedUntil ?? undefined
  const recoveryRetryAt = websiteRecovery?.target === 'task' ? taskRetryAt :
    websiteRecovery && failures.find(row => row.position === websiteRecovery.position)?.rateLimitedUntil
  const retryNow = useRetryClock([taskRetryAt, matchedTask?.rateLimitedUntil ?? undefined])
  const waitingForSite = taskRetryAt !== undefined && taskRetryAt > retryNow
  const activeBatch = batchScope ? snapshot?.downloadBatches?.[batchScope] : undefined
  const scopedTasks = activeBatch || subscriptionScope ? tasks.filter(task =>
    (!activeBatch || task.batchId === batchScope) && belongsToSubscription(task, subscriptionScope?.id)) : tasks
  const destination = snapshot?.settings.destination ?? ''
  const speed = tasks.reduce((sum, task) => sum + (task.status === 'downloading' ? task.speed ?? 0 : 0), 0)
  const allowsPause = snapshot?.paused || tasks.some(task => task.status === 'downloading' || task.status === 'waiting' ||
    (task.status === 'processing' && task.batchMerge))
  const hasFailed = scopedTasks.some(task => task.status === 'failed')
  const showRecoveryOptions = view === 'queue' && Boolean(recoveryTask)
  const missingInstallerTools = ([
    [tools?.ffmpeg, 'FFmpeg'], [tools?.ffprobe, 'ffprobe'], [tools?.deno, 'Deno'],
  ] as const).filter(([available]) => available === false).map(([, name]) => name)
  const missingEngine = tools?.ytDlp === false
  const needsInstallerRecovery = missingInstallerTools.length > 0
  const missingToolNames = missingEngine ? ['yt-dlp', ...missingInstallerTools] : missingInstallerTools
  const toolsReady = Boolean(tools?.ytDlp && tools.ffmpeg && tools.ffprobe && !needsInstallerRecovery)
  const externalLinks = snapshot?.externalLinks
  const externalBusy = analyzing || enqueueing || switchingDraft || loadingPlaylist !== null || Boolean(recoveryTask)
  const aria2Package = tools?.aria2Package
  const aria2InstallState = aria2Package ? {
    package: aria2Package,
    progress: aria2Progress,
    error: aria2InstallError,
    onInstall: () => void installAria2(),
    onOpenRelease: () => void openSourcePage(aria2Package.url),
  } : undefined
  const downloadEditorContext = {
    defaultDestination: destination,
    libraryTasks: tasks,
    folderBy: snapshot?.settings.folderBy,
    presets: availablePresets,
    onPresetsChanged: refreshPresets,
    transcription: snapshot?.settings.transcription,
    aria2Available: tools?.aria2Available,
    aria2InstallState,
    onTranscriptionInstalled: transcriptionInstalled,
  }
  const taskFileProps = {
    disabled: !desktop || !snapshot,
    editorContext: downloadEditorContext,
    onAdded: taskFileAdded,
    onPlanAdded: planAdded,
    onOpenLibraryTask: openLibraryTask,
    onExported: (count: number) => notify('已导出 ' + count + ' 项下载任务'),
  }
  const queueProps = {
    tasks, busy,
    onAction: (id: string, action: TaskAction) => { void taskAction(id, action) },
    onRestart: openRestart,
    onReveal: (id: string) => { void openLocation(id) },
    onError: (task: Task) => { setRetryError(''); setTaskError(task) },
  }
  const completionProps = {
    transcription: snapshot?.settings.transcription,
    transcriptionAvailable: desktop && Boolean(snapshot),
    onTranscriptionConfigured: transcriptionInstalled,
    onPlayError: (error: string) => notify(error, true),
    downloadHistory: { editorContext: downloadEditorContext, onPlanAdded: planAdded, tasks, onOpenTask: openLibraryTask },
  }
  const batchResultsButton = <button className="secondary-button" type="button" disabled={!snapshot} aria-haspopup="dialog"
    onClick={() => setBatchResultsOpen(true)}><Icon name="list" />批次结果</button>
  const subscriptionBanner = subscriptionScope && <div className="task-subscription-scope">
    <span><Icon name="link" tiny />订阅 · <strong>{subscriptionScope.name}</strong></span>
    <div>
      <button type="button" className="media-link-button"
        onClick={() => openSubscriptionTasks(subscriptionScope, view === 'history' ? 'queue' : 'history')}>
        {view === 'history' ? '查看此订阅队列' : '查看此订阅历史'}
      </button>
      <button type="button" className="media-link-button" onClick={() => setSubscriptionScope(undefined)}>清除订阅筛选</button>
    </div>
  </div>

  return <BackgroundTranscriptionProvider tasks={tasks} onOpenOutput={setTranscriptionOutput} onAutomaticChanged={refresh}>
    <div className="window"
      onDragEnter={event => {
        if (!desktop || analyzing || enqueueing || !hasLinkText(event.dataTransfer)) return
        if (++dragDepth.current === 1) setDragging(true)
      }}
      onDragOver={event => {
        if (!hasLinkText(event.dataTransfer)) return
        event.preventDefault()
        event.dataTransfer.dropEffect = desktop && !analyzing && !enqueueing ? 'copy' : 'none'
      }}
      onDragLeave={event => {
        if (!hasLinkText(event.dataTransfer)) return
        dragDepth.current = Math.max(0, dragDepth.current - 1)
        if (!dragDepth.current) setDragging(false)
      }}
      onDrop={dropLinks}>
      <div className="workspace" data-view={view} data-options-open={showDownloadOptions || showRecoveryOptions}>
        <aside className="sidebar">
          <div className="brand"><span className="brand-icon"><Icon name="tray" /></span><span className="brand-name">QuickDownload</span></div>
          <button className="new-task" type="button" title="添加链接" aria-label="添加链接" disabled={!desktop || analyzing || enqueueing} onClick={focusIntake}>
            <Icon name="plus" /><span className="new-task-label">添加链接</span><kbd aria-hidden="true">{shortcut}L</kbd>
          </button>
          <nav className="navigation" aria-label="主导航">
            {navigation.map(entry => <button type="button" key={entry.view} title={entry.label} aria-label={entry.label} aria-current={view === entry.view ? 'page' : undefined} onClick={() => {
              if ((subscriptionScope || activeBatch) && entry.view === 'queue') setFilter('all')
              setSubscriptionScope(undefined)
              setBatchScope(undefined)
              setView(entry.view)
            }}><Icon name={entry.icon} /><span>{entry.label}</span></button>)}
          </nav>
          <div className="sidebar-spacer" />
          <button className="sidebar-folder" disabled={!destination} type="button" aria-label="打开保存位置" title={destination || '保存位置'} onClick={() => void openLocation()}>
            <Icon name="folder" />
            <span><span className="folder-label">保存位置</span><span className="folder-value">{destination.split(/[\\/]+/).filter(Boolean).slice(-2).join(' / ') || '—'}</span></span>
            <Icon name="right" tiny />
          </button>
        </aside>
        <main className="main" ref={mainRef}>
          {!desktop && <p className="app-notice" role="status">请在 QuickDownload 桌面应用中打开。</p>}
          {snapshotError && <p className="app-notice" role="alert">{snapshotError}</p>}
          {externalLinks && <section className="external-link-notice" aria-label="外部链接">
            <div>
              {externalLinks.count > 0 && <p role="status"><Icon name="link" tiny />收件箱有 {externalLinks.count} 条待处理链接</p>}
              {externalLinks.rejected && <p role="status" className="external-link-warning">有外部链接无效或超出待处理上限。</p>}
              {externalLinks.storageError && <p role="alert" className="external-link-warning">{externalLinks.storageError}</p>}
            </div>
            <div className="external-link-actions">
              {externalLinks.rejected && <button className="secondary-button" type="button"
                onClick={() => void dismissExternalLinks([], true).catch(error => notify(message(error), true))}>清除提示</button>}
              {externalLinks.count > 0 && <button className="secondary-button" type="button" disabled={openingExternal || externalBusy}
                onClick={() => void viewExternalLinks()}>{openingExternal ? '正在读取…' : '查看收件箱'}</button>}
            </div>
          </section>}
          {view === 'queue' && <section>
            <div className="heading queue-heading">
              <h1>下载队列</h1>
              <div className="queue-heading-actions">
                <button className="secondary-button" type="button" disabled={!allowsPause || queueBusy} onClick={() => void toggleQueueControl('pause')}>
                  <Icon name={snapshot?.paused ? 'play' : 'pause'} />{snapshot?.paused ? '继续队列' : '暂停队列'}
                </button>
                <ActionMenu label="队列操作">
                  {batchResultsButton}
                  <TaskFiles {...taskFileProps} tasks={scopedTasks.filter(task => task.status !== 'done')} />
                  {hasFailed && <button className="secondary-button" type="button" disabled={queueBusy} onClick={() => void retryFailed()}>
                    <Icon name="retry" />{activeBatch ? '重试本批失败项' : subscriptionScope ? '重试此订阅失败项' : '重试全部失败项'}
                  </button>}
                  <button className="secondary-button queue-sleep-toggle" type="button" disabled={!snapshot || queueBusy}
                    aria-pressed={Boolean(snapshot?.preventIdleSleep)}
                    aria-describedby={snapshot?.preventIdleSleep ? 'queue-sleep-status' : undefined}
                    title="下载期间暂缓系统自动休眠，屏幕仍可关闭" onClick={() => void toggleQueueControl('sleep')}>
                    <Icon name="sun" />下载时防止休眠
                    {snapshot?.preventIdleSleep && <Icon name="check" tiny />}
                  </button>
                </ActionMenu>
              </div>
            </div>
            {snapshot?.preventIdleSleep && <p id="queue-sleep-status" className="queue-sleep-status"
              data-status={snapshot.sleepRequest ?? 'waiting'} role="status">
              <Icon name={snapshot.sleepRequest === 'unavailable' ? 'alert' : 'sun'} tiny />
              {snapshot.sleepRequest === 'active' ? '已暂缓系统自动休眠，屏幕可照常关闭。' :
                snapshot.sleepRequest === 'unavailable' ? '系统未接受防休眠请求。' : '防休眠将在任务运行时生效。'}
            </p>}
            {desktop && (toolsError || missingToolNames.length > 0) && <aside className="app-notice download-tool-recovery" aria-label="下载工具检查">
              <p role={toolsError ? 'alert' : 'status'}>{toolsError ? '无法检测下载工具，可以重新检测。' :
                `未检测到 ${missingToolNames.join('、')}。${needsInstallerRecovery ? '完整安装包包含这些工具。' : '安装 yt-dlp 后即可解析链接。'}`}</p>
              <div className="download-tool-recovery-actions">
                {missingToolNames.length > 0 && <button className="secondary-button" type="button" onClick={() => {
                  setFocusSettings(needsInstallerRecovery ? 'installer' : 'engine')
                  setView('settings')
                }}>{needsInstallerRecovery ? '获取完整安装包' : '修复 yt-dlp'}</button>}
                <button className="secondary-button" type="button" disabled={checkingTools} onClick={() => void checkTools()}>
                  {checkingTools ? '正在检测…' : '重新检测'}
                </button>
              </div>
            </aside>}
            <section className="intake" aria-labelledby="intake-label" data-dragging={dragging}>
              <div className="intake-heading">
                <h2 id="intake-label">添加链接</h2>
                {desktop && <button className="batch-link" type="button" disabled={openingExternal || externalBusy}
                  onClick={() => void viewExternalLinks()}><Icon name="tray" />链接收件箱</button>}
              </div>
              <form className="link-form" onSubmit={submitLink}>
                <div className="link-composer">
                  <label className="link-field">
                    <Icon name="link" /><span className="sr-only">媒体链接</span>
                    <input ref={linkRef} type="text" inputMode="url" dir="ltr" placeholder={dragging ? '松开以添加链接' : '粘贴链接或分享文字'} title={shortcut + 'L'} aria-keyshortcuts="Meta+L Control+L" autoComplete="off" spellCheck={false} value={link} disabled={!desktop || analyzing || enqueueing} onChange={event => editLink(event.target.value)}
                      onBlur={event => { event.currentTarget.scrollLeft = 0 }} />
                  </label>
                  <button className="paste-button" type="button" title="粘贴链接" aria-label="粘贴链接" disabled={!desktop || analyzing || enqueueing} onClick={() => void pasteFromClipboard()}><Icon name="clipboard" /><span>粘贴</span></button>
                </div>
                <button className="parse-button" type="submit" disabled={!desktop || analyzing || enqueueing}>
                  {analyzing ? '正在解析…' : '解析链接'}<Icon name={analyzing ? 'clock' : 'arrow'} />
                </button>
              </form>
              {(analyzing || (hasPreparedItems && !recoveryTask)) && <div className="intake-result">
                <span role="status">
                  <Icon name={analyzing ? 'clock' : 'check'} tiny />
                  {analyzing ? retryingLinks.length ? `正在重试 ${retryingLinks.length} 条链接`
                    : parsingCount > 1 ? `正在解析 ${parsingCount} 条链接`
                      : intakeHost ? `正在读取 ${intakeHost} 的作品信息` : '正在读取作品信息'
                    : preparedCount ? `找到 ${preparedCount} 项可下载内容`
                      : latestSubmission?.scheduled ? '已预约下载' : latestSubmission ? '已加入下载队列' : '已处理这次选择'}
                </span>
                {hasPreparedItems && !recoveryTask && <div className="intake-result-actions">
                  {submittedTask ? <button className="batch-link intake-options" type="button" onClick={() => openLibraryTask(submittedTask.id)}>
                    <Icon name={submittedTask.status === 'done' ? 'video' : 'list'} tiny />
                    {submittedTask.status === 'done' ? '查看本次成品' : '查看本次下载'}
                  </button> : submittedBatch && snapshot?.downloadBatches?.[submittedBatch] &&
                    <button className="batch-link intake-options" type="button" onClick={() => {
                      const active = tasks.some(task => task.batchId === submittedBatch && task.status !== 'done')
                      openBatchTasks(submittedBatch, active ? 'queue' : 'history')
                      setFocusSearch(true)
                    }}><Icon name="list" tiny />查看本批下载</button>}
                  <button ref={optionsToggleRef} className="batch-link intake-options"
                    aria-controls="download-options" aria-expanded={showDownloadOptions} type="button"
                    onClick={event => { event.currentTarget.focus(); setOptionsCollapsed(showDownloadOptions) }}>
                    <Icon name="settings" tiny />下载选项
                  </button>
                </div>}
              </div>}
              <div className="intake-footer">
                <div className="intake-actions">
                  {hasSingleLink && <button className="batch-link" type="button"
                    disabled={!snapshot || analyzing || enqueueing}
                    title={inputPreset.preset ? '使用「' + inputPreset.preset.name + '」下载' : '使用推荐设置下载视频或音频，分轨时自动合并'}
                    onClick={() => processLink(true)}><Icon name="tray" />快速下载</button>}
                  <button className="batch-link" type="button" disabled={!desktop || analyzing || enqueueing} title={shortcut + 'Shift+L'} aria-keyshortcuts="Meta+Shift+L Control+Shift+L" onClick={() => openBatch()}><Icon name="batch" />批量添加</button>
                  <button className="batch-link" type="button" disabled={!desktop || analyzing || enqueueing}
                    title="按关键词搜索，或打开账号列表" onClick={() => setSourceSearchOpen(true)}><Icon name="search" />站内搜索</button>
                  {parkedDrafts.length > 0 && <button className="batch-link" type="button" disabled={externalBusy}
                    onClick={() => { setSwitchDraftError(''); setDraftLibraryOpen(true) }}>
                    <Icon name="list" />暂存草稿
                  </button>}
                  <button className="batch-link" type="button" disabled={!desktop || externalBusy} onClick={() => {
                    const urls = linksInText(link)
                    setExtractorCatalog({ url: urls.length === 1 ? urls[0] : undefined })
                  }}><Icon name="link" />网站支持</button>
                </div>
                {(inputWebsite || inputPreset.preset) && <p className="intake-default-preset">
                  {inputWebsite ? `${inputWebsite} 默认方案` : '默认下载方案'} <strong>{inputPreset.preset?.name ?? '推荐设置'}</strong>
                </p>}
              </div>
              {linkError && <p className="link-error" role="alert">{linkError}</p>}
              {warnings.length > 0 && <ul className="analysis-warnings" aria-label="解析提示">{warnings.map((warning, index) => <li key={index}>{warning}</li>)}</ul>}
              {loginRecovery && <div className="analysis-actions">
                {recoveryUrl && <button className="batch-link" type="button" onClick={() => void openSourcePage(recoveryUrl)}><Icon name="link" />在浏览器打开视频</button>}
                <button className="batch-link" type="button" onClick={() => void openWebsiteSettings(recoveryUrl)}><Icon name="settings" />设置网站登录状态</button>
              </div>}
              <AnalysisFailures failures={failures} urls={analysisInputs} retrying={retryingLinks}
                disabled={analyzing || enqueueing || loadingPlaylist !== null} onRetry={entries => void retryLinks(entries)}
                onSchedule={scheduleLinkRetries} onCancelScheduled={cancelLinkRetry}
                onOpen={url => void openSourcePage(url)} onSettings={editWebsiteForLink}
                onExtension={url => { setExtensionCreatorUrl(url); setFocusSettings('extension'); setView('settings') }}
                onCheckSite={(url, failure) => setExtractorCatalog({ url, failure })}
                onVideoPassword={(url, failure) => {
                  const revision = analysisRevision.current
                  setPasswordPrompt({ url, label: `第 ${failure.position} 条链接`, retry: () => {
                    if (analysisRevision.current === revision) void retryLinks([failure])
                  } })
                }}
                onWeChat={(url, failure) => {
                  setWeChatSetup({ url, failure, revision: analysisRevision.current })
                  setFocusSettings('wechat')
                  setReturnToQueueAfterSettings(true)
                  setView('settings')
                }} />
            </section>
            {savedDownloadDraft && !items.length && !failures.length && !playlists.length && !recoveryTask && <section className="external-link-notice download-draft-notice"
              aria-label="上次的下载草稿">
              <p><Icon name="list" tiny />{[
                savedDownloadDraft.items.length ? `${savedDownloadDraft.items.length} 项待入队` : '',
                savedDownloadDraft.failures.length ? `${savedDownloadDraft.failures.length} 条待重试` : '',
                savedDownloadDraft.playlists.length ? `${savedDownloadDraft.playlists.length} 个合集` : '',
                displaySchedule(savedDownloadDraft.savedAt / 1000),
              ].filter(Boolean).join(' · ')}</p>
              <div className="external-link-actions">
                <button className="secondary-button" type="button" disabled={externalBusy} onClick={restoreDownloadDraft}>恢复下载草稿</button>
                <button className="media-link-button" type="button" disabled={externalBusy} onClick={() => void finishDownloadDraft()}>清除草稿</button>
              </div>
            </section>}
            {draftError && <p className="dialog-error" role="status">{draftError}</p>}
            <PlaylistPages playlists={playlists} loading={loadingPlaylist} disabled={analyzing || enqueueing}
              onLoad={(playlist, start, end, selection) => void loadPlaylist(playlist, start, end, selection)} onStop={stopPlaylistLoad}
              onSubscribe={playlist => { setSubscriptionSource(playlist); setView('subscriptions') }}
              onExport={openPlaylistCatalog}
              onLoadSelection={loadPlaylistSelection} />
            {subscriptionBanner}
            {snapshot ? <Queue key={subscriptionScope?.id ?? 'all'} {...queueProps} {...completionProps} filter={filter} onFilter={setFilter} query={queueQuery} onQuery={setQueueQuery} queuePaused={snapshot.paused}
              libraryTaskId={libraryTaskId} onCloseLibraryTask={closeLibraryTask}
              intakeActive={analyzing || hasPreparedItems || playlists.length > 0 || failures.length > 0 || Boolean(linkError)}
              searchRef={searchRef} onReschedule={reschedule} downloadBatches={snapshot.downloadBatches} onResumeBatch={resumeDownloadBatch}
              batchScope={batchScope} onBatchScope={id => {
                if (id) setSubscriptionScope(undefined)
                else { setFilter('all'); setQueueQuery('') }
                setBatchScope(id)
              }}
              subscriptionId={subscriptionScope?.id} onApplySelection={applyQueueSelection} onApplyGuidedRetries={applyGuidedRetries} selectionLocked={queueBusy}
              onMoveTasks={setMovingTasks} onPendingUpdated={refresh} presets={availablePresets} /> :
              desktop && !snapshotError && <p className="empty-list initial-loading" role="status">正在恢复下载队列…</p>}
          </section>}
          {view === 'history' && <section>
            <div className="heading queue-heading"><h1>历史记录</h1><div className="queue-heading-actions">
              {batchResultsButton}<TaskFiles {...taskFileProps} tasks={scopedTasks.filter(task => task.status === 'done')} />
            </div></div>
            {subscriptionBanner}
            {activeBatch && <div className="queue-batch-scope">
              <span>正在查看 {activeBatch.title}</span>
              <button type="button" className="media-link-button" onClick={() => setBatchScope(undefined)}>查看全部</button>
            </div>}
            <History key={activeBatch ? batchScope : subscriptionScope?.id ?? 'all'} {...queueProps} {...completionProps} tasks={scopedTasks}
              subscriptionScoped={Boolean(subscriptionScope)} batchScoped={Boolean(activeBatch)}
              query={historyQuery} onQuery={setHistoryQuery} searchRef={searchRef}
              onExported={count => notify('已导出 ' + count + ' 项历史记录')} />
          </section>}
          {view === 'transcription' && <section>
            <div className="heading"><h1>语音转写</h1></div>
            {snapshot ? <TranscriptionPage tasks={tasks} settings={snapshot.settings.transcription}
              onConfigured={transcriptionInstalled} /> :
              desktop && !snapshotError && <p className="field-hint" role="status">正在读取转写设置…</p>}
          </section>}
          {view === 'subscriptions' && desktop && <Suspense fallback={<p className="empty-list" role="status">正在打开来源订阅…</p>}>
            <Subscriptions options={currentOptions} defaultDestination={destination} tasks={tasks} initialSource={subscriptionSource}
              onOpenTasks={openSubscriptionTasks} onOpenBatch={openBatchTasks} />
          </Suspense>}
          {view === 'settings' && <section>
            <div className="heading"><h1>设置</h1></div>
            {snapshot && <Settings initial={snapshot.settings} tools={tools} toolsError={toolsError} checkingTools={checkingTools}
              showInstallerRecovery={needsInstallerRecovery}
              extensionCreatorUrl={extensionCreatorUrl}
              aria2InstallState={aria2InstallState}
              taskNotifications={Boolean(snapshot.taskNotifications)}
              onTaskNotifications={async enabled => { await api.setTaskNotifications(enabled); await refresh() }}
              presets={availablePresets} defaultPresetId={defaultPreset?.id ?? ''} onDefaultPreset={changeDefaultPreset}
              websitePresets={websitePresets} onWebsitePreset={changeWebsitePreset}
              returnToQueue={returnToQueueAfterSettings} initialLoginSite={loginSite} initialWeChatLink={wechatSetup?.url} onCheckTools={() => void checkTools()}
              onOpenFolder={() => void openLocation()} onSave={saveSettings} onTranscriptionInstalled={transcriptionInstalled}
              onOpenExtractorCatalog={() => setExtractorCatalog({})}
              onOpenTranscription={() => setView('transcription')} />}
          </section>}
        </main>
        <Inspector key={preparedRevision} hidden={!showDownloadOptions} items={items} analyzing={analyzing} enqueueing={analyzing || enqueueing || loadingPlaylist !== null || !snapshot}
          onCollapse={() => { optionsToggleRef.current?.focus(); setOptionsCollapsed(true) }}
          {...downloadEditorContext} onEnqueue={enqueue} onOptionsChange={setCurrentOptions}
          onOpenLibraryTask={openLibraryTask}
          onVideoPassword={item => setPasswordPrompt({ url: item.url, label: item.title })}
          initialPreset={initialPreset} quickRequested={quickRequested} onQuickHandled={() => setQuickRequested(false)}
          selectionRequest={selectionRequest} recoveredUnchecked={recoveredUnchecked} restoredDraft={restoredDraft}
          onDraftChange={desktop ? captureDownloadDraft : undefined} onDraftSubmitted={desktop ? persistDownloadDraft : undefined} />
        {recoveryTask && <Inspector key={recoveryTask.task.id} hidden={!showRecoveryOptions} items={[recoveryTask.replacement ?? recoveryTask.task.item]} analyzing={false} enqueueing={enqueueing || !snapshot}
          {...downloadEditorContext}
          onVideoPassword={item => setPasswordPrompt({ url: item.url, label: item.title })}
          recovery={{ options: recoveryTask.options, destination: recoveryTask.task.destination, note: recoveryTask.note,
            replacingSource: Boolean(recoveryTask.replacement), verifyHlsRange: Boolean(recoveryTask.replacement && recoveryTask.task.options.hlsSections?.length),
            onCancel: cancelFailedTaskEdit }}
          onEnqueue={retryWithOptions} />}
      </div>
      <footer className="statusbar">
        <span><span className="status-dot" data-ready={toolsReady} />{!desktop ? '等待桌面应用' : snapshot?.paused ? '队列已暂停' : toolsReady ? '下载工具就绪' : tools || toolsError ? '检查下载工具' : '正在检查下载工具…'}</span>
        <span className="status-activity">{desktop && <TranscriptionStatus />}
          <Icon name="bars" />总下载速度 <strong>{formatSpeed(speed)}</strong></span>
      </footer>
    </div>
    {batchResultsOpen && <Suspense fallback={<p className="sr-only" role="status">正在读取批次结果…</p>}>
      <BatchResults tasks={tasks} batches={snapshot?.downloadBatches} onOpen={openBatchTasks}
        onOpenTask={openLibraryTask} onRetryTasks={runQueueSelection}
        onApplyGuidedRetries={applyGuidedRetries} onClose={() => setBatchResultsOpen(false)} />
    </Suspense>}
    {extractorCatalog && <Suspense fallback={<p className="sr-only" role="status">正在打开网站支持查询…</p>}>
      <ExtractorCatalogDialog initialUrl={extractorCatalog.url} onClose={() => setExtractorCatalog(undefined)}
        onAnalyze={url => {
          setExtractorCatalog(undefined)
          if (extractorCatalog.failure && safeWebUrl(extractorCatalog.url ?? null) === url) {
            void retryLinks([extractorCatalog.failure])
          } else {
            setLink(url)
            void analyze([url])
          }
        }} />
    </Suspense>}
    {draftLibraryOpen && <ParkedDraftDialog drafts={parkedDrafts} disabled={externalBusy}
      restoring={switchingDraft} restoreError={switchDraftError} onRestore={id => void resumeParkedDraft(id)}
      onRemove={removeParkedDrafts} onClose={() => setDraftLibraryOpen(false)} />}
    {inboxDialog && <Suspense fallback={<p className="sr-only" role="status">正在打开收件箱…</p>}>
      <ExternalLinkDialog initial={inboxDialog} disabled={externalBusy} onRemove={dismissExternalLinks} onImported={refresh}
        draftTargets={inboxDraftTargets(savedDownloadDraft, parkedDrafts)} onResumeDraft={resumeInboxDraft}
        switchingDraft={switchingDraft} draftError={switchDraftError}
        onClose={() => setInboxDialog(null)} onAnalyze={entries => void analyzeInboxLinks(entries)} />
    </Suspense>}
    {batchDraft !== null && <BatchDialog initial={batchDraft} onClose={draft => {
      if (draft) retainedBatchDraft.current = draft
      setBatchDraft(null)
    }} onRestored={prepareRestoredPlaylist} onSubmit={urls => {
      setBatchDraft(null)
      setLink(urls.length === 1 ? urls[0] : '')
      void analyze(urls)
    }} onStored={(receipt, inbox) => {
      setBatchDraft(null)
      if (inbox) {
        setSwitchDraftError('')
        setInboxDialog(inbox)
      }
      void refresh()
      const added = receipt.added ? `已存入 ${receipt.added} 条链接` : '这些链接已在收件箱'
      const duplicates = receipt.added && receipt.duplicates ? `，已有 ${receipt.duplicates} 条` : ''
      notify(added + duplicates + (inbox ? '' : '，可从「链接收件箱」继续处理。'))
    }} />}
    {sourceSearchOpen && <SourceSearch onResults={prepareSearchResults} onAccountList={url => {
      setSourceSearchOpen(false)
      setLink(url)
      void analyze([url])
    }} onClose={() => setSourceSearchOpen(false)} />}
    {playlistCatalog && <PlaylistCatalog catalog={playlistCatalog} onClose={() => setPlaylistCatalog(null)}
      onSaved={count => { setPlaylistCatalog(null); notify(`已导出 ${count} 项作品`) }} />}
    {duplicateReport && <Modal title="发现重复下载" onClose={() => { if (!enqueueing) setDuplicateReport(null) }}>
      <p className="detail-text">已加入 {duplicateReport.added} 项，跳过 {duplicateReport.skipped.length} 个重复项。
        {duplicateReport.repeat && '重新下载会另存一份。'}</p>
      <TaskPages tasks={duplicateReport.skipped} listTag="ol" listClassName="duplicate-downloads" label="重复下载条目" empty={null}
        renderTask={item => <li key={item.existingTaskId ?? mediaIdentity(item)}>
          <span><strong>{item.title}</strong><small>{item.source}{item.playlistIndex ? ' · 选集 ' + item.playlistIndex : ''}</small></span>
          {item.existingTaskId && <button type="button" className="media-link-button" disabled={enqueueing}
            aria-label={'查看已有任务 ' + item.title} onClick={() => openLibraryTask(item.existingTaskId)}>查看已有任务</button>}
        </li>} />
      {duplicateError && <p className="dialog-error" role="alert">{duplicateError}</p>}
      <div className="dialog-actions">
        <button className="secondary-button" type="button" data-autofocus disabled={enqueueing} onClick={() => setDuplicateReport(null)}>完成</button>
        {duplicateReport.repeat && <button className="primary-button" type="button" disabled={enqueueing} onClick={() => {
          const { repeat } = duplicateReport
          if (repeat) void enqueue(duplicateReport.skipped, repeat.options, repeat.preferences, true)
        }}>
          <Icon name="retry" />{enqueueing ? '正在添加…' : '重新下载重复项'}
        </button>}
      </div>
    </Modal>}
    {view !== 'queue' && libraryTaskId && <LibraryTaskDialog task={matchedTask} {...completionProps} onClose={closeLibraryTask}>
      {matchedTask && matchedTask.status !== 'done' && <div className="task-list" data-populated="true">
        <TaskCard {...queueProps} task={matchedTask} busy={busy.has(matchedTask.id)} queuePaused={snapshot?.paused}
          limitedUntil={activeSiteLimit(matchedTask, retryNow)}
          onMove={canMoveTask(matchedTask) ? () => { closeLibraryTask(); setMovingTasks([matchedTask]) } : undefined}
          onError={task => { closeLibraryTask(); queueProps.onError(task) }}
          onRestart={task => { closeLibraryTask(); openRestart(task) }} />
      </div>}
    </LibraryTaskDialog>}
    {replacementTask && <ReplacementSourceDialog task={replacementTask} onClose={() => {
      setTaskError(replacementTask)
      setReplacementTask(null)
    }} onChoose={replacement => {
      setRecoveryTask({ task: replacementTask, replacement, ...replacementSettings(replacementTask.options) })
      setReplacementTask(null)
      setView('queue')
    }} />}
    {passwordPrompt && <VideoPasswordDialog url={passwordPrompt.url} label={passwordPrompt.label}
      retry={Boolean(passwordPrompt.retry)} onClose={() => setPasswordPrompt(null)} onApplied={() => {
        setPasswordPrompt(null)
        passwordPrompt.retry?.()
      }} />}
    {websiteRecovery && <WebsiteRecoveryDialog url={websiteRecovery.url} label={websiteRecovery.label}
      field={websiteRecovery.field} taskId={websiteRecovery.target === 'task' ? websiteRecovery.id : undefined} retryAt={recoveryRetryAt}
      linkCandidates={websiteRecovery.target === 'link' ? websiteRecovery.candidates : undefined}
      initial={snapshot?.settings.connection} onClose={() => setWebsiteRecovery(undefined)} onSave={saveWebsiteRecovery} />}
    {movingTasks && <Suspense fallback={<p className="sr-only" role="status">正在打开保存位置…</p>}>
      <PendingMoveDialog tasks={movingTasks} defaultDestination={destination} onClose={() => setMovingTasks(undefined)}
        onMoved={async () => {
          setTaskError(current => current && movingTasks.some(task => task.id === current.id) ? null : current)
          await refresh()
        }} />
    </Suspense>}
    {taskError && !movingTasks && !restartTask && !passwordPrompt && !websiteRecovery && <Modal title={taskError.batchMerge ? '合并失败' : taskError.status === 'filtered' ? '筛选跳过' : '下载失败'}
      onClose={() => setTaskError(null)} closeDisabled={busy.has(taskError.id)}>
      <p className="detail-name">{taskError.item.title}</p>
      <p className="detail-text">{taskError.error || '可以重试这个任务。'}</p>
      {waitingForSite && <p className="diagnostic-recovery" role="status"><RetryTime until={taskRetryAt} /></p>}
      {taskError.status === 'failed' && <FailureDiagnostics id={taskError.id} key={taskError.id}
        options={taskError.batchMerge ? undefined : taskError.options} disabled={busy.has(taskError.id) || enqueueing}
        retryLabel={taskError.batchMerge ? '重试合并' : waitingForSite ? failedTask?.siteLimitRetryAvailable ? '到时重试' : '等待后重试' : '重试下载'} retryError={retryError}
        onRetry={() => void taskAction(taskError.id, failedTask?.siteLimitRetryAvailable ? 'retry_site_once' : 'retry')} onEdit={() => editFailedTask(taskError)}
        onRestart={canRestartTask(taskError) ? () => openRestart(taskError) : undefined}
        onMove={failedTask?.status === 'failed' && canMoveTask(failedTask) ? () => setMovingTasks([failedTask]) : undefined}
        onApply={(options, note) => editFailedTask(taskError, options, note)}
        onOpenSource={taskError.batchMerge ? undefined : () => void openSourcePage(taskError.item.url)}
        onVideoPassword={taskError.batchMerge ? undefined : () => setPasswordPrompt({
          url: taskError.item.url, label: taskError.item.title, retry: () => void taskAction(taskError.id, 'retry'),
        })}
        onReplaceSource={taskError.batchMerge || taskError.outputPath ? undefined : () => chooseReplacementSource(taskError)}
        onLoginSettings={() => editWebsiteForTask(taskError, 'login')}
        onNetworkSettings={() => editWebsiteForTask(taskError, 'network')} />}
      {taskError.status === 'filtered' && <div className="dialog-actions">
        {!taskError.outputPath && <button className="secondary-button" type="button" disabled={busy.has(taskError.id) || enqueueing}
          onClick={() => chooseReplacementSource(taskError)}><Icon name="link" tiny />更换下载链接</button>}
        <button className="primary-button" type="button" disabled={busy.has(taskError.id) || enqueueing}
          onClick={() => editFailedTask(taskError)}>调整选项后重试</button>
      </div>}
    </Modal>}
    {restartTask && <RestartDownloadDialog tasks={[restartTask]} working={busy.has(restartTask.id)} error={retryError}
      onClose={closeRestart} onConfirm={() => void taskAction(restartTask.id, 'restart_from_start')} />}
    {transcriptionTask && <TaskOutputs key={transcriptionTask.id} task={transcriptionTask} captionView={transcriptionOutput?.captionView}
      transcription={snapshot?.settings.transcription} onTranscriptionConfigured={transcriptionInstalled}
      onClose={() => setTranscriptionOutput(undefined)} downloadHistory={completionProps.downloadHistory} />}
    {toast && <div className="toast" data-error={toast.error} role={toast.error ? 'alert' : 'status'}>{toast.text}</div>}
  </BackgroundTranscriptionProvider>
}


function readBatchDraft(text: string) {
  const urls = new Set<string>()
  let invalidLine: number | null = null
  for (const [index, line] of text.split(/\r\n?|\n/).entries()) {
    if (!line.trim() || /^[0-9.、)\s]+$/.test(line)) continue
    const found = linksInText(line)
    if (!found.length) invalidLine ??= index + 1
    for (const url of found) urls.add(url)
  }
  return { urls, invalidLine }
}

type BatchDraft = { text: string; titles?: ReadonlyMap<string, string> }

function BatchDialog({ initial, onClose, onSubmit, onStored, onRestored }: {
  initial: BatchDraft
  onClose: (draft?: BatchDraft) => void
  onSubmit: (urls: string[]) => void
  onStored: (receipt: InboxImportReceipt, inbox?: ExternalLink[]) => void
  onRestored: (run: SavedPlaylistRun, remaining: BatchDraft) => void
}) {
  const [text, setText] = useState(initial.text)
  const [titles, setTitles] = useState(initial.titles)
  const [error, setError] = useState('')
  const [importing, setImporting] = useState<'links' | 'sourceInfo' | null>(null)
  const [checkingWorkbook, setCheckingWorkbook] = useState(false)
  const [workbook, setWorkbook] = useState<WorkbookPreview>()
  const [sourceInfo, setSourceInfo] = useState<SourceInfoImport>()
  const [restoring, setRestoring] = useState(false)
  const [storing, setStoring] = useState(false)
  const [importSummary, setImportSummary] = useState('')
  const busy = importing !== null || checkingWorkbook || storing
  const { urls, invalidLine } = useMemo(() => readBatchDraft(text), [text])
  const needsInbox = urls.size > batchLinkLimit

  function closeWorkbook() {
    if (workbook) void api.closeBatchWorkbook(workbook.importId).catch(() => undefined)
    setWorkbook(undefined)
  }

  function addFile(file: BatchImport) {
    const additions = file.urls.filter(url => !urls.has(url))
    const duplicates = file.duplicates + file.urls.length - additions.length
    const count = urls.size + additions.length
    const overLimit = count > inboxLinkLimit
    const added = overLimit ? 0 : additions.length
    setImportSummary(`${file.fileName} · 新增 ${added} 条，重复 ${duplicates} 条，无效 ${file.invalid} 项，忽略 ${file.ignored} 项。`)
    if (overLimit) {
      setError(`合计 ${count} 条链接。链接收件箱最多可存 ${inboxLinkLimit} 条，请减少要加入的链接。`)
    } else if (!file.urls.length) {
      setError('该文件没有可导入的 HTTP 或 HTTPS 链接。')
    } else if (added) {
      setText(previous => previous + (previous && !previous.endsWith('\n') ? '\n' : '') + additions.join('\n'))
    }
    if (!overLimit && file.titles) {
      const imported = Object.entries(file.titles)
      setTitles(previous => new Map([...imported, ...(previous ?? [])]))
    }
  }

  async function importFile(kind: 'links' | 'sourceInfo') {
    setImporting(kind)
    setError('')
    try {
      if (kind === 'sourceInfo') {
        const source = await api.importSourceInfoLinks()
        if (source) {
          closeWorkbook()
          setSourceInfo(source)
          setImportSummary('')
        }
        return
      }
      const file = await api.importBatchLinks()
      if (!file) return
      closeWorkbook()
      setSourceInfo(undefined)
      if ('importId' in file) {
        setWorkbook(file)
        setImportSummary('')
      } else addFile(file)
    } catch (failure) {
      setError(message(failure))
    } finally {
      setImporting(null)
    }
  }

  async function submit(event: FormEvent) {
    event.preventDefault()
    if (busy || workbook || sourceInfo) return
    if (invalidLine !== null) {
      setError('第 ' + invalidLine + ' 行的链接格式有误。')
      return
    }
    if (!urls.size) {
      setError('请粘贴或导入至少一条链接。')
      return
    }
    if (urls.size > inboxLinkLimit) {
      setError(`当前有 ${urls.size} 条链接。链接收件箱最多可存 ${inboxLinkLimit} 条。`)
      return
    }
    if (!needsInbox) {
      onSubmit([...urls])
      return
    }
    setError('')
    setStoring(true)
    try {
      const receipt = await api.storeExternalLinkBatch([...urls].map(url => ({ url, title: titles?.get(url) })))
      const inbox = await api.getExternalLinks().catch(() => undefined)
      onStored(receipt, inbox)
    } catch (failure) {
      setError(message(failure))
    } finally {
      setStoring(false)
    }
  }

  function close() {
    closeWorkbook()
    onClose(needsInbox ? { text, titles } : undefined)
  }

  return <Modal title="批量添加链接" onClose={close} closeDisabled={busy || restoring}>
    <form onSubmit={submit}>
      {sourceInfo ? <SourceInfoPicker source={sourceInfo}
        existing={urls} disabled={busy} onClose={() => setSourceInfo(undefined)}
        onRestoring={setRestoring} onRestored={run => onRestored(run, { text, titles })} onAdd={file => {
          setError('')
          addFile(file)
          setSourceInfo(undefined)
        }} /> : <>
        <label className="batch-field">每行粘贴一条链接
          <textarea rows={6} value={text} spellCheck={false} placeholder="https://…" aria-label="每行粘贴一条链接"
            data-autofocus disabled={busy} onChange={event => { setText(event.target.value); setError('') }} />
        </label>
        <div className="batch-import">
          <button className="secondary-button" type="button" disabled={busy} onClick={() => void importFile('links')}><Icon name="folder" />{importing === 'links' ? '正在读取…' : '导入链接文件'}</button>
          <span>可多选链接清单（TXT、CSV、M3U、M3U8）和来源快捷方式（.url、.webloc、.desktop）。Excel 请单独选择。</span>
        </div>
        <div className="batch-import">
          <button className="secondary-button" type="button" disabled={busy} onClick={() => void importFile('sourceInfo')}>
            <Icon name="folder" />{importing === 'sourceInfo' ? '正在读取来源信息…' : '导入 yt-dlp 来源信息'}
          </button>
          <span>视频或合集的 .info.json，可多选</span>
        </div>
        {workbook && <BatchWorkbookPicker key={workbook.importId} initial={workbook} existing={urls}
          onBusyChange={setCheckingWorkbook} disabled={importing !== null} onClose={closeWorkbook} onAdd={file => {
            setError('')
            addFile(file)
            closeWorkbook()
          }} />}
        {importSummary && <p className="batch-import-summary" role="status">{importSummary}</p>}
        {needsInbox && <p className="batch-import-summary" role="status">
          共 {urls.size} 条唯一链接。保存到链接收件箱后，可每批解析 {batchLinkLimit} 条。
        </p>}
        {error && <p className="dialog-error" role="alert">{error}</p>}
        <div className="dialog-actions">
          <button className="secondary-button" type="button" disabled={busy} onClick={close}>{needsInbox ? '稍后继续' : '取消'}</button>
          <button className="primary-button" type="submit" disabled={busy || Boolean(workbook)}>
            {storing ? '正在保存…' : needsInbox ? '保存到链接收件箱' : '解析链接'}
          </button>
        </div>
      </>}
    </form>
  </Modal>
}
