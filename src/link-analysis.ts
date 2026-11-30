import { mediaIdentity, safeWebUrl, type LinkFailure, type MediaItem, type PlaylistPageInfo } from './api'
import type { WebsiteSetting } from './connection'

export function nextLinkRetryAt(failure: LinkFailure): number | undefined {
  if (failure.scheduledRetryAt === undefined) return undefined
  return Math.max(failure.scheduledRetryAt, failure.rateLimitedUntil ?? 0)
}

export function websiteFailureUrl(failure: LinkFailure, original?: string) {
  return safeWebUrl(failure.resolvedUrl ?? null) ?? safeWebUrl(original ?? null)
}

export function websiteFailureKind(failure: LinkFailure): WebsiteSetting['kind'] | undefined {
  if (failure.loginSettings) return 'login'
  if (failure.networkSettings) return 'network'
}

export function scheduleWebsiteLinkRetries(failures: LinkFailure[], inputs: string[], reviewed: ReadonlyMap<number, string>,
  kind: WebsiteSetting['kind'], now: number) {
  return failures.map(failure => {
    if (!reviewed.has(failure.position) || websiteFailureKind(failure) !== kind ||
      reviewed.get(failure.position) !== websiteFailureUrl(failure, inputs[failure.position - 1])) return failure
    const at = Math.ceil(Math.max(now, failure.rateLimitedUntil ?? 0, failure.scheduledRetryAt ?? 0))
    return at === failure.scheduledRetryAt ? failure : { ...failure, scheduledRetryAt: at }
  })
}

export function linksInText(text: string) {
  const value = text.trim().replace(/[。！？；，、）》】]+$/, '')
  if (!/\s/.test(value)) {
    const direct = safeWebUrl(value)
    if (direct) return [direct]
  }
  const matches = value.match(/https?:\/\/[^\s<>"'，。！？；、）】》]+/gi) ?? []
  return [...new Set(matches.flatMap(candidate => {
    const url = safeWebUrl(candidate.replace(/[.,!?;)\]}]+$/, ''))
    return url ? [url] : []
  }))]
}

export function weChatShareUrl(url: URL) {
  if (url.protocol !== 'https:' || url.port || url.username || url.password) return null
  let id: string | undefined
  if (url.hostname === 'weixin.qq.com') id = url.pathname.match(/^\/sph\/([\w-]+)\/*$/)?.[1]
  if (url.hostname === 'channels.weixin.qq.com' && url.pathname === '/finder-preview/pages/sph') {
    const ids = url.searchParams.getAll('id')
    if (ids.length === 1) id = ids[0]
  }
  return id && /^[\w-]{4,128}$/.test(id) ? `https://weixin.qq.com/sph/${id}` : null
}

export function isWeChatPlaybackUrl(url: URL) {
  if (url.protocol !== 'https:' || url.port || url.username || url.password ||
    url.hostname !== 'channels.weixin.qq.com' || url.pathname !== '/finder-preview/pages/feed') return false
  return ['token', 'eid'].every(name => {
    const values = url.searchParams.getAll(name)
    return values.length === 1 && /^[\x21-\x7e]{1,4096}$/.test(values[0])
  })
}

export const playlistPageSize = 100
export const maximumPlaylistIndex = 4_294_967_294
export const maximumPlaylistLoad = 1000

export type PlaylistLoading = {
  url: string
  range?: { start: number; end: number; checked: number; stopping?: boolean }
}

export function mergePlaylistPage(current: PlaylistPageInfo, page: PlaylistPageInfo, requestedEnd: number): PlaylistPageInfo {
  const total = page.total ?? current.total
  const next = current.nextStart ?? current.end + 1
  const observed = { ...current, total, rateLimitedUntil: page.rateLimitedUntil,
    author: page.author ?? current.author, description: page.description ?? current.description }
  if (page.start > next || requestedEnd < next || page.end < current.end) return observed
  return { ...observed, end: page.end, nextStart: page.nextStart }
}

export function mergePlaylistMembers(playlist: PlaylistPageInfo, items: readonly MediaItem[]): PlaylistPageInfo {
  const members = new Map(playlist.members)
  for (const item of items) {
    if (item.sourceIndex) members.set(item.sourceIndex, mediaIdentity(item))
  }
  return { ...playlist, members: [...members] }
}

export function recordInputPositions<T>(
  origins: Map<string, number>, entries: readonly T[], identity: (entry: T) => string, positions: readonly number[],
) {
  entries.forEach((entry, index) => {
    const key = identity(entry)
    const position = positions[index]
    if (position !== undefined && !origins.has(key)) origins.set(key, position)
  })
}

export function insertRecovered<T>(
  existing: readonly T[], recovered: readonly T[], identity: (entry: T) => string, origins: ReadonlyMap<string, number>,
): T[] {
  const known = new Set(existing.map(identity))
  const incoming = recovered.filter(entry => {
    const key = identity(entry)
    if (known.has(key)) return false
    known.add(key)
    return true
  })
  const merged: T[] = []
  const position = (entry: T) => origins.get(identity(entry)) ?? Number.POSITIVE_INFINITY
  let next = 0
  for (const entry of existing) {
    while (next < incoming.length && position(incoming[next]) < position(entry)) {
      merged.push(incoming[next++])
    }
    merged.push(entry)
  }
  return merged.concat(incoming.slice(next))
}
