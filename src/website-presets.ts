import { safeWebUrl } from './api'
import type { DownloadPreset } from './Presets'

export const websitePresetLabels = new Map([
  ['youtube.com', 'YouTube'],
  ['bilibili.com', '哔哩哔哩'],
  ['douyin.com', '抖音'],
  ['soundcloud.com', 'SoundCloud'],
  ['tiktok.com', 'TikTok'],
  ['vimeo.com', 'Vimeo'],
  ['channels.weixin.qq.com', '微信视频号'],
])

const aliases = new Map([
  ['youtu.be', 'youtube.com'], ['m.youtube.com', 'youtube.com'], ['music.youtube.com', 'youtube.com'],
  ['youtube-nocookie.com', 'youtube.com'], ['b23.tv', 'bilibili.com'], ['m.bilibili.com', 'bilibili.com'],
  ['space.bilibili.com', 'bilibili.com'], ['v.douyin.com', 'douyin.com'], ['m.douyin.com', 'douyin.com'],
  ['m.soundcloud.com', 'soundcloud.com'], ['on.soundcloud.com', 'soundcloud.com'], ['snd.sc', 'soundcloud.com'],
  ['vm.tiktok.com', 'tiktok.com'], ['vt.tiktok.com', 'tiktok.com'], ['player.vimeo.com', 'vimeo.com'],
])
const storageKey = 'quickdownload.website-download-presets.v1'
export const recommendedPreset = 'recommended'
export type WebsitePresets = ReadonlyMap<string, string>

export function websitePresetKey(value: string, allowDomain = false) {
  const text = value.trim()
  const href = safeWebUrl(text) ?? (allowDomain && !text.includes('://') ? safeWebUrl('https://' + text) : null)
  if (!href) return undefined
  const { hostname, port } = new URL(href)
  const host = hostname.replace(/^www\./, '').replace(/\.$/, '')
  if (!host) return undefined
  return port ? `${host}:${port}` : aliases.get(host) ?? host
}

export function readWebsitePresets(): WebsitePresets {
  try {
    const saved: unknown = JSON.parse(window.localStorage.getItem(storageKey) ?? 'null')
    if (saved && typeof saved === 'object' && !Array.isArray(saved)) {
      return new Map(Object.entries(saved).filter(([site, id]) => websitePresetKey(site, true) === site && typeof id === 'string' && id))
    }
  } catch {
    // A malformed or unavailable preference can use the global download defaults.
  }
  return new Map()
}

export function storeWebsitePresets(rules: WebsitePresets) {
  if (rules.size) window.localStorage.setItem(storageKey, JSON.stringify(Object.fromEntries(rules)))
  else window.localStorage.removeItem(storageKey)
}

export function presetForNewLinks(urls: string[], rules: WebsitePresets, presets: DownloadPreset[], defaultPresetId: string): {
  preset?: DownloadPreset
  website?: string
} {
  const website = rules.size && urls.length ? websitePresetKey(urls[0]) : undefined
  if (website && urls.every(url => websitePresetKey(url) === website)) {
    const id = rules.get(website)
    if (id === recommendedPreset) return { website }
    const preset = id ? presets.find(candidate => candidate.id === id) : undefined
    if (preset) return { preset, website }
  }
  return { preset: presets.find(preset => preset.id === defaultPresetId) }
}
