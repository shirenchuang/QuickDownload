export type SizeScope = 'output' | 'source'
export type SizeLimits = { scope?: SizeScope; minKib?: number; maxKib?: number }
export type SizeResult = { scope: SizeScope; direction: 'below' | 'above'; bytes: number; limitBytes: number }

export const maxSizeKib = 1024 * 1024 * 1024

export function isValidSizeLimits(value: unknown): boolean {
  if (value === undefined) return true
  if (!value || typeof value !== 'object' || Array.isArray(value)) return false
  const { scope, minKib, maxKib } = value as SizeLimits
  const valid = (limit: unknown) => limit === undefined ||
    (typeof limit === 'number' && Number.isSafeInteger(limit) && limit >= 1 && limit <= maxSizeKib)
  return (scope === undefined || scope === 'source' || scope === 'output') &&
    valid(minKib) && valid(maxKib) && (minKib === undefined || maxKib === undefined || minKib <= maxKib)
}

export function formatSize(bytes: number): string {
  const units = ['B', 'KiB', 'MiB', 'GiB', 'TiB']
  const unit = Math.max(0, Math.min(units.length - 1, Math.floor(Math.log(bytes || 1) / Math.log(1024))))
  return `${(bytes / 1024 ** unit).toLocaleString('zh-CN', { maximumFractionDigits: 2 })} ${units[unit]}`
}
