import { mediaIdentity } from './api'
import type { MediaItem } from './api'

export const mediaSorts = [
  ['original', '原顺序'],
  ['title', '标题 A–Z'],
  ['titleDesc', '标题 Z–A'],
  ['shortest', '最短时长'],
  ['longest', '最长时长'],
  ['newest', '最新发布'],
  ['oldest', '最早发布'],
  ['mostViewed', '播放量从高到低'],
  ['leastViewed', '播放量从低到高'],
  ['mostLiked', '点赞量从高到低'],
  ['leastLiked', '点赞量从低到高'],
  ['mostCommented', '评论量从高到低'],
  ['leastCommented', '评论量从低到高'],
] as const

export type MediaSort = typeof mediaSorts[number][0]

export const batchOrderLabels = {
  original: '原顺序',
  reverse: '倒序',
  random: '随机顺序',
  listed: '按条目排序',
  custom: '手动顺序',
} as const

export type BatchOrder = keyof typeof batchOrderLabels

const titleOrder = new Intl.Collator(undefined, { numeric: true, sensitivity: 'base' })

export function knownDuration(item: MediaItem) {
  return item.duration != null && Number.isFinite(item.duration) && item.duration >= 0 ? item.duration : null
}

function compareKnown<T>(a: T | null, b: T | null, order: (a: T, b: T) => number) {
  if (a === null) return b === null ? 0 : 1
  if (b === null) return -1
  return order(a, b)
}

export function compareMedia(a: MediaItem, b: MediaItem, sort: MediaSort) {
  switch (sort) {
    case 'title': return titleOrder.compare(a.title, b.title)
    case 'titleDesc': return titleOrder.compare(b.title, a.title)
    case 'shortest': return compareKnown(knownDuration(a), knownDuration(b), (x, y) => x - y)
    case 'longest': return compareKnown(knownDuration(a), knownDuration(b), (x, y) => y - x)
    case 'newest': return compareKnown(a.publishedOn ?? null, b.publishedOn ?? null, (x, y) => y.localeCompare(x))
    case 'oldest': return compareKnown(a.publishedOn ?? null, b.publishedOn ?? null, (x, y) => x.localeCompare(y))
    case 'mostViewed': return compareKnown(a.viewCount ?? null, b.viewCount ?? null, (x, y) => y - x)
    case 'leastViewed': return compareKnown(a.viewCount ?? null, b.viewCount ?? null, (x, y) => x - y)
    case 'mostLiked': return compareKnown(a.likeCount ?? null, b.likeCount ?? null, (x, y) => y - x)
    case 'leastLiked': return compareKnown(a.likeCount ?? null, b.likeCount ?? null, (x, y) => x - y)
    case 'mostCommented': return compareKnown(a.commentCount ?? null, b.commentCount ?? null, (x, y) => y - x)
    case 'leastCommented': return compareKnown(a.commentCount ?? null, b.commentCount ?? null, (x, y) => x - y)
    default: return 0
  }
}

export function assignRandomRanks(items: MediaItem[], previous?: ReadonlyMap<string, number>) {
  const missing = items.map(mediaIdentity).filter(key => !previous?.has(key))
  if (previous && missing.length === 0) return previous
  const ranks = new Map(previous)
  for (const key of missing) ranks.set(key, Math.random())
  return ranks
}

export function orderBatch(items: MediaItem[], mode: BatchOrder, sort: MediaSort, ranks: ReadonlyMap<string, number>) {
  if (mode === 'original') return items
  if (mode === 'reverse') return items.slice().reverse()
  if (mode === 'listed') return items.slice().sort((a, b) => compareMedia(a, b, sort))
  const priority = (item: MediaItem) => ranks.get(mediaIdentity(item)) ?? Number.MAX_SAFE_INTEGER
  return items.slice().sort((a, b) => priority(a) - priority(b))
}
