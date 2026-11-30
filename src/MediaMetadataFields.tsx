import type { MediaAvailability, MediaItem, VideoOrientation } from './api'
import { formatViewCount, qualityLabel } from './ui'
import { orientationLabels } from './video-orientation'

export type MediaMetadataRules = {
  minViews?: number; maxViews?: number
  minLikes?: number; maxLikes?: number
  minComments?: number; maxComments?: number
  licenseContains?: string
  skipRestricted?: boolean
}

const availabilityLabels: Record<MediaAvailability, string> = {
  public: '公开', unlisted: '不公开列出', private: '私密', needsAuth: '需要登录',
  subscriberOnly: '仅订阅者', premiumOnly: '需付费权限',
}

export function sourceAvailabilityLabel(availability?: MediaAvailability) {
  return availability && Object.hasOwn(availabilityLabels, availability) ? availabilityLabels[availability] : undefined
}

export function isRestrictedAvailability(availability?: MediaAvailability) {
  return Boolean(sourceAvailabilityLabel(availability) && availability !== 'public' && availability !== 'unlisted')
}

export const metadataCounts = [
  { field: 'viewCount', label: '播放量', min: 'minViews', max: 'maxViews' },
  { field: 'likeCount', label: '点赞量', min: 'minLikes', max: 'maxLikes' },
  { field: 'commentCount', label: '评论量', min: 'minComments', max: 'maxComments' },
] as const

export function optionalNumber(input: HTMLInputElement) {
  return input.value || input.validity.badInput ? input.valueAsNumber : undefined
}

export function trimMetadataKeyword(term?: string) {
  return term?.replace(/^\p{White_Space}+|\p{White_Space}+$/gu, '') || undefined
}

export function metadataRuleError(rules: MediaMetadataRules) {
  if (rules.skipRestricted !== undefined && typeof rules.skipRestricted !== 'boolean') {
    return '请选择是否跳过来源标注为受限的作品。'
  }
  for (const { label, min, max } of metadataCounts) {
    const lower = rules[min]
    const upper = rules[max]
    if ([lower, upper].some(value => value !== undefined && (!Number.isSafeInteger(value) || value < 0))) {
      return `${label}须为 0 或正整数。`
    }
    if (lower !== undefined && upper !== undefined && lower > upper) return `最小${label}不能超过最大${label}。`
  }
  const keyword = rules.licenseContains
  return keyword !== undefined && (typeof keyword !== 'string' || /\p{Cc}/u.test(keyword) ||
    [...(trimMetadataKeyword(keyword) ?? '')].length > 80) ? '许可关键词须为 80 字符以内的单行文字。' : ''
}

export function normalizeMetadataRules(rules: MediaMetadataRules): MediaMetadataRules {
  return {
    minViews: rules.minViews, maxViews: rules.maxViews,
    minLikes: rules.minLikes, maxLikes: rules.maxLikes,
    minComments: rules.minComments, maxComments: rules.maxComments,
    licenseContains: trimMetadataKeyword(rules.licenseContains),
    skipRestricted: rules.skipRestricted === true ? true : undefined,
  }
}

export function metadataMatcher(rules: MediaMetadataRules) {
  const counts = metadataCounts.filter(({ min, max }) => rules[min] !== undefined || rules[max] !== undefined)
  const license = trimMetadataKeyword(rules.licenseContains)?.toLowerCase()
  return (item: MediaItem) => {
    if (rules.skipRestricted && isRestrictedAvailability(item.availability)) return 'outside'
    const declaredLicense = item.license?.trim()
    if (license && declaredLicense && !declaredLicense.toLowerCase().includes(license)) return 'outside'
    let missing = false
    for (const { field, min, max } of counts) {
      const value = item[field]
      const lower = rules[min]
      const upper = rules[max]
      if (value == null) missing = true
      else if ((lower !== undefined && value < lower) || (upper !== undefined && value > upper)) return 'outside'
    }
    if (license && !declaredLicense) return 'unknownLicense'
    return missing ? 'unknown' : 'match'
  }
}

export function mediaCountLabels(item: Pick<MediaItem, 'viewCount' | 'likeCount' | 'commentCount'>) {
  const labels: string[] = []
  if (item.viewCount != null) labels.push(formatViewCount(item.viewCount))
  if (item.likeCount != null) labels.push(`${item.likeCount.toLocaleString('zh-CN')} 次点赞`)
  if (item.commentCount != null) labels.push(`${item.commentCount.toLocaleString('zh-CN')} 条评论`)
  return labels
}

export function MetadataCountFields({ field, rules, onChange }: {
  field: typeof metadataCounts[number]
  rules: MediaMetadataRules
  onChange: (rules: MediaMetadataRules) => void
}) {
  return <>{([[field.min, '最小'], [field.max, '最大']] as const).map(([key, bound]) => <label key={key}>
    {bound}{field.label}
    <input type="number" min={0} max={Number.MAX_SAFE_INTEGER} step={1} placeholder="不限"
      value={Number.isNaN(rules[key]) ? '' : rules[key] ?? ''}
      onChange={event => onChange({ ...normalizeMetadataRules(rules), licenseContains: rules.licenseContains,
        [key]: optionalNumber(event.currentTarget) })} />
  </label>)}</>
}

export function MetadataLicenseField({ rules, onChange }: {
  rules: MediaMetadataRules
  onChange: (rules: MediaMetadataRules) => void
}) {
  return <label>来源标注许可包含
    <input type="text" value={rules.licenseContains ?? ''} placeholder="例如 Creative Commons" maxLength={160}
      onChange={event => onChange({ ...normalizeMetadataRules(rules), licenseContains: event.currentTarget.value || undefined })} />
  </label>
}

export function MetadataAccessField({ checked, onChange, label = '跳过来源标注为受限的作品' }: {
  checked?: boolean
  onChange: (checked: boolean) => void
  label?: string
}) {
  return <label className="checkline">
    <input type="checkbox" checked={checked === true} onChange={event => onChange(event.currentTarget.checked)} />
    {label}
  </label>
}

export function VideoOrientationField({ value, onChange }: {
  value?: VideoOrientation
  onChange: (value?: VideoOrientation) => void
}) {
  return <label>画面方向
    <select value={value ?? ''} onChange={event => onChange((event.currentTarget.value || undefined) as VideoOrientation | undefined)}>
      <option value="">不限</option>
      {Object.entries(orientationLabels).map(([key, label]) => <option key={key} value={key}>{label}</option>)}
    </select>
  </label>
}

const sourceResolutionFloors = [360, 480, 720, 1080, 1440, 2160, 4320]

export function isSourceResolutionFloor(value: unknown) {
  return value === undefined || (typeof value === 'number' && sourceResolutionFloors.includes(value))
}

export function SourceResolutionField({ value, onChange, describedBy }: {
  value?: number
  onChange: (value?: number) => void
  describedBy?: string
}) {
  return <label>最低来源分辨率
    <select aria-describedby={describedBy} value={value ?? ''} onChange={event => {
      const selected = event.currentTarget.value
      onChange(selected ? Number(selected) : undefined)
    }}>
      <option value="">不限</option>
      {sourceResolutionFloors.map(edge => <option key={edge} value={edge}>{qualityLabel(edge)}</option>)}
    </select>
  </label>
}
