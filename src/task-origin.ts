import { mediaIdentity } from './api'
import type { MediaItem, Task } from './api'

export type SubscriptionTaskView = 'queue' | 'attention' | 'history'

export function belongsToSubscription(task: Task, id?: string) {
  return id === undefined || task.subscriptionOrigins?.some(origin => origin.id === id) === true
}

export function needsTaskAttention(task: Task) {
  return task.status === 'failed' || task.status === 'limited' || task.status === 'filtered'
}

export function canMoveTask(task: Task) {
  return (task.status === 'waiting' || task.status === 'paused' || task.status === 'failed') && !task.outputPath
}

export function canRestartTask(task: Task) {
  return (task.status === 'paused' || task.status === 'failed') &&
    !task.batchMerge && task.recordingSeconds == null && !task.publishPending && !task.outputPath
}

function extractorIdentity(item: MediaItem) {
  const key = item.archiveKeys?.[0]
  const separator = key?.indexOf(' ') ?? -1
  if (!key || separator < 1 || key.startsWith('generic ')) return undefined
  return key.slice(separator + 1) === item.mediaId?.trim() ? key : undefined
}

function hasDownloadRecord(task: Task) {
  return !task.batchMerge && task.status !== 'archived' && task.status !== 'filtered'
}

type DownloadSubject = Pick<Task, 'item'> & Partial<Pick<Task, 'id' | 'batchMerge'>>

export function otherDownloads(task: DownloadSubject, tasks: Task[]) {
  if (task.batchMerge) return []
  const key = mediaIdentity(task.item)
  const extractor = extractorIdentity(task.item)
  const id = task.item.mediaId
  const candidates = tasks.filter(candidate => candidate.id !== task.id && hasDownloadRecord(candidate))
    .map(candidate => ({ candidate, sameLink: mediaIdentity(candidate.item) === key }))
  const linkIds = new Set(id ? [id] : [])
  for (const { candidate, sameLink } of candidates) {
    if (sameLink && candidate.item.mediaId) linkIds.add(candidate.item.mediaId)
  }
  return candidates.filter(({ candidate, sameLink }) => {
    const other = candidate.item
    if (extractor && extractorIdentity(other) === extractor) return true
    if (!sameLink) return false
    if (id && other.mediaId) return id === other.mediaId
    return task.item.playlistIndex == null && linkIds.size <= 1
  }).map(({ candidate }) => candidate).reverse().sort((left, right) => {
    if (left.status === 'done' && right.status === 'done') {
      return (right.completedAt ?? 0) - (left.completedAt ?? 0)
    }
    return Number(right.status === 'done') - Number(left.status === 'done')
  })
}

function downloadSourceKeys(item: MediaItem) {
  const keys = ['link:' + mediaIdentity(item)]
  const extractor = extractorIdentity(item)
  if (extractor) keys.push('media:' + extractor)
  return keys
}

export function indexCompletedDownloads(tasks: Task[]) {
  const sources = new Map<string, Task[]>()
  for (const task of tasks) {
    if (!hasDownloadRecord(task)) continue
    for (const key of downloadSourceKeys(task.item)) {
      const bucket = sources.get(key)
      if (bucket) bucket.push(task)
      else sources.set(key, [task])
    }
  }
  return (task: DownloadSubject) => otherDownloads(task, [...new Set(
    downloadSourceKeys(task.item).flatMap(key => sources.get(key) ?? []),
  )]).filter(candidate => candidate.status === 'done')
}
