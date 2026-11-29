import assert from 'node:assert/strict'
import test from 'node:test'
import { handoff, selectedUrls } from '../src-tauri/src/browser-extension/links.js'
import { mediaCandidates } from '../src-tauri/src/browser-extension/media.js'
import { douyinWorkId, readDouyinWork } from '../src-tauri/src/browser-extension/douyin.js'
import { creatorCsv, creatorPage, creatorProfile, creatorSessionKey, filterCreatorWorks, mergeCreatorWorks, readCreatorWorks } from '../src-tauri/src/browser-extension/creator-works.js'

const first = 'https://example.test/watch?v=a%2Bb&ref=x+y#t=10'

test('creator lists use loaded video links and reject other tabs, footer recommendations and duplicate works', () => {
  const douyin = 'https://www.douyin.com/user/MS4wLjABAAA_?from=share'
  const space = 'https://space.bilibili.com/3985676/upload/video'
  assert.equal(creatorPage(douyin), 'douyin')
  assert.equal(creatorPage(douyin + '&modal_id=123'), null)
  assert.equal(creatorPage(space), 'bilibili')
  assert.equal(creatorPage('https://space.bilibili.com/3985676/favlist'), null)
  assert.equal(creatorPage(space.replace('com/', 'com.example.test/')), null)

  const link = (href, title = '', excluded = false, hidden = false) => ({
    href, title, textContent: '00:30',
    closest: () => excluded,
    getClientRects: () => hidden ? [] : [{}],
    getAttribute: () => null,
    querySelector: () => null,
  })
  try {
    globalThis.location = new URL(douyin)
    globalThis.document = { querySelectorAll: () => [
      link('https://www.douyin.com/video/7687104957715156287?track=1'),
      link('https://www.douyin.com/video/7687104957715156287', '作品一'),
      link(douyin + '&modal_id=7690000000000000001', '作品二'),
      link('https://www.douyin.com/video/7690000000000000002', '页脚推荐', true),
      link('https://www.douyin.com/video/7690000000000000003', '隐藏标签页', false, true),
      link('https://www.douyin.com.example.test/video/7690000000000000004', '其他站点'),
      link('https://www.douyin.com/jingxuan?modal_id=1&modal_id=2', '重复参数'),
      link('https://[/video/9'),
    ] }
    const results = readCreatorWorks('douyin', douyin, 100)
    assert.equal(results.limited, false)
    assert.deepEqual(results.works.map(({ id, title }) => [id, title]), [
      ['7687104957715156287', '作品一'], ['7690000000000000001', '作品二'],
    ])
    assert.deepEqual(new URL(handoff(results.works.map(work => work.url)).url).searchParams.getAll('url'), [
      'https://www.douyin.com/video/7687104957715156287', 'https://www.douyin.com/video/7690000000000000001',
    ])
    assert.equal(readCreatorWorks('douyin', douyin, 1).limited, true)
    assert.equal(readCreatorWorks('douyin', 'https://www.douyin.com/user/other', 100), null)

    globalThis.location = new URL(space)
    globalThis.document.querySelectorAll = () => [
      link('https://www.bilibili.com/video/BV1bK411W797?from=share', 'B 站投稿'),
      link('https://m.bilibili.com/video/BV1bK411W797?p=1', '移动端'),
      link('https://www.douyin.com/video/7687104957715156287', '另一平台'),
    ]
    assert.deepEqual(readCreatorWorks('bilibili', space, 100), {
      works: [{ id: 'BV1bK411W797', title: 'B 站投稿', url: 'https://www.bilibili.com/video/BV1bK411W797' }],
      limited: false,
    })
  } finally {
    delete globalThis.document
    delete globalThis.location
  }
})

test('creator collection keeps the first-seen order, deduplicates across pages and caps new works', () => {
  const home = new URL('https://space.bilibili.com/3985676/?from=share')
  const posts = new URL('https://space.bilibili.com/3985676/upload/video?page=2')
  const other = new URL('https://space.bilibili.com/100/video')
  assert.equal(creatorProfile(home, creatorPage(home.href)), creatorProfile(posts, creatorPage(posts.href)))
  assert.notEqual(creatorProfile(posts, creatorPage(posts.href)), creatorProfile(other, creatorPage(other.href)))
  assert.notEqual(creatorSessionKey(1), creatorSessionKey(2))
  const first = { id: 'BV1bK411W797', url: 'https://www.bilibili.com/video/BV1bK411W797' }
  const second = { id: 'BV1bK411W798', url: 'https://www.bilibili.com/video/BV1bK411W798' }
  const later = { id: 'BV1bK411W799', url: 'https://www.bilibili.com/video/BV1bK411W799' }
  const previous = { works: [first], limited: false }
  const named = { ...first, title: '原作品' }
  const updated = mergeCreatorWorks(previous, { works: [second, later, named], limited: false }, 2)
  assert.deepEqual(updated, { works: [named, second], limited: true })
  assert.deepEqual(previous, { works: [first], limited: false })
  assert.deepEqual(mergeCreatorWorks(updated, { works: [], limited: false }, 2), updated)
})

