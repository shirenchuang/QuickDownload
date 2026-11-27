import type { MediaItem, VideoOrientation } from './api'

export const orientationLabels: Record<VideoOrientation, string> = {
  landscape: '横屏',
  portrait: '竖屏',
  square: '方形',
}

export function videoOrientation(item: MediaItem): VideoOrientation | undefined {
  if (item.orientation) return item.orientation
  // Older entries may still have the original dimensions on their source formats.
  for (const format of item.formats ?? []) {
    const { width, height } = format
    if (format.videoCodec === 'none' || !width || !height) continue
    if (width > height) return 'landscape'
    return width < height ? 'portrait' : 'square'
  }
}
