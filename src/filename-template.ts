import type { MediaItem } from './api'
import type { AdvancedOptions } from './advanced'

export type FilenamePreviewContext = {
  item?: MediaItem
  quality: number | null
  extension: string
}

export const filenameMatchPositions = [
  { id: 'anywhere', label: '任意位置' },
  { id: 'prefix', label: '仅开头' },
  { id: 'suffix', label: '仅结尾' },
] as const

export type FilenameReplacement = {
  find: string
  replacement: string
  position?: typeof filenameMatchPositions[number]['id']
}

export const maxFilenameReplacements = 8
export const maxFilenameRuleText = 120

export function filenameReplacementsError(value: unknown) {
  if (value === undefined) return
  if (!Array.isArray(value) || value.length > maxFilenameReplacements) return `最多可设置 ${maxFilenameReplacements} 条文件名清理规则。`
  for (const [index, rule] of value.entries()) {
    if (!rule || typeof rule !== 'object' || Object.keys(rule).some(key => !['find', 'replacement', 'position'].includes(key)) ||
      (rule.position !== undefined && !filenameMatchPositions.some(position => position.id === rule.position))) {
      return `第 ${index + 1} 条文件名清理规则无效。`
    }
    if (rule.find === '') return `第 ${index + 1} 条规则需要填写查找文字。`
    if ([rule.find, rule.replacement].some(text => typeof text !== 'string' || [...text].length > maxFilenameRuleText || /[\u0000-\u001f\u007f-\u009f]/u.test(text))) {
      return `第 ${index + 1} 条规则的查找和替换文字各须为 ${maxFilenameRuleText} 字符以内的单行文字。`
    }
  }
}

const filenameStyleTemplates = {
  'title-id': '{title} [{id}]',
  'media-id': '{id}',
  'date-title': '{date} - {title}',
  'author-title': '{author} - {title}',
  'index-title': '{index} - {title}',
} satisfies Record<Exclude<AdvancedOptions['filenameStyle'], null | 'custom'>, string>

export function selectedFilenameTemplate(options: Pick<AdvancedOptions, 'filenameStyle' | 'filenameTemplate'>) {
  return parseFilenameTemplate(options.filenameStyle === 'custom' ? options.filenameTemplate :
    options.filenameStyle ? filenameStyleTemplates[options.filenameStyle] : '{title}')
}

export const filenameFields = [
  ['title', '标题'],
  ['author', '作者'],
  ['id', '媒体 ID'],
  ['date', '发布日期'],
  ['index', '列表序号'],
  ['site', '来源网站'],
  ['playlist', '合集名称'],
  ['resolution', '分辨率'],
  ['format', '轨道 ID'],
] as const

type Field = typeof filenameFields[number][0]
type Part = { literal: string } | { field: Field }
type ParsedTemplate = { parts: Part[]; error?: undefined } | { error: string; parts?: undefined }

export function parseFilenameTemplate(value?: string | null): ParsedTemplate {
  const original = value?.trim() ?? ''
  if ([...original].length > 240 || /[<>:"/\\|?*\u0000-\u001f\u007f-\u009f]/u.test(original)) {
    return { error: '请使用 240 字符以内的单行名称，避免目录分隔符或文件名保留字符。' }
  }
  let rest = original.endsWith('.{ext}') ? original.slice(0, -6).trimEnd() : original
  if (rest === '' || rest === '.' || rest === '..') return { error: '请填写文件名模板。' }
  const parts: Part[] = []
  while (rest) {
    if (rest.startsWith('{{') || rest.startsWith('}}')) {
      parts.push({ literal: rest[0] })
      rest = rest.slice(2)
    } else if (rest.startsWith('{')) {
      const end = rest.indexOf('}')
      if (end < 0) return { error: '请配对文件名字段的花括号。' }
      const field = rest.slice(1, end)
      const known = filenameFields.find(([id]) => id === field)
      if (!known) return { error: `未知文件名字段 {${field}}。` }
      parts.push({ field: known[0] })
      rest = rest.slice(end + 1)
    } else if (rest.startsWith('}')) {
      return { error: '请配对文件名字段的花括号。' }
    } else {
      const end = rest.search(/[{}]/)
      parts.push({ literal: end < 0 ? rest : rest.slice(0, end) })
      rest = end < 0 ? '' : rest.slice(end)
    }
  }
  return { parts }
}

const encoder = new TextEncoder()
const decoder = new TextDecoder()

function limitBytes(value: string, max: number) {
  const bytes = encoder.encode(value)
  let end = Math.min(bytes.length, max)
  while (end < bytes.length && (bytes[end] & 0xc0) === 0x80) end--
  return decoder.decode(bytes.subarray(0, end))
}

export function previewFilename(parts: Part[], context: FilenamePreviewContext & {
  formatSelector: string | null
  chapterFilter: string | null
  stemLimit?: number | null
  style: AdvancedOptions['filenameStyle']
  replacements?: FilenameReplacement[]
}) {
  const { item, extension, quality, formatSelector, chapterFilter, stemLimit, replacements = [], style } = context
  const format = item?.formats?.find(format => format.id === formatSelector) ??
    item?.formats?.find(format => format.extension === extension &&
      (format.height == null || quality == null || format.height <= quality))
  const index = item?.sourceIndex ?? item?.playlistIndex
  const fields: Record<Field, string> = {
    title: item?.title === '未命名媒体' ? item.mediaId || '素材' : item?.title || item?.mediaId || '素材',
    author: item?.creator || item?.author || '未知作者',
    id: item?.mediaId || '素材',
    date: (style === 'date-title' ? item?.publishedOn?.replaceAll('-', '') : item?.publishedOn) || '未知日期',
    index: index == null ? '单条' : String(index).padStart(5, '0'),
    site: item?.source || '未知来源',
    playlist: item?.playlistTitle || '单条',
    resolution: format?.width && format.height ? `${format.width}x${format.height}` :
      format?.height ? `${format.height}p` : format?.videoCodec === 'none' ? 'audio only' : '未知分辨率',
    format: format?.id || '未知轨道',
  }
  let stem = parts.map(part => 'literal' in part ? part.literal : fields[part.field]).join('')
  for (const rule of replacements) {
    const { find, replacement, position } = rule
    if (position === 'prefix') {
      if (stem.startsWith(find)) stem = replacement + stem.slice(find.length)
    } else if (position === 'suffix') {
      if (stem.endsWith(find)) stem = stem.slice(0, -find.length) + replacement
    } else {
      // Match the engine's bound on expansion and keep replacement characters literal.
      if ([...replacement].length > [...find].length) stem = [...stem].slice(0, 4096).join('')
      stem = stem.replaceAll(find, () => replacement)
    }
  }
  stem = stem
    .replace(/[<>:"/\\|?*\u0000-\u001f\u007f-\u009f]/gu, '_')
    .replace(/^[\s.]+/u, '_').replace(/[\s.]+$/u, '')
    .replace(/^(?=(?:CON|PRN|AUX|NUL|CONIN\$|CONOUT\$|COM[1-9¹²³]|LPT[1-9¹²³]) *(?:\.|$))/iu, '_')
  const chapters = Boolean(chapterFilter?.trim())
  const track = Boolean(formatSelector?.trim())
  const budget = chapters ? track ? 80 : 104 : track ? 125 : 160
  stem = limitBytes(stem || '素材', Math.min(budget, stemLimit ?? budget))
  if (chapters) stem += ' - 001 ' + limitBytes(item?.chapters?.[0]?.title || '章节标题', track ? 36 : 48)
  if (track) stem += ' [' + limitBytes(fields.format, 30) + ']'
  return stem + '.' + extension
}
