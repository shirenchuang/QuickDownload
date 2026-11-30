import assert from 'node:assert/strict'
import { after, test } from 'node:test'
import { createServer } from 'vite'

const server = await createServer({
  configFile: false,
  optimizeDeps: { noDiscovery: true },
  server: { middlewareMode: true, hmr: false },
})
after(() => server.close())
const { emptyMediaFilters, mediaFilterMatch, mediaKeywordMatcher, sourceResolution } = await server.ssrLoadModule('/src/batch-metadata.ts')
const { otherDownloads, indexCompletedDownloads } = await server.ssrLoadModule('/src/task-origin.ts')
const { matchRecordedSourceTracks } = await server.ssrLoadModule('/src/MediaDetails.tsx')
const { nextLinkRetryAt, scheduleWebsiteLinkRetries } = await server.ssrLoadModule('/src/link-analysis.ts')
const { accountLists, accountListItemKeys, isAccountList, isBilibiliFavoriteList } = await server.ssrLoadModule('/src/account-lists.ts')
const { describeSelectionRules, isValidSelectionRules, normalizedSelectionRules } = await server.ssrLoadModule('/src/SelectionRules.tsx')
const { planOutcome, planReviewAction, planReviewStatus } = await server.ssrLoadModule('/src/plan-results.ts')
const { websitePresetKey, presetForNewLinks, recommendedPreset, readWebsitePresets, storeWebsitePresets } = await server.ssrLoadModule('/src/website-presets.ts')

test('website presets follow share links and homogeneous batches and fall back for mixed sources', () => {
  const global = { id: 'mp4-720' }
  const editing = { id: 'editing-mp4' }
  const audio = { id: 'mp3-192' }
  const presets = [global, editing, audio]
  const rules = new Map([['bilibili.com', editing.id], ['soundcloud.com', audio.id], ['youtube.com', recommendedPreset], ['vimeo.com', 'deleted']])
  const pick = (...urls) => presetForNewLinks(urls, rules, presets, global.id)
  assert.deepEqual(pick('https://b23.tv/one', 'https://space.bilibili.com/2/video', 'https://www.bilibili.com/video/BV3'), { preset: editing, website: 'bilibili.com' })
  assert.deepEqual(pick('https://on.soundcloud.com/example'), { preset: audio, website: 'soundcloud.com' })
  assert.deepEqual(pick('https://youtu.be/example'), { website: 'youtube.com' })
  assert.deepEqual(pick('https://vimeo.com/123'), { preset: global })
  assert.deepEqual(pick('https://b23.tv/one', 'https://soundcloud.com/a/b'), { preset: global })
  assert.deepEqual(pick('https://bilibili.com.example.net/video/BV3'), { preset: global })
  assert.deepEqual(pick('https://www.bilibili.com:8443/video/BV3'), { preset: global })
  assert.deepEqual(pick(), { preset: global })
  assert.equal(websitePresetKey('WWW.Example.COM./collection', true), 'example.com')
  assert.equal(websitePresetKey('https://media.example.org:8443/collection', true), 'media.example.org:8443')
  assert.equal(websitePresetKey('https://user@example.org/movie', true), undefined)
  assert.equal(websitePresetKey('file:///Users/me/movie', true), undefined)
})

test('website presets persist locally and ignore malformed definitions', () => {
  const storage = new Map()
  globalThis.window = { localStorage: {
    getItem: key => storage.get(key) ?? null,
    setItem: (key, value) => storage.set(key, value),
    removeItem: key => storage.delete(key),
  } }
  try {
    const rules = new Map([['bilibili.com', 'mp4-1080'], ['media.example.org:8443', recommendedPreset]])
    storeWebsitePresets(rules)
    assert.deepEqual(readWebsitePresets(), rules)
    const [key] = storage.keys()
    storage.set(key, JSON.stringify({ 'youtube.com': 'mp4-1080', 'https://youtube.com': 'mp3-192', 'bilibili.com': false }))
    assert.deepEqual(readWebsitePresets(), new Map([['youtube.com', 'mp4-1080']]))
    storage.set(key, '[')
    assert.equal(readWebsitePresets().size, 0)
    storeWebsitePresets(new Map())
    assert.equal(storage.size, 0)
  } finally {
    delete globalThis.window
  }
})

