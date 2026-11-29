import { useCallback, useEffect, useRef, useState } from 'react'
import { api, batchLinkLimit, message, safeWebUrl } from './api'
import type { BatchMergeRequest, DownloadOptions, HlsSection, LinkFailure, MediaItem, ParkedDownloadDraft, PlaylistPageInfo } from './api'
import type { BatchOrder, MediaSort } from './batch-order'
import type { ClipDraft } from './clips'
import type { TrackRecipe } from './MediaDetails'

export type DownloadDraftEditor = {
  options: DownloadOptions
  unchecked: string[]
  mediaSort: MediaSort
  batchOrder: BatchOrder
  randomRanks: [string, number][]
  manualRanks: [string, number][]
  hlsChoices: [string, number[]][]
  identifiedHls: [string, HlsSection[]][]
  clips: ClipDraft[]
  removal: ClipDraft[]
  frameRates: { min: string; max: string }
  recordingDuration: string
  schedule: string | null
  destination?: string
  batchMerge: BatchMergeRequest | null
  batchFailureLimit?: number
  batchSuccess: string
  stopOnArchive: boolean
  stopOnFiltered: boolean
  chosenTrack: TrackRecipe | null
  combineTrackAudio: boolean
}

type DraftContent = {
  link: string
  urls: string[]
  items: MediaItem[]
  playlists: PlaylistPageInfo[]
  failures: LinkFailure[]
  warnings: string[]
  itemPositions: [string, number][]
  playlistPositions: [string, number][]
  editor?: DownloadDraftEditor
  inboxIds?: (number | null)[]
}

export type SavedDraft = DraftContent & { version: 1 | 2; savedAt: number }

export type InboxDraftTarget = 'active' | number

export function inboxDraftKey(id: number, url: string) {
  return id + ':' + url
}

export function inboxDraftTargets(active: SavedDraft | null, parked: ParkedDownloadDraft[]) {
  const targets = new Map<string, InboxDraftTarget>()
  for (const draft of parked) {
    for (const [id, url] of draft.inboxLinks ?? []) {
      const key = inboxDraftKey(id, url)
      if (!targets.has(key)) targets.set(key, draft.id)
    }
  }
  if (active?.inboxIds) {
    for (const [, position] of [...active.itemPositions, ...active.playlistPositions]) {
      const id = active.inboxIds[position - 1]
      const url = active.urls[position - 1]
      if (id && url) targets.set(inboxDraftKey(id, url), 'active')
    }
  }
  return targets
}

function decode(raw: string): SavedDraft {
  const value: SavedDraft = JSON.parse(raw)
  const editor = value?.editor
  if ((value?.version !== 1 && value?.version !== 2) || !Number.isFinite(value.savedAt) || typeof value.link !== 'string' ||
    !Array.isArray(value.items) || !Array.isArray(value.urls) || value.urls.length > batchLinkLimit ||
    !Array.isArray(value.playlists) || !Array.isArray(value.failures) || !Array.isArray(value.warnings) ||
    !(value.items.length || value.playlists.length || value.failures.length) ||
    !Array.isArray(value.itemPositions) || !Array.isArray(value.playlistPositions) ||
    (value.items.length > 0 && !editor) ||
    (editor && (!editor.options || !Array.isArray(editor.unchecked) || !Array.isArray(editor.randomRanks) ||
      !Array.isArray(editor.manualRanks) || !Array.isArray(editor.hlsChoices) || !Array.isArray(editor.identifiedHls) ||
      !Array.isArray(editor.clips) || !Array.isArray(editor.removal) ||
      typeof editor.frameRates?.min !== 'string' || typeof editor.frameRates?.max !== 'string'))) {
    throw new Error('无法读取上次保存的下载草稿。')
  }
  const positions = new Set<number>()
  for (const failure of value.failures) {
    const url = value.urls[failure?.position - 1]
    if (!Number.isInteger(failure?.position) || failure.position < 1 || positions.has(failure.position) ||
      typeof url !== 'string' || !safeWebUrl(url) || typeof failure.message !== 'string' ||
      (failure.scheduledRetryAt !== undefined && (!Number.isSafeInteger(failure.scheduledRetryAt) || failure.scheduledRetryAt <= 0))) {
      throw new Error('无法读取草稿中待重试的链接。')
    }
    positions.add(failure.position)
  }
  if (value.inboxIds !== undefined && (!Array.isArray(value.inboxIds) || value.inboxIds.length !== value.urls.length ||
    value.inboxIds.some(id => id !== null && (!Number.isSafeInteger(id) || id < 1)))) {
    throw new Error('无法读取草稿里的链接收件箱记录。')
  }
  return value
}

