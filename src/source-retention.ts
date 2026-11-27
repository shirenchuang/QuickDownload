import type { DownloadOptions } from './api'
import { clipRanges } from './clips'

function supportsNativeSourceRetention(options: DownloadOptions, clipping: boolean) {
  return !clipping && !options.removeRanges?.length && !options.hlsSections?.length && !options.recordLive &&
    !options.liveLimitSeconds && !options.advanced?.liveFromStart && options.advanced?.waitForVideo == null &&
    !options.advanced?.chapterFilter?.trim() && !options.advanced?.removeChapters?.trim() && !options.advanced?.sponsorRemove?.length
}

export function supportsAudioSourceRetention(options: DownloadOptions, clipping = clipRanges(options).length > 0) {
  return options.mode === 'audio' && supportsNativeSourceRetention(options, clipping)
}

export function supportsVideoSourceRetention(options: DownloadOptions, clipping = clipRanges(options).length > 0, live = false) {
  const video = options.mode === 'video' || (options.mode === 'pack' && options.packVideo)
  const editing = options.container === 'mov' || (options.container === 'mp4' && options.editCompatibleMp4 === true)
  return video && (editing || (['mp4', 'mkv', 'webm'].includes(options.container) && !live &&
    supportsNativeSourceRetention(options, clipping)))
}