test('creator search matches titles and identifiers without reordering collected works', () => {
  const works = [
    { id: 'BV1bK411W797', title: '采访 ４Ｋ', url: 'https://www.bilibili.com/video/BV1bK411W797' },
    { id: 'BV1bK411W798', url: 'https://www.bilibili.com/video/BV1bK411W798' },
    { id: 'BV1bK411W799', title: '海边采访 4k', url: 'https://www.bilibili.com/video/BV1bK411W799' },
  ]
  assert.deepEqual(filterCreatorWorks(works, '　采访 4k '), [works[0], works[2]])
  assert.deepEqual(filterCreatorWorks(works, '采访 w799'), [works[2]])
  assert.deepEqual(filterCreatorWorks(works, 'bv1bk411w798'), [works[1]])
  assert.deepEqual(filterCreatorWorks(works, '采访 w798'), [])
  assert.deepEqual(filterCreatorWorks(works, '  '), works)
})

test('Douyin uses only the requested work and keeps progressive MP4 variants distinct from split tracks', () => {
  const id = '7687104957715156287'
  const url = 'https://www.douyin.com/jingxuan?modal_id=' + id
  assert.equal(douyinWorkId(url), id)
  assert.equal(douyinWorkId('https://www.douyin.com/video/' + id), id)
  assert.equal(douyinWorkId(url + '&modal_id=' + id), null)
  assert.equal(douyinWorkId(url.replace('www.douyin.com', 'www.douyin.com.example.test')), null)

  const address = 'https://v26-web.douyinvod.com/play?token=x%2By'
  const variant = { format: 'mp4', width: 1280, height: 720, bitRate: 1300, playAddr: [{ src: address }] }
  const work = { awemeId: id, desc: '样本标题', video: { duration: 290900, bitRateList: [
    { ...variant, isH265: true, bitRate: 1500, playAddr: [{ src: address + '&codec=hevc' }] },
    variant,
    { ...variant, format: 'dash', height: 1080 },
    { ...variant, height: 1440, playAddr: [{ src: 'https://douyinvod.com.example.test/preview.mp4' }] },
  ] } }
  globalThis.location = new URL(url)
  globalThis.document = { getElementById: key => key === 'RENDER_DATA' ? {
    textContent: encodeURIComponent(JSON.stringify({ app: { videoDetail: work } })),
  } : null }
  try {
    assert.deepEqual(readDouyinWork(id), { title: '样本标题', candidates: [{
      url: address, kind: 'video', format: 'MP4', codec: 'H.264', width: 1280, height: 720, duration: 290.9,
      filename: `抖音-${id}-720p.mp4`,
    }] })
    work.awemeId = '7699999999999999999'
    assert.equal(readDouyinWork(id), null)
    work.awemeId = id
    work.preventDownload = true
    assert.equal(readDouyinWork(id), null)
    work.preventDownload = false
    globalThis.location = new URL('https://www.douyin.com/jingxuan?modal_id=7699999999999999999')
    assert.equal(readDouyinWork(id), null)
  } finally {
    delete globalThis.document
    delete globalThis.location
  }
})

test('media scan prioritizes the active player and keeps playlists distinct from file downloads', () => {
  const clip = 'https://cdn.example.test/play?mime_type=video_mp4&token=a%2Bb'
  const candidates = mediaCandidates({
    media: [
      { url: 'https://cdn.example.test/preload.webm', kind: 'video', current: true },
      { url: clip, kind: 'video', playing: true, width: 1080, height: 1920, duration: 2.6 },
      { url: 'blob:https://example.test/a', kind: 'video' },
    ],
    requests: [
      { url: clip, kind: 'fetch' },
      { url: 'https://cdn.example.test/stream.m3u8?auth=x%2By', kind: 'fetch' },
      { url: 'https://cdn.example.test/stream.mpd', kind: 'xmlhttprequest' },
      { url: 'https://cdn.example.test/audio.m4a', kind: 'audio' },
      { url: 'https://cdn.example.test/fragment.m4s', kind: 'video' },
      { url: 'https://cdn.example.test/init.mp4', kind: 'fetch' },
      { url: 'https://cdn.example.test/chunk-1.mp4', kind: 'fetch' },
      { url: 'https://cdn.example.test/video.mp4?bytestart=1&byteend=10', kind: 'fetch' },
      { url: 'https://cdn.example.test/video.mp4?range=1-10', kind: 'video' },
      { url: 'https://cdn.example.test/image.jpg', kind: 'img' },
    ],
  })
  assert.deepEqual(candidates.map(({ url, kind, format }) => [url, kind, format]), [
    [clip, 'video', 'MP4'],
    ['https://cdn.example.test/preload.webm', 'video', 'WEBM'],
    ['https://cdn.example.test/stream.m3u8?auth=x%2By', 'stream', 'HLS'],
    ['https://cdn.example.test/stream.mpd', 'stream', 'DASH'],
    ['https://cdn.example.test/audio.m4a', 'audio', 'M4A'],
  ])
  assert.equal(candidates[0].width, 1080)
  assert.equal(candidates[0].height, 1920)
  assert.equal(candidates[0].duration, 2.6)
  assert.equal(candidates[0].playing, true)
})