test('download plan outcomes distinguish enqueued items from expected handling', () => {
  const normal = { key: 'new', duplicate: false, archived: false }
  const archived = { ...normal, key: 'archived', archived: true }
  const duplicate = { ...normal, key: 'duplicate', duplicate: true }
  const contexts = {
    firstBoundary: -1, firstArchive: -1, excluded: new Set(), excludedNoAudio: new Set(),
    duplicateOnly: false, mergeRequested: false,
  }
  const result = (row, index, status, options) => {
    const action = planReviewAction(row, index, status, { ...contexts, ...options })
    return [action, planOutcome(action, status)]
  }
  assert.deepEqual(result(normal, 0, 'reviewed'), ['queue', 'download'])
  assert.deepEqual(result(normal, 0, 'rateLimited'), ['queue', 'pending'])
  assert.deepEqual(result(archived, 0, 'notChecked'), ['archived', 'archived'])
  assert.deepEqual(result(archived, 1, 'notChecked', { firstBoundary: 0, firstArchive: 0 }), ['afterPause', 'paused'])
  assert.deepEqual(result(normal, 1, 'filtered', { firstBoundary: 1 }), ['pauseOnFilter', 'filtered'])
  assert.deepEqual(result(archived, 1, 'notChecked', { firstBoundary: 1, firstArchive: 1 }), ['pauseOnArchive', 'archived'])
  assert.deepEqual(result(duplicate, 2, 'notChecked', { firstBoundary: 1 }), ['duplicate', 'duplicate'])
  assert.deepEqual(result(duplicate, 0, 'notChecked', { mergeRequested: true }), ['reuse', 'reuse'])
  assert.deepEqual(result(duplicate, 0, 'filtered', { duplicateOnly: true }), ['filtered', 'filtered'])
  assert.deepEqual(result(duplicate, 0, 'reviewed', { duplicateOnly: true }), ['saveAgain', 'download'])
  assert.deepEqual(result(duplicate, 2, 'reviewed', { duplicateOnly: true, firstBoundary: 1 }), ['afterPause', 'paused'])
  assert.deepEqual(result(normal, 1, 'filtered', { excluded: new Set([normal.key]) }), ['excluded', 'excluded'])
  const missing = { warning: '来源限流', files: [], formatIds: [], sourceId: null }
  assert.equal(planReviewStatus(undefined), 'notChecked')
  assert.equal(planReviewStatus(missing), 'missingDetails')
  assert.equal(planReviewStatus({ ...missing, rateLimitedUntil: 200 }), 'rateLimited')
  assert.equal(planReviewStatus({ ...missing, filtered: true }), 'filtered')
  assert.equal(planReviewStatus({ ...missing, sourceId: 'verified' }), 'reviewed')
})

test('download presets keep a source resolution floor separate from format limits', () => {
  const rules = { minSourceResolution: 1080 }
  assert.equal(isValidSelectionRules(rules), true)
  assert.deepEqual(JSON.parse(JSON.stringify(normalizedSelectionRules(rules))), rules)
  assert.deepEqual(describeSelectionRules(rules), ['最低来源分辨率 1080p'])
  assert.equal(isValidSelectionRules({ minSourceResolution: '1080' }), false)
  assert.equal(isValidSelectionRules({ minSourceResolution: 0 }), false)
  assert.equal(normalizedSelectionRules({}), undefined)
})

test('download presets preserve the source subtitle kind and canonical language', () => {
  const rules = { sourceSubtitleFilter: { kind: 'automatic', language: 'ZHO_tw' } }
  const normalized = normalizedSelectionRules(rules)
  assert.equal(isValidSelectionRules(rules), true)
  assert.deepEqual(normalized.sourceSubtitleFilter, { kind: 'automatic', language: 'zh-tw' })
  assert.deepEqual(describeSelectionRules(normalized), ['有自动字幕 · zh-tw'])
  assert.deepEqual(describeSelectionRules({ sourceSubtitleFilter: { kind: 'none', language: 'ja' } }), ['无字幕 · ja'])
  assert.equal(isValidSelectionRules({ sourceSubtitleFilter: { kind: 'none', language: '[zh]' } }), false)
  assert.equal(isValidSelectionRules({ sourceSubtitleFilter: { kind: 'video' } }), false)
  assert.equal(isValidSelectionRules({ sourceSubtitleFilter: { kind: 'any', extra: true } }), false)
})

