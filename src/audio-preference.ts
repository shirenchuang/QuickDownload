import type { AudioPreference } from './api'

export const maxAudioLanguages = 6

export function audioChannelLabel(count: number) {
  if (count === 1) return '单声道'
  if (count === 2) return '立体声'
  return `${count} 声道`
}

export function isAudioChannelCount(value: unknown): value is number {
  return typeof value === 'number' && Number.isInteger(value) && value > 0 && value <= 0xffffffff
}

export function audioPreferenceLabel(value: AudioPreference) {
  return [value.languages.join(' → '), value.channels && audioChannelLabel(value.channels)].filter(Boolean).join(' · ')
}

export function normalizeAudioLanguage(value: string) {
  const code = value.trim().replaceAll('_', '-')
  return code.length <= 35 && /^[A-Za-z]{2,3}(?:-[A-Za-z0-9]{1,8})*$/.test(code) ? code.toLowerCase() : null
}

export function isValidAudioPreference(value: unknown): value is AudioPreference | undefined {
  if (value === undefined) return true
  if (value === null || typeof value !== 'object' || !('languages' in value)) return false
  const { languages } = value
  const fallback = 'fallback' in value ? value.fallback : undefined
  const channels = 'channels' in value ? value.channels : undefined
  if (!Array.isArray(languages) || (!languages.length && channels === undefined) || languages.length > maxAudioLanguages ||
    (channels !== undefined && !isAudioChannelCount(channels)) ||
    (fallback !== undefined && fallback !== 'automatic' && fallback !== 'required')) return false
  const codes = languages.map(code => typeof code === 'string' ? normalizeAudioLanguage(code) : null)
  return codes.every(Boolean) && new Set(codes).size === codes.length
}

export function normalizedAudioPreference(value: AudioPreference | undefined): AudioPreference | undefined {
  if (!value || !isValidAudioPreference(value)) return undefined
  return {
    languages: value.languages.map(code => normalizeAudioLanguage(code)!),
    ...(value.channels === undefined ? {} : { channels: value.channels }),
    ...(value.fallback === 'required' ? { fallback: 'required' } : {}),
  }
}
