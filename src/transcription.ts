import type { AutomaticTranscriptionOptions, BatchTranscriptionProgress, Task } from './api'

export const automaticTranscriptionOutputs: Record<AutomaticTranscriptionOptions['output'], string> = {
  srt: '字幕文件 SRT',
  softMp4: '软字幕 MP4 · 兼容播放',
  soft: '软字幕 MKV · 保留原轨道',
  hard: '硬字幕视频 MP4',
  txt: '纯文字稿 TXT',
}

export const softMp4Hint = '兼容的音视频轨道会直接复制，其余 SDR 音视频可能需要重新编码。要保留 HDR、透明画面或原字幕样式，请选择 MKV。'

export const transcriptionOutputLanguages = {
  zh: '简体中文',
  bilingual: '双语（中文和原文）',
  original: '原声语言',
} as const
export type TranscriptionOutputLanguage = keyof typeof transcriptionOutputLanguages

export function transcriptionOutputLanguage(options: AutomaticTranscriptionOptions): TranscriptionOutputLanguage {
  return options.translateToChinese ? options.bilingual ? 'bilingual' : 'zh' : 'original'
}

export function transcriptionTranslationOptions(choice: TranscriptionOutputLanguage) {
  return { translateToChinese: choice !== 'original', bilingual: choice === 'bilingual' ? true : undefined }
}

export function hardCaptionProgressLabel(progress?: BatchTranscriptionProgress) {
  if (progress?.stage === 'renderCaptions') {
    return progress.percent == null ? '正在生成硬字幕视频' : `生成硬字幕 · ${progress.percent}%`
  }
}

export function automaticTranscriptionLabel(task: Task) {
  switch (task.automaticTranscription?.kind) {
    case 'running': return hardCaptionProgressLabel(task.automaticTranscriptionProgress) ?? '正在转写'
    case 'finished': return undefined
    case 'cancelled': return '转写已停止'
    case 'interrupted': return '转写已中断'
    case 'failed': return '转写失败'
    default: return task.options.afterDownloadTranscription
      ? task.status === 'done' ? '等待转写' : '下载后转写'
      : undefined
  }
}

export function isAutomaticTranscriptionResumable(task: Task) {
  const state = task.automaticTranscription?.kind
  return Boolean(task.options.afterDownloadTranscription) &&
    (state === 'failed' || state === 'interrupted' || state === 'cancelled')
}

export const captionVersionTitles = {
  transcription: '转写版本',
  translation: '字幕译文',
  combined: '字幕与转写版本',
} as const
export type CaptionVersionsView = keyof typeof captionVersionTitles

export function taskCaptionView(task: Task): CaptionVersionsView | undefined {
  const hasTranslation = Object.keys(task.subtitleTranslations ?? {}).length > 0
  if (task.transcriptionFiles?.length) return hasTranslation ? 'combined' : 'transcription'
  if (hasTranslation) return 'translation'
}

export type TranscriptionLanguage = 'auto' | 'zh' | 'en'
export type TranscriptionQuality = 'fast' | 'balanced' | 'accurate'

export type TranscriptionSetup = {
  bundledExecutable: string | null
  choices: {
    quality: TranscriptionQuality
    bytes: number
    downloadUrl: string
    installed: boolean
    partialBytes?: number
  }[]
  active: TranscriptionQuality | null
  configurationError?: string | null
  progress: { quality: TranscriptionQuality; downloaded: number; total: number; checking: boolean } | null
  downloadFailure?: { quality: TranscriptionQuality; message: string } | null
}

export type TranscriptionSettingsValue = {
  executable: string | null
  model: string | null
  language: TranscriptionLanguage
}

export const defaultTranscriptionSettings: TranscriptionSettingsValue = {
  executable: null,
  model: null,
  language: 'auto',
}

export function transcriptionConfigured(settings?: TranscriptionSettingsValue) {
  return Boolean(settings?.executable && settings.model)
}

export function isTranscribableTask(task: Task) {
  return task.status === 'done' && Boolean(task.outputPath && (
    task.batchMerge || task.options.mode === 'video' || task.options.mode === 'audio' ||
    (task.options.mode === 'pack' && task.options.packVideo)
  ))
}
