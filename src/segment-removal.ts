import type { ClipRange, MediaItem } from './api'
import { isValidRange, MAX_CLIP_RANGES } from './clips'

export function normalizeRemoval(ranges: ClipRange[]): ClipRange[] {
  const merged: ClipRange[] = []
  for (const range of [...ranges].sort((a, b) => a.start - b.start)) {
    const previous = merged.at(-1)
    if (previous && range.start <= previous.end) previous.end = Math.max(previous.end, range.end)
    else merged.push({ ...range })
  }
  return merged
}

export function validRemovalRanges(ranges: unknown): ranges is ClipRange[] | undefined {
  return ranges === undefined || (Array.isArray(ranges) && ranges.length <= MAX_CLIP_RANGES &&
    ranges.every(range => range && isValidRange(range)))
}

export function removalDuration(ranges: ClipRange[], source: number) {
  return source - ranges.reduce((total, range) => total + Math.min(source, range.end) - range.start, 0)
}

export function removalBoundsError(ranges: ClipRange[], selected: MediaItem[]) {
  for (const item of selected) {
    const duration = item.duration
    if (duration === null || !Number.isFinite(duration) || duration <= 0) continue
    if (ranges.some(range => range.end > duration + 0.001 || range.start >= duration)) {
      return `「${item.title}」的移除时间超过来源视频时长。`
    }
    if (removalDuration(ranges, duration) < 0.001) {
      return `「${item.title}」需要至少保留一段视频。`
    }
  }
  return null
}
