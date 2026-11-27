import type { AudioPreference } from './api'

export const maxAudioLanguages = 6

export function normalizeAudioLanguage(value: string) {
  const code = value.trim().replaceAll('_', '-')
  return code.length <= 35 && /^[A-Za-z]{2,3}(?:-[A-Za-z0-9]{1,8})*$/.test(code) ? code.toLowerCase() : null
}

export function isValidAudioPreference(value: unknown): value is AudioPreference | undefined {
  if (value === undefined) return true
  if (value === null || typeof value !== 'object' || !('languages' in value)) return false
  const { languages } = value
  const fallback = 'fallback' in value ? value.fallback : undefined
  if (!Array.isArray(languages) || languages.length < 1 || languages.length > maxAudioLanguages ||
    (fallback !== undefined && fallback !== 'automatic' && fallback !== 'required')) return false
  const codes = languages.map(code => typeof code === 'string' ? normalizeAudioLanguage(code) : null)
  return codes.every(Boolean) && new Set(codes).size === codes.length
}

export function normalizedAudioPreference(value: AudioPreference | undefined): AudioPreference | undefined {
  if (!value || !isValidAudioPreference(value)) return undefined
  return {
    languages: value.languages.map(code => normalizeAudioLanguage(code)!),
    ...(value.fallback === 'required' ? { fallback: 'required' } : {}),
  }
}
