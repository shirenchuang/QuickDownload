export const cookieBrowsers = [
  ['chrome', 'Google Chrome'],
  ['edge', 'Microsoft Edge'],
  ['firefox', 'Mozilla Firefox'],
  ['safari', 'Safari'],
  ['chromium', 'Chromium'],
  ['brave', 'Brave'],
  ['opera', 'Opera'],
  ['vivaldi', 'Vivaldi'],
  ['whale', 'Whale'],
] as const

export type CookieBrowser = typeof cookieBrowsers[number][0]
export type SiteLogin = { mode: 'anonymous' } |
  { mode: 'browser'; browser: CookieBrowser; profile?: string } |
  { mode: 'file'; path: string } |
  { mode: 'netrc'; path: string }
export type SiteNetwork = { mode: 'system' } | { mode: 'direct' } | { mode: 'proxy'; url: string }
export type WebsiteSetting = { kind: 'login'; value: SiteLogin | null } | { kind: 'network'; value: SiteNetwork | null }
export type SiteRequestHeaders = { referer?: string; userAgent?: string }
export type IpFamily = 'automatic' | 'ipv4' | 'ipv6'

export const youtubeMetadataLanguages = [
  ['zh-CN', '简体中文'],
  ['zh-TW', '繁体中文'],
  ['en', '英语'],
  ['ja', '日语'],
  ['ko', '韩语'],
  ['es', '西班牙语'],
] as const

export type YoutubeMetadataLanguage = typeof youtubeMetadataLanguages[number][0]

export type Connection = {
  proxy: string | null
  direct: boolean
  ipFamily?: IpFamily
  sourceAddress?: string | null
  cookieBrowser: CookieBrowser | null
  cookieProfile: string | null
  cookieFile: string | null
  siteLogins?: Record<string, SiteLogin>
  siteNetworks?: Record<string, SiteNetwork>
  siteDownloadLimits?: Record<string, number>
  siteRequestHeaders?: Record<string, SiteRequestHeaders>
  extractorRetry?: ExtractorRetry
  siteExtractorRetries?: Record<string, ExtractorRetry>
  siteExtractorArguments?: Record<string, string>
  youtubeMetadataLanguage?: YoutubeMetadataLanguage
  wechatChannelsPort?: number | null
  retries: number
  autoRetryDownloads?: boolean
  disableExtractorCache?: boolean
  fragmentConcurrency: number
  speedLimitKib: number | null
}

export const defaultConnection: Connection = {
  proxy: null,
  direct: false,
  ipFamily: 'automatic',
  sourceAddress: null,
  cookieBrowser: null,
  cookieProfile: null,
  cookieFile: null,
  retries: 2,
  autoRetryDownloads: true,
  fragmentConcurrency: 1,
  speedLimitKib: null,
}

export function sourceAddressError(value: Connection['sourceAddress'], family: IpFamily = 'automatic'): string {
  const address = value?.trim()
  if (!address) return ''
  const actual = ipVersion(address)
  if (!actual) return '请填写本机的 IPv4 或 IPv6 地址，不含端口、网段或接口名。'
  return family === 'automatic' || family === actual ? '' : '绑定的本机 IP 与所选 IP 版本不一致。'
}

function ipVersion(address: string): 'ipv4' | 'ipv6' | null {
  if (address.includes(':') && /^[0-9a-f:.]+$/i.test(address)) {
    try {
      new URL('http://[' + address + ']/')
      return 'ipv6'
    } catch {
      return null
    }
  }
  const octets = address.split('.')
  return octets.length === 4 && octets.every(octet => /^(0|[1-9]\d{0,2})$/.test(octet) && Number(octet) <= 255)
    ? 'ipv4' : null
}

export type DownloadTransfer = {
  speedLimit?: 'unlimited' | { kibPerSecond: number }
  retries?: number
  extractorRetry?: ExtractorRetry
  fragmentRetries?: number
  fragmentConcurrency?: number
  socketTimeoutSeconds?: number
  httpRetryDelay?: RetryDelay
  fragmentRetryDelay?: RetryDelay
  fileAccessRetries?: number
  fileAccessRetryDelay?: RetryDelay
  httpChunkSizeKib?: number
  httpConnections?: number
  fragmentPolicy?: 'skip' | 'abort'
  hlsDownloader?: HlsDownloader
  keepFragments?: boolean
  extractorRequestDelaySeconds?: number
  downloadDelay?: DownloadDelay
  subtitleDelaySeconds?: number
  throttledRateKib?: number
}

export type HlsDownloader = 'native' | 'ffmpeg'

export function isHlsDownloader(value: unknown): value is HlsDownloader {
  return value === 'native' || value === 'ffmpeg'
}

export type DownloadDelay = { minSeconds: number; maxSeconds?: number }

export type RetryDelay =
  | { mode: 'fixed'; seconds: number }
  | { mode: 'linear'; initialSeconds: number; maxSeconds: number; stepSeconds: number }
  | { mode: 'exponential'; initialSeconds: number; maxSeconds: number }

export type ExtractorRetry = { count: number; delay?: RetryDelay }
export const defaultExtractorRetry: ExtractorRetry = { count: 1 }

export const transferLimits = {
  retries: 20,
  fragmentConcurrency: 16,
  speedKib: 1048576,
  httpChunkKib: 1048576,
  socketTimeout: 300,
  retryDelay: 120,
  downloadDelay: 120,
}

