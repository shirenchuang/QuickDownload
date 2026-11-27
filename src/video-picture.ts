export const dynamicRangeLabels = {
  sdr: 'SDR',
  hdr: '任意 HDR',
  hdr10: 'HDR10',
  hdr10Plus: 'HDR10+',
  hlg: 'HLG',
  dolbyVision: 'Dolby Vision',
} as const

type DynamicRange = keyof typeof dynamicRangeLabels
export type VideoPicturePreference = { dynamicRange?: DynamicRange; minFps?: number; maxFps?: number; required?: boolean }

export function isDynamicRange(value: unknown): value is DynamicRange {
  return typeof value === 'string' && Object.hasOwn(dynamicRangeLabels, value)
}

function isFps(value: unknown) {
  return value === undefined || (typeof value === 'number' && value >= 1 && value <= 1000)
}

export function isValidVideoPicturePreference(value: unknown): value is VideoPicturePreference | undefined {
  if (value === undefined) return true
  if (!value || typeof value !== 'object' || Array.isArray(value)) return false
  const picture = value as VideoPicturePreference
  return (picture.dynamicRange === undefined || isDynamicRange(picture.dynamicRange)) &&
    isFps(picture.minFps) && isFps(picture.maxFps) &&
    (picture.minFps === undefined || picture.maxFps === undefined || picture.minFps <= picture.maxFps) &&
    (picture.required === undefined || typeof picture.required === 'boolean')
}

export function normalizedVideoPicturePreference(value: unknown) {
  if (!isValidVideoPicturePreference(value) || !value ||
    (value.dynamicRange === undefined && value.minFps === undefined && value.maxFps === undefined)) return undefined
  const { dynamicRange, minFps, maxFps, required } = value
  return { dynamicRange, minFps, maxFps, ...(required ? { required: true } : {}) }
}

const fpsDecimals = new Intl.NumberFormat('zh-CN', { maximumFractionDigits: 3, useGrouping: false })

export function fpsLabel(value?: number | null) {
  return value && Number.isFinite(value) && value > 0 ? fpsDecimals.format(value) + ' fps' : undefined
}

export function videoPictureLabel(preference: VideoPicturePreference) {
  const { dynamicRange, minFps, maxFps } = preference
  const range = minFps && maxFps ? `${minFps}–${maxFps} fps` :
    minFps ? `≥ ${minFps} fps` : maxFps ? `≤ ${maxFps} fps` : null
  return [dynamicRange && dynamicRangeLabels[dynamicRange], range].filter(Boolean).join(' · ')
}

export function frameRateDraft(preference?: VideoPicturePreference) {
  return { min: preference?.minFps?.toString() ?? '', max: preference?.maxFps?.toString() ?? '' }
}

export function parseFrameRateDraft(draft: { min: string; max: string }) {
  const minFps = draft.min.trim() ? Number(draft.min) : undefined
  const maxFps = draft.max.trim() ? Number(draft.max) : undefined
  const valid = /^(?:\d+(?:\.\d*)?|\.\d+)?$/
  const error = !valid.test(draft.min.trim()) || !valid.test(draft.max.trim()) || !isFps(minFps) || !isFps(maxFps) ||
    (minFps !== undefined && maxFps !== undefined && minFps > maxFps) ? '请输入 1 到 1000 fps，下限不能高于上限。' : null
  return { minFps, maxFps, error }
}
