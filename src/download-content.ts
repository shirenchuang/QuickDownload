import type { DownloadOptions, MediaItem } from './api'
import { audioFormats, audioRateLabel, includesPackAudio } from './audio-formats'
import { normalizedAudioPreference } from './audio-preference'
import { subtitleOutputLabel } from './subtitle-formats'
import { qualityLabel } from './ui'

export function supportsSilentVideoFallback(options: DownloadOptions) {
  return (options.mode === 'video' || (options.mode === 'pack' && options.packVideo)) &&
    !options.advanced?.formatSelector?.trim() && !includesPackAudio(options) &&
    !options.afterDownloadTranscription && !options.transcribeFallback &&
    normalizedAudioPreference(options.audioPreference)?.fallback !== 'required'
}

export function describeContent(options: DownloadOptions, item?: MediaItem) {
  const container = options.container === 'original' ? '随来源' : options.container.toUpperCase()
  const editing = options.container === 'mov' ? 'ProRes 422 LT / PCM' : options.editCompatibleMp4 ? 'H.264 / AAC' : ''
  const video = [options.advanced?.formatSelector ? '手动选轨' : qualityLabel(options.quality, options.qualityBasis === 'shortEdge' ? undefined : item),
    container, editing, options.allowSilentVideo && supportsSilentVideoFallback(options) && '没有音轨时保存画面'].filter(Boolean).join(' · ')
  const subtitles = subtitleOutputLabel(options.subtitleFormat)
  const audio = [audioFormats[options.audioFormat].label, audioRateLabel(options)].filter(Boolean).join(' · ')
  const independentAudio = includesPackAudio(options) ? '独立音轨 · ' + audio : null
  const chapters = options.advanced?.chapterSidecar ? '来源章节 ' + options.advanced.chapterSidecar.toUpperCase() : null
  switch (options.mode) {
    case 'chat': return ['回放聊天 JSON', chapters].filter(Boolean).join(' · ')
    case 'audio': return [audio, chapters].filter(Boolean).join(' · ')
    case 'subs': return [subtitles, chapters].filter(Boolean).join(' · ')
    case 'cover': return ['封面', options.advanced?.thumbnailSelection === 'all' ? '全部可用' :
      options.advanced?.thumbnailChoice ? '指定图片' : '最佳可用', options.advanced?.thumbnailFormat?.toUpperCase() ?? '原格式'].join(' · ')
    case 'pack': return [options.packVideo && video, independentAudio, options.packSubtitles && subtitles,
      options.packCover && '封面', options.packDescription && '简介', chapters].filter(Boolean).join(' · ') || '素材包'
    default: return [video, options.includeSubtitles && subtitles, options.includeCover && '封面', chapters].filter(Boolean).join(' · ')
  }
}
