import { filenameReplacementsError, parseFilenameTemplate } from './filename-template'
import type { FilenameReplacement } from './filename-template'
import { audioFormats } from './audio-formats'
import type { AudioFormat } from './audio-formats'
import { supportsEmbeddedSubtitles } from './subtitle-formats'
import type { SubtitleFormat } from './subtitle-formats'
import { availableMediaTagFields, mediaTagsError, normalizedMediaTags } from './media-tags'
import type { MediaTags } from './media-tags'
import type { VideoContainer } from './api'

export const sponsorCategories = [
  { id: 'sponsor', label: '赞助广告', removable: true },
  { id: 'intro', label: '片头', removable: true },
  { id: 'outro', label: '片尾', removable: true },
  { id: 'selfpromo', label: '自我推广', removable: true },
  { id: 'preview', label: '预告和回顾', removable: true },
  { id: 'filler', label: '填充内容', removable: true },
  { id: 'interaction', label: '点赞与订阅提醒', removable: true },
  { id: 'music_offtopic', label: '音乐视频中的非音乐段', removable: true },
  { id: 'hook', label: '开场引子', removable: true },
  { id: 'poi_highlight', label: '精彩时刻', removable: false },
  { id: 'chapter', label: '社区章节', removable: false },
] as const

export type SponsorCategory = typeof sponsorCategories[number]['id']

export const filenameStyles = [
  { id: 'title-id', label: '标题 + 媒体 ID' },
  { id: 'media-id', label: '媒体 ID' },
  { id: 'date-title', label: '发布日期 + 标题' },
  { id: 'author-title', label: '作者 + 标题' },
  { id: 'index-title', label: '列表序号 + 标题' },
  { id: 'custom', label: '自定义模板' },
] as const

export const taskFolderStyles = [
  { id: 'title', label: '标题（重名自动编号）' },
  { id: 'index-title', label: '列表序号 + 标题' },
] as const

export const thumbnailSelections = [
  { id: 'best', label: '保存最佳封面' },
  { id: 'all', label: '保存全部可用封面' },
] as const

export const thumbnailFormats = [
  { id: 'jpg', label: 'JPG' },
  { id: 'png', label: 'PNG' },
  { id: 'webp', label: 'WebP' },
] as const

export const chapterSidecarFormats = [
  { id: 'txt', label: 'TXT 时间戳' },
  { id: 'csv', label: 'CSV 时间表' },
  { id: 'srt', label: 'SRT 章节标题字幕' },
] as const

export const formatCheckModes = [
  { id: 'selected', label: '检查选中的格式' },
  { id: 'all', label: '检查全部格式' },
  { id: 'disabled', label: '跳过可用性检查' },
] as const

export const mediaFixupModes = [
  { id: 'warn', label: '只提示问题' },
  { id: 'never', label: '关闭检查与修复' },
  { id: 'force', label: '继续任务时也尝试修复' },
] as const

export const fileTimeChoices = [
  { id: 'published', label: '来源发布日期' },
  { id: 'server', label: '服务器文件时间' },
] as const

export type AdvancedTarget = {
  kind: 'video'
  container: VideoContainer
  subtitleFormat: SubtitleFormat
  clipping: boolean
} | {
  kind: 'audio'
  format: AudioFormat
  clipping: boolean
} | {
  kind: 'sidecars'
  coverOnly?: boolean
}

export const sourceLinkFormats = [
  { id: 'url', label: 'Windows · .url' },
  { id: 'webloc', label: 'macOS · .webloc' },
  { id: 'desktop', label: 'Linux · .desktop' },
] as const

