import type { MediaItem } from './api'

const maxLiveLimit = 7 * 24 * 60 * 60
const maxScheduledAt = 253_402_300_799
const broadcastLeadSeconds = 2 * 60
export const defaultLiveCheckInterval = 30
export const minLiveCheckInterval = 5
export const maxLiveCheckInterval = 3600

export function isValidLiveLimit(value: unknown): value is number {
  return typeof value === 'number' && Number.isInteger(value) && value >= 1 && value <= maxLiveLimit
}

export function isLiveCandidate(item: MediaItem) {
  return item.liveStatus === 'is_live' || item.liveStatus === 'is_upcoming'
}

export function mayWaitForLiveStart(item: MediaItem) {
  return !['not_live', 'was_live', 'post_live'].includes(item.liveStatus ?? '')
}

export function scheduledBroadcastTime(item: MediaItem) {
  const time = item.scheduledLiveAt
  return item.liveStatus === 'is_upcoming' && time !== undefined && Number.isSafeInteger(time) &&
    time > 0 && time <= maxScheduledAt ? time : undefined
}

export function suggestedBroadcastCheckAt(startAt: number) {
  return Math.floor((startAt - broadcastLeadSeconds) / 60) * 60
}

export function isValidLiveCheckInterval(value: number) {
  return Number.isInteger(value) && value >= minLiveCheckInterval && value <= maxLiveCheckInterval
}
