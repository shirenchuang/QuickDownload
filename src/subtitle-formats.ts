import type { EmbeddedSubtitleFormat, VideoContainer } from './api'

export const embeddedSubtitleFormats: { id: EmbeddedSubtitleFormat; label: string }[] = [
  { id: 'original', label: '按原轨格式（推荐）' },
  { id: 'srt', label: 'SRT' },
  { id: 'vtt', label: 'WebVTT' },
  { id: 'ass', label: 'ASS' },
]

export const subtitleFormats = [
  { id: 'srt', label: 'SRT', extension: 'srt' },
  { id: 'vtt', label: 'VTT', extension: 'vtt' },
  { id: 'ass', label: 'ASS', extension: 'ass' },
  { id: 'lrc', label: 'LRC', extension: 'lrc' },
  { id: 'txt', label: 'TXT 纯文字稿', extension: 'txt' },
  { id: 'original', label: '原格式', extension: null },
] as const

export type SubtitleFormat = typeof subtitleFormats[number]['id']
export const maxSourceSubtitleFormats = 6

export function sourceSubtitleExtension(value: unknown) {
  if (typeof value !== 'string') return undefined
  const extension = value.trim().toLowerCase()
  return extension !== 'best' && /^[a-z0-9]{1,12}$/.test(extension) ? extension : undefined
}

export function isValidSourceSubtitleFormats(value: unknown) {
  if (value === undefined) return true
  if (!Array.isArray(value) || value.length > maxSourceSubtitleFormats) return false
  const formats = value.map(sourceSubtitleExtension)
  return formats.every(Boolean) && new Set(formats).size === formats.length
}

export function normalizedSourceSubtitleFormats(values: readonly string[] | undefined): string[] | undefined {
  if (!values?.length || !isValidSourceSubtitleFormats(values)) return undefined
  return values.map(value => value.trim().toLowerCase())
}

const embeddedFormats: Record<VideoContainer, readonly SubtitleFormat[]> = {
  mp4: ['srt', 'vtt'],
  mkv: ['srt', 'vtt', 'ass'],
  webm: ['vtt'],
  mov: ['srt', 'vtt'],
  original: [],
}

export function isSubtitleFormat(value: unknown): value is SubtitleFormat {
  return typeof value === 'string' && subtitleFormats.some(format => format.id === value)
}

export function supportsEmbeddedSubtitles(container: VideoContainer, format: SubtitleFormat) {
  return embeddedFormats[container].includes(format)
}

export function subtitleEmbeddingHint(container: VideoContainer, format: SubtitleFormat) {
  if (supportsEmbeddedSubtitles(container, format)) return null
  if (container === 'original') return '选择 MP4、MKV、WebM 或 MOV 以及支持的字幕格式后可嵌入。'
  const allowed = embeddedFormats[container].map(value => value.toUpperCase()).join('、')
  return container.toUpperCase() + ' 支持嵌入 ' + allowed + '。当前格式可保存为独立字幕文件。'
}

export function subtitleExtension(format: SubtitleFormat, fallback = false) {
  if (format === 'original') return fallback ? 'srt' : null
  return format
}

export function extensionOf(fileName: string | null | undefined) {
  return fileName?.match(/\.([a-z0-9]{1,12})$/i)?.[1].toUpperCase()
}

export function subtitleOutputLabel(format: SubtitleFormat, fileNames: readonly string[] = []) {
  if (format === 'original') {
    const extensions = [...new Set(fileNames.flatMap(file => {
      const extension = extensionOf(file)
      return extension ? [extension] : []
    }))]
    return extensions.length ? '原格式字幕 · ' + extensions.join(' / ') : '原格式字幕'
  }
  return format === 'txt' ? 'TXT 文字稿' : format.toUpperCase() + ' 字幕'
}

export const originalClipSubtitleHint = '原格式字幕使用原视频时间轴。截取片段时，请选择 SRT、VTT、ASS、LRC 或 TXT，或关闭字幕导出。'