test('Bilibili favorite folders require a concrete folder and preserve individual video links', () => {
  const folders = [
    'https://space.bilibili.com/1234/favlist?ftype=create&fid=5678',
    'https://www.bilibili.com/medialist/detail/ml5678',
    'https://www.bilibili.com/medialist/play/ml5678',
    'https://www.bilibili.com/list/ml5678?desc=1',
  ]
  assert.ok(folders.every(url => isBilibiliFavoriteList(new URL(url)) && isAccountList(url)))
  for (const other of [
    'https://space.bilibili.com/1234/favlist?ftype=create',
    'https://space.bilibili.com/1234/favlist?fid=1&fid=5678',
    'https://space.bilibili.com/1234/favlist?fid=0',
    'https://space.bilibili.com.example.test/1234/favlist?fid=5678',
    'https://www.bilibili.com/list/ml5678?bvid=BVfixture',
    'https://www.bilibili.com/list/ml5678?oid=42',
    'https://www.bilibili.com:8443/list/ml5678',
  ]) assert.equal(isBilibiliFavoriteList(new URL(other)), false, other)
})

test('account list results require review without changing selections for public links', () => {
  const urls = accountLists.flatMap(source => source.lists.map(list => list.url))
  assert.ok(urls.every(isAccountList))
  for (const url of ['https://m.youtube.com/playlist/?list=WL&si=shared', 'https://www.bilibili.com/list/watchlater']) {
    assert.ok(isAccountList(url))
  }
  for (const url of [
    'https://www.youtube.com/watch?v=sample&list=WL', 'https://www.youtube.com/playlist?list=Public',
    'https://www.youtube.com/playlist?list=WL&list=Public', 'https://www.youtube.com:8080/playlist?list=WL',
    'https://youtube.com.example.test/playlist?list=WL', 'https://www.bilibili.com/list/watchlater?bvid=BVfixture',
  ]) assert.equal(isAccountList(url), false, url)

  const items = [{ url: 'https://example.test/1' }, { url: 'https://example.test/2' }, { url: 'https://example.test/3' }]
  const inputs = ['https://example.test/page', urls[0], urls[1]]
  assert.deepEqual([...accountListItemKeys({ items, itemPositions: [1, 2, 3] }, inputs)], [items[1].url, items[2].url])
  assert.deepEqual([...accountListItemKeys({ items: [items[1]] }, inputs, 2)], [items[1].url])
})

test('website recovery schedules only reviewed failures in the original batch', () => {
  const inputs = Array.from({ length: 8 }, (_, index) => `https://example.test/watch/${index + 1}`)
  const loginFailure = (position, changes) => ({ position, message: '需要登录', loginSettings: true, ...changes })
  const resolved = 'https://example.test/final'
  const failures = [
    loginFailure(2, { resolvedUrl: 'file:///invalid' }),
    loginFailure(3, { resolvedUrl: resolved }),
    loginFailure(4, { rateLimitedUntil: 240 }),
    loginFailure(5, { resolvedUrl: 'https://another.test/watch' }),
    { position: 6, message: '连接失败', networkSettings: true },
    loginFailure(7, { scheduledRetryAt: 300 }),
    loginFailure(8),
  ]
  const reviewed = new Map(inputs.slice(0, 7).map((url, index) => [index + 1, url]))
  reviewed.set(3, resolved)
  const scheduled = scheduleWebsiteLinkRetries(failures, inputs, reviewed, 'login', 100.2)
  assert.deepEqual(scheduled.map(nextLinkRetryAt), [101, 101, 240, undefined, undefined, 300, undefined])
  assert.deepEqual(scheduled.map(row => row.position), [2, 3, 4, 5, 6, 7, 8])
  for (const index of [3, 4, 5, 6]) assert.equal(scheduled[index], failures[index])
  assert.equal(failures[0].scheduledRetryAt, undefined)
})

