import type { MissingAttachment, MissingSubtitleTrack, Task } from './api'
import { audioFormats, audioRateLabel, includesPackAudio } from './audio-formats'
import { clipRanges } from './clips'
import { describeContent } from './download-content'
import { hlsSectionLabel } from './HlsSections'
import { formatClipTime } from './MediaDetails'
import { mergeModes } from './merge-modes'
import { extensionOf, subtitleOutputLabel } from './subtitle-formats'
import { subtitleLanguageCode } from './subtitle-preference'
import { qualityLabel } from './ui'

const attachmentLabels: Record<MissingAttachment, string> = {
  subtitle: '字幕文件',
  embeddedSubtitles: '内嵌字幕',
  cover: '封面文件',
  description: '简介',
}

const languageNames = typeof Intl.DisplayNames === 'function'
  ? new Intl.DisplayNames(['zh-CN'], { type: 'language', fallback: 'none' })
  : undefined

function missingTrackName(track: MissingSubtitleTrack) {
  const code = subtitleLanguageCode(track.id)
  let name: string | undefined
  if (code) {
    try { name = languageNames?.of(code) } catch { /* Platform-specific track IDs can be opaque. */ }
  }
  return (name || track.id) + (track.automatic ? '（自动）' : '')
}

export function describeAttachments(attachments: MissingAttachment[], tracks: MissingSubtitleTrack[] = []) {
  return attachments.map(kind => {
    const languages = tracks.filter(track => kind === 'subtitle' || (kind === 'embeddedSubtitles' && !track.fileOnly))
      .map(missingTrackName)
    return attachmentLabels[kind] + (languages.length ? '（' + [...new Set(languages)].join('、') + '）' : '')
  }).join('、')
}

export function missingAttachmentNotice(missing: MissingAttachment[], tracks?: MissingSubtitleTrack[]) {
  return '保存时缺少' + describeAttachments(missing, tracks)
}

function outputExtensions(files?: string[]) {
  return [...new Set(files?.flatMap(file => {
    const suffix = extensionOf(file)
    return suffix ? [suffix] : []
  }))].join(' / ')
}

export function taskDownloadSpec(task: Pick<Task, 'options' | 'batchMerge' | 'mediaFiles' | 'audioFiles' | 'subtitleFiles' | 'attachmentRecoverySources'> & { item?: Task['item'] }) {
  if (task.batchMerge) return '合并视频 · ' + mergeModes[task.batchMerge.mode].format
  const options = task.options
  const actualFormats = outputExtensions(task.mediaFiles)
  const clips = clipRanges(options)
  const clipSuffix = options.removeRanges?.length ? ` · 移除 ${options.removeRanges.length} 段` : clips.length > 1
    ? ' · ' + clips.length + ' 个片段'
    : clips.length === 1 ? ' · ' + formatClipTime(clips[0].start) + '–' + formatClipTime(clips[0].end) : ''
  const nativeSubtitles = options.subtitleFormat === 'original' && task.subtitleFiles?.length
    ? ' · ' + subtitleOutputLabel('original', task.subtitleFiles) : ''
  const hls = hlsSectionLabel(options.hlsSections)
  const hlsSuffix = hls ? ' · ' + hls : ''
  const rate = audioRateLabel(options)
  if (options.mode === 'pack') {
    if (!options.packVideo && task.attachmentRecoverySources?.length) return describeContent(options)
    const audio = includesPackAudio(options)
      ? ' · 独立音轨' + (task.audioFiles?.length ? ' · ' + task.audioFiles.length + ' 个文件' : '') +
        ' · ' + (outputExtensions(task.audioFiles) || audioFormats[options.audioFormat].label) + (rate ? ' · ' + rate : '')
      : ''
    return '素材包' + clipSuffix + hlsSuffix + audio + nativeSubtitles
  }
  if (options.mode === 'chat') return '回放聊天 · JSON'
  if (options.mode === 'cover') return describeContent(options)
  if (options.mode === 'subs') return subtitleOutputLabel(options.subtitleFormat, task.subtitleFiles)
  if (options.mode === 'audio') {
    if (options.audioFormat === 'original') return (actualFormats ? '原始音轨 · ' + actualFormats : '原始音轨') + hlsSuffix
    if (options.audioFormat === 'best') return (actualFormats ? '自动选择 · ' + actualFormats : '自动选择') + hlsSuffix
    return [audioFormats[options.audioFormat].label, rate].filter(Boolean).join(' · ') + hlsSuffix
  }
  const quality = options.advanced?.formatSelector ? '手动选轨' : qualityLabel(options.quality, options.qualityBasis === 'shortEdge' ? undefined : task.item)
  const spec = `${quality} · ${options.container === 'original' ? actualFormats || '随来源' : options.container.toUpperCase()}`
  return spec + clipSuffix + hlsSuffix + nativeSubtitles
}

export const taskStatuses = {
  downloading: { label: '下载中', tint: 'green' },
  processing: { label: '处理中', tint: 'green', icon: 'bars' },
  waiting: { label: '等待中', tint: 'neutral', icon: 'clock' },
  paused: { label: '任务已暂停', tint: 'neutral', icon: 'pause' },
  failed: { label: '下载失败', tint: 'amber', icon: 'alert' },
  archived: { label: '归档跳过', tint: 'neutral', icon: 'check' },
  filtered: { label: '筛选跳过', tint: 'neutral', icon: 'list' },
  limited: { label: '大小不符', tint: 'amber', icon: 'alert' },
  done: { label: '已完成', tint: 'green', icon: 'check' },
} as const