test('selected links preserve signed query strings and timestamps', () => {
  const second = 'https://example.test/article_(test)'
  const selection = `视频 ${first}；说明（${second}），重复 ${first}`
  const request = new URL(handoff(selectedUrls(selection)).url)
  assert.equal(request.protocol, 'quickdownload:')
  assert.equal(request.host, 'add')
  assert.deepEqual(request.searchParams.getAll('url'), [first, second])
})

test('handoff rejects unsupported sources and oversized requests', () => {
  assert.deepEqual(handoff(['file:///tmp/video.mp4', 'javascript:alert(1)',
    'https://name:password@example.test', 'https://example.test/\nwatch']), { status: 'empty' })
  assert.deepEqual(handoff([first, 'https://example.test/' + 'a'.repeat(8192)]), { status: 'limit' })
  const tooMany = Array.from({ length: 101 }, (_, index) => `https://example.test/${index}`).join(' ')
  assert.deepEqual(handoff(selectedUrls(tooMany)), { status: 'limit' })
  const encoded = 'https://example.test/' + '%2F'.repeat(2000)
  assert.deepEqual(handoff([encoded + '1', encoded + '2', encoded + '3']), { status: 'limit' })
})

test('creator handoff pairs a title with its URL and preserves direct sending when titles are long', () => {
  const second = 'https://example.test/second'
  const named = new URL(handoff([first, second], new Map([[first, '采访 &url=文本'], [second, '第二条']])).url)
  assert.deepEqual([...named.searchParams], [['url', first], ['title', '采访 &url=文本'], ['url', second], ['title', '第二条']])
  const clips = Array.from({ length: 100 }, (_, index) => 'https://example.test/' + index)
  const longTitles = new Map(clips.map(url => [url, '测试'.repeat(90)]))
  assert.deepEqual(handoff(clips, longTitles), { ...handoff(clips), omittedTitles: true })
})

test('creator CSV quotes titles, preserves empty titles, and escapes spreadsheet text prefixes', () => {
  const named = creatorCsv([
    { url: first, title: '《课堂》, "上集"' },
    { url: 'https://example.test/literal', title: '=标题' },
    { url: 'https://example.test/apostrophe', title: "'原标题" },
    { url: 'https://example.test/empty' },
  ])
  assert.equal(named, '\uFEFF"作品标题（文本）","来源链接"\r\n' +
    '"《课堂》, ""上集""","' + first + '"\r\n' +
    '"\'=标题","https://example.test/literal"\r\n"\'\'原标题","https://example.test/apostrophe"\r\n' +
    '"","https://example.test/empty"\r\n')
})

test('right-click actions map to native handoff and show useful feedback', async () => {
  const menus = []
  const calls = []
  let install
  let click
  let remove
  const removed = []
  globalThis.chrome = {
    runtime: { onInstalled: { addListener: callback => { install = callback } } },
    contextMenus: {
      removeAll: callback => { menus.length = 0; callback() },
      create: menu => menus.push(menu),
      onClicked: { addListener: callback => { click = callback } },
    },
    tabs: {
      onRemoved: { addListener: callback => { remove = callback } },
      update: async (id, { url }) => calls.push([id, url]),
      create: async ({ url }) => calls.push([url]),
    },
    storage: { session: { remove: async key => removed.push(key) } },
  }
  try {
    await import('../src-tauri/src/browser-extension/background.js')
    install()
    install()
    assert.deepEqual(menus.map(({ id, contexts }) => [id, contexts]), [
      ['page', ['page', 'frame']], ['link', ['link']], ['media', ['audio', 'video']], ['selection', ['selection']],
    ])
    assert(menus.every(({ documentUrlPatterns }) => documentUrlPatterns.every(pattern => /^https?:/.test(pattern))))

    const tab = { id: 3 }
    remove(tab.id)
    assert.deepEqual(removed, [creatorSessionKey(tab.id)])
    const media = 'https://example.test/video.mp4?token=x%2By'
    click({ menuItemId: 'page', pageUrl: first, frameUrl: media }, tab)
    click({ menuItemId: 'page', pageUrl: first }, tab)
    click({ menuItemId: 'link', linkUrl: first }, tab)
    click({ menuItemId: 'media', srcUrl: media }, tab)
    click({ menuItemId: 'selection', selectionText: `${first} 和 ${media}` }, tab)
    click({ menuItemId: 'selection', selectionText: '只选中文字' }, tab)
    click({ menuItemId: 'unexpected', linkUrl: first }, tab)
    assert.deepEqual(calls, [
      [tab.id, handoff([media]).url],
      [tab.id, handoff([first]).url],
      [tab.id, handoff([first]).url],
      [tab.id, handoff([media]).url],
      [tab.id, handoff([first, media]).url],
      ['popup.html?status=empty'],
    ])

    chrome.tabs.update = async () => { throw new Error('Tab closed') }
    click({ menuItemId: 'link', linkUrl: first }, tab)
    await new Promise(resolve => setImmediate(resolve))
    assert.deepEqual(calls.at(-1), ['popup.html?status=failed'])
  } finally {
    delete globalThis.chrome
  }
})
