import type { DownloadOptions } from './api'

export const audioFormats = {
  mp3: { label: 'MP3', extension: 'mp3', bitrate: true, cover: true },
  m4a: { label: 'M4A', extension: 'm4a', bitrate: true, cover: true },
  aac: { label: 'AAC · ADTS', extension: 'aac', bitrate: true, cover: false },
  opus: { label: 'Opus', extension: 'opus', bitrate: true, cover: true },
  vorbis: { label: 'Vorbis · OGG', extension: 'ogg', bitrate: true, cover: true },
  flac: { label: 'FLAC', extension: 'flac', bitrate: false, cover: true },
  alac: { label: 'ALAC · M4A', extension: 'm4a', bitrate: false, cover: true },
  wav: { label: 'WAV', extension: 'wav', bitrate: false, cover: false },
  aiff: { label: 'AIFF · PCM', extension: 'aiff', bitrate: false, cover: false },
  best: { label: '自动选择', extension: null, bitrate: false, cover: false },
  original: { label: '原始音轨', extension: 'original', bitrate: false, cover: false },
} as const

export type AudioFormat = keyof typeof audioFormats
export const audioFormatIds = Object.keys(audioFormats) as AudioFormat[]

export type AudioExportFormat = AudioFormat | 'editingWav'
export type LoudnessTarget = 'podcast' | 'broadcast'
export const loudnessLabels: Record<LoudnessTarget, string> = {
  podcast: '播客 · −16 LUFS',
  broadcast: '广播 · −23 LUFS',
}

export function isLoudnessTarget(value: unknown): value is LoudnessTarget {
  return value === 'podcast' || value === 'broadcast'
}

export function supportsLoudness(format: AudioFormat) {
  return format !== 'best' && format !== 'original'
}
export const audioExportFormats: { id: AudioExportFormat; label: string }[] = [
  { id: 'original', label: '原始音轨（保留编码）' },
  { id: 'editingWav', label: 'WAV · 48 kHz / 24 位' },
  ...audioFormatIds.filter(id => id !== 'best' && id !== 'original').map(id => ({ id, label: audioFormats[id].label })),
]

export function isAudioFormat(value: unknown): value is AudioFormat {
  return typeof value === 'string' && Object.prototype.hasOwnProperty.call(audioFormats, value)
}

export function supportsAudioQuality(format: unknown) {
  return format === 'mp3' || format === 'aac' || format === 'm4a' || format === 'vorbis'
}

export function audioQualityLabel(quality: number) {
  return `VBR ${quality}${quality === 0 ? '（最高质量）' : quality === 5 ? '（均衡）' : quality === 10 ? '（较小体积）' : ''}`
}

export function audioRateLabel({ audioFormat, bitrate, audioQuality }: Pick<DownloadOptions, 'audioFormat' | 'bitrate' | 'audioQuality'>) {
  if (audioQuality != null && supportsAudioQuality(audioFormat)) return audioQualityLabel(audioQuality)
  return audioFormats[audioFormat].bitrate ? `${bitrate} kbps` : null
}

export function includesPackAudio(options: Pick<DownloadOptions, 'mode' | 'packVideo' | 'packAudio'>) {
  return options.mode === 'pack' && options.packVideo && options.packAudio === true
}

export function activeAudioLoudness(options: Pick<DownloadOptions, 'mode' | 'packVideo' | 'packAudio' | 'audioFormat' | 'audioLoudness'>) {
  return (options.mode === 'audio' || includesPackAudio(options)) && supportsLoudness(options.audioFormat) ? options.audioLoudness : undefined
}