export function isTransferNumber(value: unknown, min: number, max: number): value is number {
  return typeof value === 'number' && Number.isInteger(value) && value >= min && value <= max
}

export function isValidRetryDelay(value: unknown): value is RetryDelay | undefined {
  if (value === undefined) return true
  if (!value || typeof value !== 'object') return false
  const delay = value as RetryDelay
  if (delay.mode === 'fixed') return isTransferNumber(delay.seconds, 0, transferLimits.retryDelay)
  if (delay.mode === 'linear') return isTransferNumber(delay.initialSeconds, 0, transferLimits.retryDelay) &&
    isTransferNumber(delay.maxSeconds, delay.initialSeconds, transferLimits.retryDelay) &&
    isTransferNumber(delay.stepSeconds, 1, transferLimits.retryDelay)
  return delay.mode === 'exponential' &&
    isTransferNumber(delay.initialSeconds, 1, transferLimits.retryDelay) &&
    isTransferNumber(delay.maxSeconds, delay.initialSeconds, transferLimits.retryDelay)
}

export function isValidExtractorRetry(value: unknown): value is ExtractorRetry | undefined {
  if (value === undefined) return true
  if (!value || typeof value !== 'object' || Array.isArray(value)) return false
  const { count, delay } = value as ExtractorRetry
  return isTransferNumber(count, 0, transferLimits.retries) && isValidRetryDelay(delay)
}

export function retryDelayLabel(delay?: RetryDelay) {
  if (delay?.mode === 'fixed') return `每次等待 ${delay.seconds} 秒`
  if (delay?.mode === 'linear') return `从 ${delay.initialSeconds} 秒起，每次增加 ${delay.stepSeconds} 秒，上限 ${delay.maxSeconds} 秒`
  if (delay?.mode === 'exponential') return `${delay.initialSeconds}–${delay.maxSeconds} 秒指数退避`
  return ''
}

export function isValidDownloadDelay(value: unknown): value is DownloadDelay | undefined {
  if (value === undefined) return true
  if (!value || typeof value !== 'object') return false
  const { minSeconds, maxSeconds } = value as DownloadDelay
  return isTransferNumber(minSeconds, 0, transferLimits.downloadDelay) &&
    (maxSeconds === undefined || isTransferNumber(maxSeconds, minSeconds, transferLimits.downloadDelay))
}

export function transferPacingError(transfer: DownloadTransfer): string {
  const { extractorRequestDelaySeconds, downloadDelay, subtitleDelaySeconds, throttledRateKib, speedLimit } = transfer
  if ([extractorRequestDelaySeconds, subtitleDelaySeconds].some(seconds =>
    seconds !== undefined && !isTransferNumber(seconds, 0, transferLimits.downloadDelay))) {
    return '解析请求和字幕等待须为 0–120 秒的整数。'
  }
  if (!isValidDownloadDelay(downloadDelay)) return '媒体下载等待须为 0–120 秒的整数，最长等待不能小于最短等待。'
  if (throttledRateKib === undefined) return ''
  if (!isTransferNumber(throttledRateKib, 1, transferLimits.speedKib)) {
    return '低速恢复阈值须为 1–1048576 KiB/s 的整数。'
  }
  return speedLimit && typeof speedLimit === 'object' && throttledRateKib >= speedLimit.kibPerSecond
    ? '低速恢复阈值必须低于生效的下载限速。' : ''
}

export function isValidDownloadTransfer(value: unknown): boolean {
  if (value === undefined) return true
  if (!value || typeof value !== 'object' || Array.isArray(value)) return false
  const { speedLimit, retries, fragmentRetries, fragmentConcurrency, socketTimeoutSeconds,
    httpRetryDelay, fragmentRetryDelay, fileAccessRetries, fileAccessRetryDelay, httpChunkSizeKib, extractorRetry,
    fragmentPolicy, hlsDownloader, keepFragments, httpConnections } = value as DownloadTransfer
  return !transferPacingError(value as DownloadTransfer) &&
    (speedLimit === undefined || speedLimit === 'unlimited' ||
    (speedLimit !== null && typeof speedLimit === 'object' &&
      isTransferNumber(speedLimit.kibPerSecond, 1, transferLimits.speedKib))) &&
    (retries === undefined || isTransferNumber(retries, 0, transferLimits.retries)) &&
    isValidExtractorRetry(extractorRetry) &&
    (fragmentRetries === undefined || isTransferNumber(fragmentRetries, 0, transferLimits.retries)) &&
    (fileAccessRetries === undefined || isTransferNumber(fileAccessRetries, 0, transferLimits.retries)) &&
    (httpChunkSizeKib === undefined || isTransferNumber(httpChunkSizeKib, 1, transferLimits.httpChunkKib)) &&
    (httpConnections === undefined || isTransferNumber(httpConnections, 2, 8)) &&
    (fragmentConcurrency === undefined || isTransferNumber(fragmentConcurrency, 1, transferLimits.fragmentConcurrency)) &&
    (socketTimeoutSeconds === undefined || isTransferNumber(socketTimeoutSeconds, 1, transferLimits.socketTimeout)) &&
    [httpRetryDelay, fragmentRetryDelay, fileAccessRetryDelay].every(isValidRetryDelay) &&
    (fragmentPolicy === undefined || fragmentPolicy === 'skip' || fragmentPolicy === 'abort') &&
    (keepFragments === undefined || typeof keepFragments === 'boolean') &&
    (hlsDownloader === undefined || isHlsDownloader(hlsDownloader))
}
