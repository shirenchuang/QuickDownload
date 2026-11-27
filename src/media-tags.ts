import type { AdvancedTarget } from './advanced'

export const mediaTagFields = [
  { id: 'title', label: '标题' },
  { id: 'artist', label: '作者或艺人' },
  { id: 'album', label: '专辑' },
  { id: 'albumArtist', label: '专辑作者' },
  { id: 'genre', label: '流派' },
  { id: 'date', label: '年份' },
  { id: 'track', label: '曲目编号' },
] as const

export type MediaTag = typeof mediaTagFields[number]['id']
export type MediaTags = Partial<Record<MediaTag, string>>
export const maxMediaTagLength = 160

export function availableMediaTagFields(target: AdvancedTarget) {
  if (target.kind === 'sidecars' || (target.kind === 'video' && !['mp4', 'mkv', 'webm'].includes(target.container)) ||
    (target.kind === 'audio' && (target.format === 'original' || target.format === 'best'))) return []
  return mediaTagFields.filter(field => target.kind !== 'audio' || target.format !== 'wav' || field.id !== 'albumArtist')
}

export function mediaTagsError(value: unknown) {
  if (value === undefined) return ''
  if (!value || typeof value !== 'object' || Array.isArray(value)) return '媒体标签格式无效。'
  for (const [key, raw] of Object.entries(value)) {
    const field = mediaTagFields.find(field => field.id === key)
    if (!field || typeof raw !== 'string') return '媒体标签格式无效。'
    if (/[\u0000-\u001f\u007f-\u009f\u2028\u2029]/.test(raw)) return field.label + '须为单行文字。'
    const tag = raw.trim()
    if (!tag) continue
    if (field.id === 'date') {
      if (!/^[0-9]{4}$/.test(tag) || tag === '0000') return '年份须为 0001 到 9999 之间的四位数字。'
    } else if (field.id === 'track') {
      if (!/^[0-9]+$/.test(tag) || Number(tag) < 1 || Number(tag) > 65535) return '曲目编号须为 1 到 65535 之间的整数。'
    } else if (Array.from(tag).length > maxMediaTagLength) return field.label + '最多可填 ' + maxMediaTagLength + ' 个字符。'
  }
  return ''
}

export function mediaTagSummary(tags: MediaTags) {
  return mediaTagFields.flatMap(({ id, label }) => tags[id] ? [label + ' ' + tags[id]] : []).join(' · ')
}

export function normalizedMediaTags(value: MediaTags | undefined, target: AdvancedTarget) {
  if (!value) return undefined
  const entries = availableMediaTagFields(target).flatMap(({ id }) => {
    const tag = value[id]?.trim()
    return tag ? [[id, tag] as const] : []
  })
  return entries.length > 0 ? Object.fromEntries(entries) as MediaTags : undefined
}
