import type { MediaItem } from './api'

const maxLiveLimit = 7 * 24 * 60 * 60

export function isValidLiveLimit(value: unknown): value is number {
  return typeof value === 'number' && Number.isInteger(value) && value >= 1 && value <= maxLiveLimit
}

export function isLiveCandidate(item: MediaItem) {
  return item.liveStatus === 'is_live' || item.liveStatus === 'is_upcoming'
}
