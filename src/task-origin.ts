import type { Task } from './api'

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
