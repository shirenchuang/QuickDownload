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

export function otherDownloads(task: Task, tasks: Task[]) {
  if (task.batchMerge) return []
  const key = mediaIdentity(task.item)
  const extractor = extractorIdentity(task.item)
  const id = task.item.mediaId
  return tasks.filter(candidate => {
    if (candidate.id === task.id || candidate.batchMerge || candidate.status === 'archived' || candidate.status === 'filtered') return false
    const other = candidate.item
    if (extractor && extractorIdentity(other) === extractor) return true
    if (mediaIdentity(other) !== key) return false
    if (task.item.playlistIndex != null) return Boolean(id && id === other.mediaId)
    return !id || !other.mediaId || other.mediaId === id
  }).reverse().sort((left, right) => {
    if (left.status === 'done' && right.status === 'done') {
      return (right.completedAt ?? 0) - (left.completedAt ?? 0)
    }
    return Number(right.status === 'done') - Number(left.status === 'done')
  })
}
