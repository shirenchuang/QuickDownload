const fields = {
  res: { label: '短边分辨率', targets: ['360', '480', '720', '1080', '1440', '2160'], initial: '1080', unit: 'p' },
  height: { label: '视频高度', targets: ['360', '480', '720', '1080', '1440', '2160'], initial: '1080', unit: 'px' },
  fps: { label: '帧率', targets: ['24', '25', '30', '50', '59.94', '60', '120'], initial: '60', unit: 'fps' },
  size: { label: '源文件大小', targets: ['10M', '25M', '50M', '100M', '500M', '1G', '2G'], initial: '100M', unit: '' },
  br: { label: '平均码率', targets: ['500', '1000', '2000', '4000', '8000'], initial: '2000', unit: 'kbps' },
  abr: { label: '音频码率', targets: ['96', '128', '160', '192', '256', '320'], initial: '192', unit: 'kbps' },
  asr: { label: '音频采样率', targets: ['22050', '32000', '44100', '48000', '96000'], initial: '48000', unit: 'Hz' },
} as const

type Field = keyof typeof fields
type Direction = 'higher' | 'lower' | 'upTo' | 'closest'

export type SortRule = { field: Field; direction: Direction; target: string }
export const sortFields = Object.keys(fields) as Field[]
export const sortFieldInfo = fields

export const formatSortPresets = [
  { id: 'detail', label: '优先清晰画面', expression: 'res,fps', kind: 'video' },
  { id: 'motion', label: '优先高帧率', expression: 'fps,res', kind: 'video' },
  { id: 'size', label: '优先较小源文件', expression: '+size,+br,+res,+fps', kind: 'both' },
  { id: 'audio', label: '优先高音频码率', expression: 'abr,asr', kind: 'audio' },
] as const

export const sortDirections: { id: Direction; label: string }[] = [
  { id: 'higher', label: '由高到低' },
  { id: 'lower', label: '由低到高' },
  { id: 'upTo', label: '优先不高于目标' },
  { id: 'closest', label: '优先接近目标' },
]

export const hasSortTarget = (direction: Direction) => direction === 'upTo' || direction === 'closest'

export function parseFormatSort(expression?: string | null): SortRule[] | null {
  if (!expression?.trim()) return []
  const seen = new Set<Field>()
  const rules: SortRule[] = []
  for (const term of expression.split(',')) {
    const match = /^([+]?)([a-z]+)(?:([:~])(\d{1,12}(?:\.\d{1,6})?[KMG]?))?$/.exec(term.trim())
    if (!match || !Object.hasOwn(fields, match[2])) return null
    const [, ascending, fieldName, operator, target] = match
    const field = fieldName as Field
    if (seen.has(field) || (ascending && operator) || (target && field !== 'size' && /[KMG]$/.test(target))) return null
    seen.add(field)
    const direction = operator === ':' ? 'upTo' : operator === '~' ? 'closest' : ascending ? 'lower' : 'higher'
    rules.push({ field, direction, target: target ?? fields[field].initial })
  }
  return rules
}

export function writeFormatSort(rules: SortRule[]) {
  return rules.map(({ field, direction, target }) => {
    if (hasSortTarget(direction)) return field + (direction === 'upTo' ? ':' : '~') + target
    return (direction === 'lower' ? '+' : '') + field
  }).join(',') || null
}

export function formatSortTargetLabel(field: Field, target: string) {
  if (field === 'size') {
    const unit = { K: 'KiB', M: 'MiB', G: 'GiB' }[target.slice(-1)]
    return unit ? `${target.slice(0, -1)} ${unit}` : `${target} B`
  }
  return `${target} ${fields[field].unit}`
}

export function formatSortPreset(expression?: string | null) {
  return formatSortPresets.find(preset => preset.expression === expression?.trim())
}

export function describeFormatSort(expression?: string | null) {
  if (!expression?.trim()) return null
  const preset = formatSortPreset(expression)
  if (preset) return preset.label
  const rules = parseFormatSort(expression)
  return rules?.map(rule => {
    const field = fields[rule.field].label
    if (!hasSortTarget(rule.direction)) return field + (rule.direction === 'higher' ? '从高到低' : '从低到高')
    return `${field}${rule.direction === 'upTo' ? '优先不高于' : '接近'} ${formatSortTargetLabel(rule.field, rule.target)}`
  }).join(' → ') || '自定义表达式'
}
