import type { MediaItem, VideoOrientation } from './api'
import { videoOrientation } from './video-orientation'

export type MediaFilters = { quality: string; captions: string; live: string; orientation?: VideoOrientation }
export type MediaMatch = 'match' | 'outside' | 'unknown'
export const emptyMediaFilters: MediaFilters = { quality: '', captions: '', live: '' }

export function mediaFilterMatch(item: MediaItem, filters: MediaFilters): MediaMatch {
  const checks: MediaMatch[] = []
  const audioOnly = Boolean(item.formats?.length && item.formats.every(format => format.videoCodec === 'none'))
  if (filters.quality) {
    if (item.heights.some(height => height >= Number(filters.quality))) checks.push('match')
    else if (item.isFlat) checks.push('unknown')
    else if (item.heights.length || audioOnly) checks.push('outside')
    else checks.push('unknown')
  }

  if (filters.orientation) {
    const orientation = videoOrientation(item)
    if (audioOnly) checks.push('outside')
    else checks.push(orientation === undefined ? 'unknown' : orientation === filters.orientation ? 'match' : 'outside')
  }

  if (filters.captions) {
    const manual = item.subtitles.some(track => !track.automatic)
    const automatic = item.subtitles.some(track => track.automatic)
    const available = manual || automatic
    if (filters.captions === 'none') checks.push(available ? 'outside' : item.isFlat ? 'unknown' : 'match')
    else {
      const found = filters.captions === 'manual' ? manual : filters.captions === 'automatic' ? automatic : available
      checks.push(found ? 'match' : item.isFlat ? 'unknown' : 'outside')
    }
  }

  if (filters.live) {
    const status = item.liveStatus
    if (status === 'is_live' || status === 'is_upcoming') checks.push(filters.live === 'live' ? 'match' : 'outside')
    else if (status === 'was_live') checks.push(filters.live === 'recorded' || filters.live === 'ondemand' ? 'match' : 'outside')
    else if (status === 'post_live') checks.push('outside')
    else if (status === 'not_live' || (!item.isFlat && item.duration !== null)) checks.push(filters.live === 'ondemand' ? 'match' : 'outside')
    else checks.push('unknown')
  }

  return checks.includes('outside') ? 'outside' : checks.includes('unknown') ? 'unknown' : 'match'
}