export type AdvancedOptions = {
  formatSelector: string | null
  formatSort: string | null
  formatSortForce?: boolean
  preferFreeFormats: boolean
  checkFormats: boolean
  formatCheck?: typeof formatCheckModes[number]['id'] | null
  mediaFixup?: typeof mediaFixupModes[number]['id'] | null
  audioMultistreams: boolean
  videoMultistreams: boolean
  chapterFilter: string | null
  removeChapters: string | null
  splitChapters: boolean
  embedChapters: boolean
  chapterSidecar?: typeof chapterSidecarFormats[number]['id'] | null
  embedMetadata: boolean
  tagByCollection?: boolean
  mediaTags?: MediaTags
  embedCover: boolean
  embedSubtitles: boolean
  embedInfoJson: boolean
  writeInfoJson: boolean
  writeComments: boolean
  writeDescription: boolean
  writeLink: boolean
  linkFormats?: typeof sourceLinkFormats[number]['id'][]
  filenameStyle: typeof filenameStyles[number]['id'] | null
  taskFolderStyle?: typeof taskFolderStyles[number]['id'] | null
  filenameTemplate?: string | null
  filenameReplacements?: FilenameReplacement[]
  filenameStemLimit?: number | null
  asciiFilenames?: boolean
  fileTime?: typeof fileTimeChoices[number]['id'] | null
  thumbnailSelection: typeof thumbnailSelections[number]['id'] | null
  thumbnailFormat: typeof thumbnailFormats[number]['id'] | null
  thumbnailChoice?: { mediaKey: string; id: string; signature: string }
  sponsorMark: SponsorCategory[]
  sponsorRemove: SponsorCategory[]
  liveFromStart: boolean
  waitForVideo: number | null
}

export const advancedDefaults: AdvancedOptions = {
  formatSelector: null, formatSort: null, formatSortForce: false, preferFreeFormats: false,
  checkFormats: false, formatCheck: null,
  mediaFixup: null,
  audioMultistreams: false, videoMultistreams: false,
  chapterFilter: null, removeChapters: null, splitChapters: false, embedChapters: false, chapterSidecar: null,
  embedMetadata: false, tagByCollection: false, embedCover: false, embedSubtitles: false, embedInfoJson: false,
  writeInfoJson: false, writeComments: false, writeDescription: false, writeLink: false,
  filenameStyle: null, taskFolderStyle: null, filenameTemplate: null, filenameStemLimit: null, asciiFilenames: false, fileTime: null,
  thumbnailSelection: null, thumbnailFormat: null,
  sponsorMark: [], sponsorRemove: [], liveFromStart: false, waitForVideo: null,
}

export function writesAdvancedSidecars(value?: Partial<AdvancedOptions>) {
  return Boolean(value?.writeInfoJson || value?.writeComments || value?.writeDescription || value?.writeLink || value?.thumbnailSelection || value?.chapterSidecar)
}

export function isValidAdvancedOptions(value: unknown) {
  if (value === undefined) return true
  if (!value || typeof value !== 'object' || Array.isArray(value)) return false
  const options = value as Record<string, unknown>
  if (mediaTagsError(options.mediaTags) || filenameReplacementsError(options.filenameReplacements)) return false
  const links = options.linkFormats
  if (links !== undefined && (!Array.isArray(links) || links.length > sourceLinkFormats.length ||
    new Set(links).size !== links.length || !links.every(id => sourceLinkFormats.some(option => option.id === id)))) return false
  if (options.thumbnailChoice !== undefined) {
    const choice = options.thumbnailChoice as Record<string, unknown> | null
    if (!choice || typeof choice !== 'object' || options.thumbnailSelection !== 'best' ||
      typeof choice.mediaKey !== 'string' || !choice.mediaKey || choice.mediaKey.length > 8203 ||
      typeof choice.id !== 'string' || !choice.id || choice.id.length > 128 || /[\u0000-\u001f\u007f-\u009f]/.test(choice.id) ||
      typeof choice.signature !== 'string' || !/^[a-f0-9]{64}$/.test(choice.signature)) return false
  }
  const choices = { filenameStyle: filenameStyles, thumbnailSelection: thumbnailSelections, thumbnailFormat: thumbnailFormats,
    formatCheck: formatCheckModes, mediaFixup: mediaFixupModes, fileTime: fileTimeChoices,
    taskFolderStyle: taskFolderStyles, chapterSidecar: chapterSidecarFormats }
  return Object.entries(advancedDefaults).every(([key, initial]) => {
    const option = options[key]
    if (key === 'filenameTemplate') {
      if (options.filenameStyle === 'custom') return typeof option === 'string' && !parseFilenameTemplate(option).error
      return option == null || typeof option === 'string'
    }
    if (key === 'filenameStemLimit') return option == null ||
      (typeof option === 'number' && Number.isInteger(option) && option >= 32 && option <= 160)
    if (key === 'asciiFilenames') return option === undefined || typeof option === 'boolean'
    if (key === 'formatSortForce' || key === 'tagByCollection') return option === undefined || typeof option === 'boolean'
    const available = choices[key as keyof typeof choices]
    if (available) return option == null || available.some(choice => choice.id === option)
    if (Array.isArray(initial)) return Array.isArray(option) && option.every(category => sponsorCategories.some(entry => entry.id === category))
    if (initial === null) return option === null || (key === 'waitForVideo' ? typeof option === 'number' && Number.isFinite(option) : typeof option === 'string')
    return typeof initial === typeof option
  })
}

