import assert from 'node:assert/strict'
import { after, test } from 'node:test'
import { createServer } from 'vite'

const server = await createServer({
  configFile: false,
  optimizeDeps: { noDiscovery: true },
  server: { middlewareMode: true, hmr: false },
})
after(() => server.close())
const { emptyMediaFilters, mediaFilterMatch, sourceResolution } = await server.ssrLoadModule('/src/batch-metadata.ts')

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
