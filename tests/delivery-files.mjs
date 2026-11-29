import assert from 'node:assert/strict'
import { after, test } from 'node:test'
import { createServer } from 'vite'

const server = await createServer({
  configFile: false,
  optimizeDeps: { noDiscovery: true },
  server: { middlewareMode: true, hmr: false, ws: false },
})
after(() => server.close())
const { deliveryFileKey, deliveryFileKeys, findDeliveryGroups } = await server.ssrLoadModule('/src/delivery-files.ts')

const groups = [
  { taskId: 'lesson', title: '课程 Ａ', files: [
    { name: '采访.mp4', kind: 'video', primary: true },
    { name: '采访.zh.srt', kind: 'subtitle', transcription: true },
    { name: '采访.zh.txt', kind: 'subtitle', transcription: true },
    { name: '采访.zh.mkv', kind: 'video', transcription: true },
    { name: 'cover.jpg', kind: 'cover' },
    { name: '源文件/采访.mp4', kind: 'video', editingSource: true },
    { name: '原始音轨/采访.m4a', kind: 'audio', sourceTrack: true },
  ] },
  { taskId: 'poster', title: '海报', files: [
    { name: 'cover.jpg', kind: 'cover', primary: true },
    { name: '来源.json', kind: 'details' },
  ] },
]

test('delivery choices follow file roles across tasks and preserve the usual selection', () => {
  const keys = (id, ...names) => names.map(name => deliveryFileKey(id, name))
  const primary = [...keys('lesson', '采访.mp4'), ...keys('poster', 'cover.jpg')]
  const transcripts = keys('lesson', '采访.zh.srt', '采访.zh.txt', '采访.zh.mkv')
  assert.deepEqual([...deliveryFileKeys(groups, 'primary')], primary)
  assert.deepEqual([...deliveryFileKeys(groups, 'transcription')], transcripts)
  assert.deepEqual([...deliveryFileKeys(groups, 'subtitle')], transcripts.slice(0, 2))
  assert.deepEqual([...deliveryFileKeys(groups, 'common')], [
    primary[0], ...transcripts, ...keys('lesson', 'cover.jpg'), primary[1],
  ])
  assert.equal(deliveryFileKeys(groups, 'all').size, 9)
})

test('search handles titles, full-width input and identical filenames in different tasks', () => {
  assert.deepEqual(findDeliveryGroups(groups, ' 课程 a '), [groups[0]])
  assert.deepEqual(findDeliveryGroups(groups, 'ＭＫＶ').map(group => group.files.map(file => file.name)), [['采访.zh.mkv']])
  const covers = findDeliveryGroups(groups, 'cover')
  assert.deepEqual([...deliveryFileKeys(covers, 'all')], [
    deliveryFileKey('lesson', 'cover.jpg'), deliveryFileKey('poster', 'cover.jpg'),
  ])
  assert.deepEqual(findDeliveryGroups(groups, '不存在'), [])
  assert.equal(groups[0].files.length, 7)
})

test('recovered files follow the original group and remain individually selectable', () => {
  const related = [{
    taskId: 'lesson',
    title: '课程',
    files: [
      { name: '课程.mp4', kind: 'video', primary: true },
      { name: '课程.fr.srt', kind: 'subtitle' },
      { name: '课程.fr.srt', kind: 'subtitle', recoveryTaskId: 'recovery' },
      { name: '课程.description', kind: 'details', recoveryTaskId: 'recovery', primary: true },
    ],
  }]
  assert.equal(deliveryFileKeys(related, 'common').size, 4)
  assert.deepEqual([...deliveryFileKeys(related, 'primary')], [deliveryFileKey('lesson', '课程.mp4')])
  assert.deepEqual([...deliveryFileKeys(findDeliveryGroups(related, 'fr'), 'subtitle')], [
    deliveryFileKey('lesson', '课程.fr.srt'),
    deliveryFileKey('lesson', '课程.fr.srt', 'recovery'),
  ])
})