test('saved track restoration uses current literal format IDs and preserves verified track order', () => {
  const video = { id: 'mp4', width: 1080, height: 1920, fps: 30, videoCodec: 'avc1', audioCodec: 'none' }
  const english = { id: 'main-en', videoCodec: 'none', audioCodec: 'aac', language: 'en', audioChannels: 2 }
  const japanese = { ...english, id: 'secondary-ja', language: 'JA' }
  const item = { formats: [english, video, japanese] }
  const selected = [
    { id: 'mp4', kind: 'video', width: 1080, height: 1920, fps: 30, videoCodec: 'AVC1' },
    { id: 'secondary-ja', kind: 'audio', language: 'ja', audioCodec: 'aac', audioChannels: 2 },
    { id: 'main-en', kind: 'audio', language: 'en', audioCodec: 'aac' },
  ]
  assert.deepEqual(matchRecordedSourceTracks(item, selected, 'video'), {
    selector: 'b*[format_id=mp4]+secondary-ja+main-en', audioMultistreams: true, videoMultistreams: false, silent: false,
  })
  assert.equal(matchRecordedSourceTracks(item, selected.slice(0, 1), 'video').silent, true)
  assert.equal(matchRecordedSourceTracks(item, selected.slice(2), 'audio').selector, 'main-en')
  assert.throws(() => matchRecordedSourceTracks(item, selected, 'audio'), /下载方式不兼容/)
  assert.throws(() => matchRecordedSourceTracks(item, [selected[0], selected[0]], 'video'), /重复格式 ID/)
  assert.throws(() => matchRecordedSourceTracks({ formats: item.formats.slice(0, 2) }, selected, 'video'), /无法核对原格式 secondary-ja/)
  assert.throws(() => matchRecordedSourceTracks({ formats: [...item.formats, { ...english, language: 'fr' }] }, selected, 'video'), /无法核对原格式 main-en/)
  assert.throws(() => matchRecordedSourceTracks({ formats: [video, english, { ...japanese, language: 'fr' }] }, selected, 'video'), /secondary-ja 与保存的规格不同/)
  assert.throws(() => matchRecordedSourceTracks({ formats: [{ ...video, height: 1080 }, japanese, english] }, selected, 'video'), /mp4 与保存的规格不同/)
  assert.throws(() => matchRecordedSourceTracks({ formats: [{ ...video, id: 'v/best' }] }, [{ ...selected[0], id: 'v/best' }], 'video'), /无法核对原格式/)
  assert.equal(matchRecordedSourceTracks({ formats: [video, { ...video, id: 'v-backup' }, english] },
    [selected[0], { ...selected[0], id: 'v-backup' }, selected[2]], 'video').videoMultistreams, true)
})

test('explicit original numbers match the source position and keep ordinary title and author searches available', () => {
  const items = [
    { title: '春季访谈', author: 'Studio A', sourceIndex: 125, playlistIndex: 2 },
    { title: '第 125 项幕后', author: 'Studio A', sourceIndex: 126, playlistIndex: 125 },
    { title: '花絮', author: '广播小组', playlistIndex: 5 },
  ]
  assert.equal(mediaKeywordMatcher('　'), undefined)
  for (const query of ['＃１２５', '第125项', '第 １２５ 项', '#00125']) {
    assert.deepEqual(items.filter(mediaKeywordMatcher(query)), [items[0]])
  }
  assert.deepEqual(items.filter(mediaKeywordMatcher('１２５')), items.slice(0, 2))
  assert.deepEqual(items.filter(mediaKeywordMatcher('ｓｔｕｄｉｏ 春季')), [items[0]])
  assert.deepEqual(items.filter(mediaKeywordMatcher('#5')), [items[2]])
})

