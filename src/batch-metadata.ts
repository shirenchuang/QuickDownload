import type { MediaItem, SourceResolution, VideoOrientation } from './api'
import { mediaFormatLimit } from './api'
import { videoOrientation } from './video-orientation'

export type MediaFilters = { quality: string; captions: string; live: string; orientation?: VideoOrientation }
export type MediaMatch = 'match' | 'outside' | 'unknown'
export const emptyMediaFilters: MediaFilters = { quality: '', captions: '', live: '' }

const shortEdge = ([width, height]: [number, number]) => Math.min(width, height)
const normalizeKeyword = (value: string) => value.normalize('NFKC').toLocaleLowerCase()

export function sourcePosition(item: Pick<MediaItem, 'sourceIndex' | 'playlistIndex'>) {
  return item.sourceIndex || item.playlistIndex || undefined
}

export function mediaKeywordMatcher(query: string) {
  const text = normalizeKeyword(query).trim()
  if (!text) return undefined
  const numbered = /^(?:#\s*(\d+)|第\s*(\d+)\s*项)$/.exec(text)
  if (numbered) {
    const position = Number(numbered[1] ?? numbered[2])
    return (item: MediaItem) => sourcePosition(item) === position
  }
  const terms = text.split(/\s+/)
  return (item: MediaItem) => {
    const title = normalizeKeyword(item.title)
    const author = normalizeKeyword(item.author ?? '')
    const position = String(sourcePosition(item) ?? '')
    return terms.every(term => title.includes(term) || author.includes(term) || term === position)
  }
}

export function sourceResolution(item: MediaItem): SourceResolution {
  if (item.sourceResolution) return item.sourceResolution
  // A draft created by an older version only retains the formats sent to the inspector.
  const formats = item.formats ?? []
  let dimensions: SourceResolution['dimensions']
  let shortEdgeUpperBound: number | null = !item.isFlat && formats.length > 0 && formats.length < mediaFormatLimit ? 0 : null
  for (const format of formats) {
    if (format.videoCodec === 'none' || format.extension === 'mhtml' || format.protocol === 'mhtml') continue
    const { width, height } = format
    const knownSides = [width, height].filter((side): side is number => side !== null && side > 0)
    const upperBound = knownSides.length ? Math.min(...knownSides) : null
    shortEdgeUpperBound = upperBound === null || shortEdgeUpperBound === null ? null : Math.max(shortEdgeUpperBound, upperBound)
    if (width && width > 0 && height && height > 0) {
      const candidate: [number, number] = [width, height]
      if (!dimensions || shortEdge(candidate) > shortEdge(dimensions) ||
        (shortEdge(candidate) === shortEdge(dimensions) && Math.max(...candidate) > Math.max(...dimensions))) dimensions = candidate
    }
  }
  return { dimensions, shortEdgeUpperBound }
}

export function mediaFilterMatch(item: MediaItem, filters: MediaFilters): MediaMatch {
  const checks: MediaMatch[] = []
  const audioOnly = Boolean(item.formats?.length && item.formats.every(format => format.videoCodec === 'none'))
  if (filters.quality) {
    const minimum = Number(filters.quality)
    const { dimensions, shortEdgeUpperBound } = sourceResolution(item)
    if (dimensions && shortEdge(dimensions) >= minimum) checks.push('match')
    else if (shortEdgeUpperBound !== null && shortEdgeUpperBound < minimum) checks.push('outside')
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
