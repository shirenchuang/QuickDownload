import type { ClipRange, DownloadOptions, LinkTime } from './api'

type ClipOptions = Pick<DownloadOptions, 'start' | 'end' | 'clips' | 'fastClip'>

export const MAX_CLIP_RANGES = 100

export function mergeLinkTimes(first?: LinkTime[], second?: LinkTime[]) {
  if (!first?.length) return second
  if (!second?.length) return first
  const times = new Map<string, LinkTime>()
  for (const time of [...first, ...second]) {
    times.set(time.start + ':' + time.end, time)
  }
  return [...times.values()].slice(0, MAX_CLIP_RANGES)
}

export function clipRanges(options: ClipOptions): ClipRange[] {
  if (options.clips?.length) return options.clips
  return options.start !== null && options.end !== null
    ? [{ start: options.start, end: options.end }]
    : []
}

export function clipOptions(ranges: ClipRange[], fast = false): ClipOptions {
  return {
    start: ranges.length === 1 ? ranges[0].start : null,
    end: ranges.length === 1 ? ranges[0].end : null,
    clips: ranges.length > 1 ? ranges : undefined,
    fastClip: ranges.length > 0 && fast,
  }
}

export function isValidRange(range: ClipRange) {
  return Number.isFinite(range.start) && Number.isFinite(range.end) && range.start >= 0 && range.end > range.start
}

export function validClipOptions(options: ClipOptions) {
  if (options.fastClip !== undefined && typeof options.fastClip !== 'boolean') return false
  if (options.clips !== undefined && (!Array.isArray(options.clips) ||
    options.clips.length > MAX_CLIP_RANGES || options.clips.some(range => !range || !isValidRange(range)))) return false
  if (options.clips?.length) return options.start === null && options.end === null
  if (options.start === null || options.end === null) return options.start === null && options.end === null
  return isValidRange({ start: options.start, end: options.end })
}

export function parseClipTime(value: string) {
  const text = value.trim()
  if (!/^\d+(?::[0-5]\d){0,2}(?:\.\d{1,3})?$/.test(text)) return NaN
  return text.split(':').reduce((seconds, part) => seconds * 60 + Number(part), 0)
}

export type ClipDraft = { id: number; start: string; end: string }

export function draftRanges(drafts: ClipDraft[]): ClipRange[] {
  return (drafts.length > 1 ? drafts : drafts.filter(draft => draft.start.trim() || draft.end.trim()))
    .map(draft => ({ start: parseClipTime(draft.start), end: parseClipTime(draft.end) }))
}