test('other downloads include verified aliases and exclude ambiguous sources or skipped tasks', () => {
  const item = {
    url: 'https://www.youtube.com/watch?v=saved',
    title: '采访',
    mediaId: 'saved',
    archiveKeys: ['youtube saved'],
  }
  const original = { id: 'original', item, status: 'done' }
  const candidate = (id, additions, status = 'done', rest = {}) => ({
    id, status, item: { ...item, ...additions }, ...rest,
  })
  const tasks = [
    original,
    candidate('audio', { url: 'https://youtu.be/saved' }, 'done', { completedAt: 2 }),
    candidate('same-link', { mediaId: null, archiveKeys: [] }, 'waiting'),
    candidate('different', { url: 'https://example.com/interview', archiveKeys: ['generic saved'] }),
    candidate('changed', { mediaId: 'new' }),
    candidate('archived', {}, 'archived'),
    candidate('filtered', {}, 'filtered'),
    candidate('merge', {}, 'done', { batchMerge: {} }),
    candidate('subtitle', {}, 'done', { completedAt: 3 }),
  ]
  assert.deepEqual(otherDownloads(original, tasks).map(task => task.id), ['subtitle', 'audio'])
  assert.deepEqual(otherDownloads(tasks[7], tasks), [])
  const completed = indexCompletedDownloads(tasks)
  assert.deepEqual(completed(tasks[2]), [])
  const stable = tasks.filter(task => task.id !== 'changed')
  assert.deepEqual(indexCompletedDownloads(stable)(tasks[2]).map(task => task.id), ['subtitle', 'original'])
  assert.deepEqual(completed({ ...original, id: 'in-queue', status: 'waiting' }).map(task => task.id),
    ['subtitle', 'audio', 'original'])
  assert.deepEqual(completed({ item }).map(task => task.id), ['subtitle', 'audio', 'original'])
  const playlist = 'https://example.com/playlist'
  const indexed = candidate('playlist-work', { url: playlist, playlistIndex: 2, archiveKeys: [] })
  const collection = [
    candidate('ambiguity', { url: playlist, playlistIndex: 2, mediaId: null, archiveKeys: [] }),
    candidate('current-work', { url: playlist, playlistIndex: 2, mediaId: 'new', archiveKeys: ['youtube new'] }),
    candidate('same-work', { url: playlist, playlistIndex: 2, archiveKeys: [] }),
    candidate('different-position', { url: playlist, playlistIndex: 3, archiveKeys: [] }),
  ]
  assert.deepEqual(otherDownloads(indexed, collection).map(task => task.id), ['same-work'])
  assert.deepEqual(indexCompletedDownloads(collection)(indexed).map(task => task.id), ['same-work'])
})

const video = (width, height) => ({ width, height, videoCodec: 'avc1' })
const media = (...formats) => ({ formats, heights: formats.flatMap(format => format.height ?? []), isFlat: false })
const match = (item, minimum) => mediaFilterMatch(item, { ...emptyMediaFilters, quality: String(minimum) })

test('portrait, landscape, and square use their actual shorter dimension', () => {
  for (const [width, height] of [[1080, 1920], [1920, 1080], [1080, 1080]]) {
    const item = media(video(width, height))
    assert.deepEqual(sourceResolution(item).dimensions, [width, height])
    assert.equal(match(item, 1080), 'match')
    assert.equal(match(item, 1440), 'outside')
  }
  assert.equal(match(media(video(2160, 3840)), 2160), 'match')
})

test('partial dimensions only exclude formats proven below the minimum', () => {
  const item = media(video(720, 1280), video(null, 1920))
  assert.equal(match(item, 720), 'match')
  assert.equal(match(item, 1440), 'unknown')
  assert.equal(match(item, 2160), 'outside')
  assert.equal(match(media(video(null, null)), 720), 'unknown')
  assert.equal(match({ ...media(), heights: [1920] }, 1440), 'unknown')
  assert.equal(match(media({ width: null, height: null, videoCodec: 'none' }), 480), 'outside')
})

test('the native resolution can include formats outside the inspector list', () => {
  const item = { ...media(video(1080, 1920)), sourceResolution: { dimensions: [2560, 1440], shortEdgeUpperBound: 1440 } }
  assert.deepEqual(sourceResolution(item).dimensions, [2560, 1440])
  assert.equal(match(item, 1440), 'match')
  assert.equal(match(item, 2160), 'outside')
  assert.equal(match(media(...Array.from({ length: 140 }, () => video(1080, 1920))), 1440), 'unknown')
  const flat = { ...media(), isFlat: true, sourceResolution: { dimensions: [1080, 1920], shortEdgeUpperBound: null } }
  assert.equal(match(flat, 1080), 'match')
  assert.equal(match(flat, 1440), 'unknown')
})
