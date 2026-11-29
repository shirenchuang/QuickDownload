import assert from 'node:assert/strict'
import { after, test } from 'node:test'
import { createServer } from 'vite'

const server = await createServer({
  configFile: false,
  optimizeDeps: { noDiscovery: true },
  server: { middlewareMode: true, hmr: false, ws: false },
})
after(() => server.close())
const { storageGroups, storageWarning } = await server.ssrLoadModule('/src/download-storage.ts')

test('reports the shortfall for two folders on the same volume using known track sizes', () => {
  const targets = [
    { directory: '/disk/first', includesMedia: true, detail: { sourceBytes: 100 } },
    { directory: '/disk/second', includesMedia: true, detail: { sourceBytes: 100, sourceSizeIncomplete: true } },
    { directory: '/disk/second', includesMedia: true, detail: { sourceBytes: null } },
  ]
  const locations = targets.slice(0, 2).map(({ directory }, index) => ({
    path: directory, kind: 'available', volume: 'same-volume', freeBytes: 160 - 10 * index,
  }))
  const [group, extraGroup] = storageGroups(locations, targets)
  assert.equal(extraGroup, undefined)
  assert.equal(group.shortfall, 50)
  assert.equal(group.partialCount, 1)
  assert.equal(group.unknownCount, 1)
  assert.match(storageWarning(group), /空间可能不足.*50 B/)

  locations[1].freeBytes = 1000
  locations[0].freeBytes = 1000
  assert.equal(storageWarning(storageGroups(locations, targets)[0]), undefined)
})

test('warns for a full disk or disconnected location before the plan checks media sizes', () => {
  const [full, disconnected, unknown] = storageGroups([
    { path: '/full', kind: 'available', freeBytes: 0 },
    { path: '/disconnected', kind: 'disconnected' },
    { path: '/unknown', kind: 'unknown' },
  ], [
    { directory: '/full', includesMedia: true },
    { directory: '/disconnected', includesMedia: true },
    { directory: '/unknown', includesMedia: true, detail: { sourceBytes: 100 } },
  ])
  assert.match(storageWarning(full), /可用空间为 0 B/)
  assert.equal(storageWarning(disconnected), '目标磁盘未连接')
  assert.equal(storageWarning(unknown), undefined)
})
