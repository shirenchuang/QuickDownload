import { mediaIdentity, safeWebUrl, type LinkAnalysis } from './api'

export const accountLists = [
  { site: '哔哩哔哩', lists: [
    { label: '稍后再看', url: 'https://www.bilibili.com/watchlater/#/list' },
  ] },
  { site: 'YouTube', lists: [
    { label: '稍后观看', url: 'https://www.youtube.com/playlist?list=WL' },
    { label: '喜欢的视频', url: 'https://www.youtube.com/playlist?list=LL' },
    { label: '订阅动态', url: 'https://www.youtube.com/feed/subscriptions' },
  ] },
] as const

export function isAccountList(value: string) {
  const valid = safeWebUrl(value)
  if (!valid) return false
  const url = new URL(valid)
  if (url.port) return false
  const path = url.pathname.replace(/\/$/, '')
  if (['www.bilibili.com', 'bilibili.com'].includes(url.hostname)) {
    return path === '/watchlater' || (path === '/list/watchlater' && !url.searchParams.has('bvid'))
  }
  if (!['www.youtube.com', 'm.youtube.com', 'youtube.com'].includes(url.hostname)) return false
  const ids = url.searchParams.getAll('list')
  return path === '/feed/subscriptions' || (path === '/playlist' && ids.length === 1 && ['LL', 'WL'].includes(ids[0]))
}

export function accountListItemKeys(result: Pick<LinkAnalysis, 'items' | 'itemPositions'>, inputs: string[], singlePosition?: number) {
  const positions = new Set(inputs.flatMap((url, index) => isAccountList(url) ? [index + 1] : []))
  if (!positions.size) return new Set<string>()
  return new Set(result.items.flatMap((item, index) => {
    const position = result.itemPositions?.[index] ?? singlePosition
    return position !== undefined && positions.has(position) ? [mediaIdentity(item)] : []
  }))
}