function withoutScheduledRetries(draft: SavedDraft): DraftContent {
  return { ...draft, failures: draft.failures.map(failure => ({ ...failure, scheduledRetryAt: undefined })) }
}

export function useDownloadDraft(enabled: boolean) {
  const [saved, setSaved] = useState<SavedDraft | null>(null)
  const [parked, setParked] = useState<ParkedDownloadDraft[]>([])
  const [error, setError] = useState('')
  const revision = useRef(0)
  const writer = useRef(Promise.resolve())
  const latest = useRef<SavedDraft | null>(null)
  const switching = useRef(false)
  const switchRevision = useRef(0)
  const cancelOnLoad = useRef(false)

  const save = useCallback((content: DraftContent | null) => {
    if (switching.current) return writer.current
    const version = ++revision.current
    const entry: SavedDraft | null = content && { ...content, version: 2, savedAt: Date.now() }
    latest.current = entry
    writer.current = writer.current.then(async () => {
      if (version !== revision.current) return
      try {
        await api.storeDownloadDraft(entry ? JSON.stringify(entry) : null)
        setSaved(entry)
        setError('')
      } catch (failure) {
        setError(message(failure))
      }
    })
    return writer.current
  }, [])

  const switchTo = useCallback(async (id: number | null) => {
    if (switching.current) throw new Error('正在切换下载草稿。')
    switching.current = true
    switchRevision.current++
    try {
      await writer.current
      revision.current++
      const current = latest.current
      const result = await api.switchDownloadDraft(id, current && JSON.stringify(current))
      const next = result.active ? decode(result.active) : null
      latest.current = next
      setSaved(next)
      setParked(result.parked)
      setError('')
      return { draft: next, parked: result.parked }
    } finally {
      switching.current = false
    }
  }, [])

  async function removeParked(ids: number[]) {
    switchRevision.current++
    const result = await api.removeParkedDownloadDrafts(ids)
    setParked(result.parked)
    return result.removed
  }

  useEffect(() => {
    if (!enabled) return
    let active = true
    const started = revision.current
    const initialSwitch = switchRevision.current
    void api.listParkedDownloadDrafts().then(drafts => {
      if (active && initialSwitch === switchRevision.current) setParked(drafts)
    }).catch(failure => {
      if (active && initialSwitch === switchRevision.current) setError(message(failure))
    })
    void api.readDownloadDraft().then(raw => {
      if (!active || started !== revision.current || !raw) return
      const loaded = decode(raw)
      if (cancelOnLoad.current && loaded.failures.some(failure => failure.scheduledRetryAt !== undefined)) {
        void save(withoutScheduledRetries(loaded))
        return
      }
      latest.current = loaded
      setSaved(loaded)
    }).catch(failure => {
      if (active && started === revision.current) setError(message(failure))
    })
    return () => { active = false }
  }, [enabled, save])

  const cancelScheduledRetries = useCallback(() => {
    cancelOnLoad.current = true
    const draft = latest.current
    if (draft?.failures.some(failure => failure.scheduledRetryAt !== undefined)) {
      void save(withoutScheduledRetries(draft))
    }
  }, [save])

  return { saved, parked, save, error, cancelScheduledRetries, switchTo, removeParked }
}
