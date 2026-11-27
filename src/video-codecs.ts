export const videoCodecLabels = {
  h264: 'H.264 / AVC',
  hevc: 'H.265 / HEVC',
  av1: 'AV1',
  vp9: 'VP9',
  vp8: 'VP8',
} as const

export type VideoCodec = keyof typeof videoCodecLabels
export type VideoCodecPreference = { codec: VideoCodec; required?: boolean }

export function isVideoCodec(value: unknown): value is VideoCodec {
  return typeof value === 'string' && Object.hasOwn(videoCodecLabels, value)
}

export function isValidVideoCodecPreference(value: unknown): value is VideoCodecPreference | undefined {
  return value === undefined || Boolean(value && typeof value === 'object' &&
    'codec' in value && isVideoCodec(value.codec) &&
    (!('required' in value) || value.required === undefined || typeof value.required === 'boolean'))
}

export function normalizedVideoCodecPreference(value: unknown): VideoCodecPreference | undefined {
  if (!isValidVideoCodecPreference(value) || !value) return undefined
  return { codec: value.codec, ...(value.required ? { required: true } : {}) }
}