export function advancedCapabilities(value: AdvancedOptions, target: AdvancedTarget) {
  const media = target.kind !== 'sidecars'
  const video = target.kind === 'video'
  const clipping = media && target.clipping
  const chapterSelection = video && !clipping && Boolean(value.chapterFilter?.trim())
  const editingChapters = media && !clipping && !chapterSelection
  return {
    media,
    video,
    clipping,
    editingChapters,
    multiTrack: video && Boolean(value.formatSelector?.trim()),
    cover: video ? target.container === 'mp4' || target.container === 'mkv' :
      target.kind === 'audio' && audioFormats[target.format].cover,
    subtitles: video && !clipping && !chapterSelection && supportsEmbeddedSubtitles(target.container, target.subtitleFormat),
    infoAttachment: video && target.container === 'mkv',
  }
}

// Apply the selected target when sending options, including presets created in another mode.
export function advancedOptionsForTarget(value: Partial<AdvancedOptions> | undefined, target: AdvancedTarget): AdvancedOptions {
  const options = { ...advancedDefaults, ...value }
  const allowed = advancedCapabilities(options, target)
  const coverOnly = target.kind === 'sidecars' && target.coverOnly
  const formatSort = allowed.media ? options.formatSort?.trim() || null : null
  return {
    ...options,
    filenameTemplate: options.filenameStyle === 'custom' ? options.filenameTemplate : null,
    thumbnailFormat: options.thumbnailSelection ? options.thumbnailFormat : null,
    thumbnailChoice: options.thumbnailSelection === 'best' ? options.thumbnailChoice : undefined,
    writeInfoJson: !coverOnly && options.writeInfoJson,
    writeComments: !coverOnly && options.writeComments,
    writeDescription: !coverOnly && options.writeDescription,
    writeLink: !coverOnly && options.writeLink,
    chapterSidecar: coverOnly ? null : options.chapterSidecar,
    linkFormats: !coverOnly && options.writeLink && options.linkFormats?.length ? options.linkFormats : undefined,
    formatSelector: allowed.media ? options.formatSelector?.trim() || null : null,
    formatSort,
    formatSortForce: Boolean(formatSort) && options.formatSortForce === true,
    preferFreeFormats: allowed.media && options.preferFreeFormats,
    checkFormats: false,
    formatCheck: allowed.media ? options.formatCheck ?? (options.checkFormats ? 'selected' : null) : null,
    mediaFixup: allowed.media ? options.mediaFixup ?? null : null,
    audioMultistreams: allowed.multiTrack && options.audioMultistreams,
    videoMultistreams: allowed.multiTrack && options.videoMultistreams,
    chapterFilter: allowed.video && !allowed.clipping ? options.chapterFilter?.trim() || null : null,
    removeChapters: allowed.video && allowed.editingChapters ? options.removeChapters?.trim() || null : null,
    splitChapters: allowed.editingChapters && options.splitChapters,
    embedChapters: allowed.media && options.embedChapters,
    embedMetadata: allowed.media && options.embedMetadata,
    tagByCollection: options.embedMetadata && options.tagByCollection === true && availableMediaTagFields(target).length > 0,
    mediaTags: allowed.media && options.embedMetadata ? normalizedMediaTags(options.mediaTags, target) : undefined,
    embedCover: allowed.cover && options.embedCover,
    embedSubtitles: allowed.subtitles && options.embedSubtitles,
    embedInfoJson: allowed.infoAttachment && options.embedInfoJson,
    sponsorMark: allowed.media ? options.sponsorMark : [],
    sponsorRemove: allowed.editingChapters ? options.sponsorRemove : [],
    liveFromStart: allowed.media && !allowed.clipping && options.liveFromStart,
    waitForVideo: allowed.media && !allowed.clipping ? options.waitForVideo : null,
  }
}
