/// <reference types="vite/client" />
import type { Subtitle, SubtitlePreference } from './api'
import { isValidAudioPreference, normalizeAudioLanguage } from './audio-preference'
import languageCodes from '../src-tauri/src/model/audio_language_codes.txt?raw'

const aliases = new Map(languageCodes.split(/\r?\n/).flatMap(line => {
  if (!line || line.startsWith('#')) return []
  const codes = line.trim().split(/\s+/)
  return codes.map(code => [code, codes[0]] as const)
}))

export const subtitleSelectionModes = [
  { id: 'first', label: '只保存首个匹配语种' },
  { id: 'each', label: '保存每个有匹配的语种' },
  { id: 'requireAll', label: '语种齐全时才保存来源字幕' },
] as const

export function normalizeSubtitleLanguage(value: string) {
  const code = normalizeAudioLanguage(value)
  if (!code) return null
  const primary = code.split('-')[0]
  return (aliases.get(primary) ?? primary) + code.slice(primary.length)
}

export function isValidSubtitlePreference(value: unknown): value is SubtitlePreference | undefined {
  if (!isValidAudioPreference(value)) return false
  if (value === undefined) return true
  return value.languages.length > 0 &&
    (!('manualOnly' in value) || typeof value.manualOnly === 'boolean' || value.manualOnly === undefined) &&
    (!('mode' in value) || value.mode === undefined || subtitleSelectionModes.some(mode => mode.id === value.mode)) &&
    new Set(value.languages.map(normalizeSubtitleLanguage)).size === value.languages.length
}

export function normalizedSubtitlePreference(value?: SubtitlePreference): SubtitlePreference | undefined {
  if (!value || !isValidSubtitlePreference(value)) return undefined
  return {
    languages: value.languages.map(code => normalizeSubtitleLanguage(code)!),
    ...(value.fallback === 'required' || value.mode === 'requireAll' ? { fallback: 'required' } : {}),
    ...(value.manualOnly ? { manualOnly: true } : {}),
    ...(value.mode && value.mode !== 'first' ? { mode: value.mode } : {}),
  }
}

export function subtitleLanguageCode(id: string) {
  return normalizeSubtitleLanguage(id.toLowerCase().replaceAll('_', '-').replace(/^ai-/, '').replace(/-orig$/, ''))
}

export function preferredSubtitles(tracks: Subtitle[], preference: SubtitlePreference): Subtitle[] {
  const available = tracks.filter(track => track.id !== 'live_chat' && (!preference.manualOnly || !track.automatic))
  const coded = available.map(track => ({ track, code: subtitleLanguageCode(track.id) }))
  const used = new Set<string>()
  const languages = preference.languages.flatMap(language => normalizeSubtitleLanguage(language) ?? [])
  function best(preferred: string) {
    const matching = coded.filter(({ track, code }) => !used.has(track.id) && (code === preferred || code?.startsWith(preferred + '-')))
    return (matching.find(({ track, code }) => !track.automatic && code === preferred) ??
      matching.find(({ track }) => !track.automatic) ??
      matching.find(({ code }) => code === preferred) ??
      matching[0])?.track
  }
  if (preference.mode === 'each' || preference.mode === 'requireAll') {
    const selected: (Subtitle | undefined)[] = new Array(languages.length)
    const order = languages.map((language, index) => ({ language, index })).sort((a, b) => b.language.length - a.language.length)
    for (const { language, index } of order) {
      const track = best(language)
      if (track) {
        used.add(track.id)
        selected[index] = track
      }
    }
    const matches = selected.filter((track): track is Subtitle => track !== undefined)
    if (preference.mode === 'requireAll') return matches.length === preference.languages.length ? matches : []
    if (matches.length) return matches
  } else {
    for (const language of languages) {
      const track = best(language)
      if (track) return [track]
    }
  }
  const fallback = available.find(track => !track.automatic) ?? available[0]
  return preference.fallback !== 'required' && fallback ? [fallback] : []
}
