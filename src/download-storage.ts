import type { DownloadStorage, EnqueuePreview, SimulatedPlanRow } from './api'
import { formatSize } from './size-limits'

const storageNotes = {
  disconnected: '目标磁盘未连接',
  missing: '找不到所选文件夹',
  notDirectory: '保存路径被文件占用',
  readOnly: '目标磁盘为只读',
  inaccessible: '无法访问保存位置',
  unknown: '暂时无法读取可用空间',
}

export function storageLabel(storage: DownloadStorage): string {
  if (storage.kind !== 'available') return storageNotes[storage.kind]
  return storage.freeBytes ? `可用空间 ${formatSize(storage.freeBytes)}` : '目标磁盘可用空间为 0 B'
}

export function storageNeedsAttention(storage: DownloadStorage) {
  return storage.kind === 'available' ? storage.freeBytes === 0 : storage.kind !== 'unknown'
}

export function storageGroups(
  locations: EnqueuePreview['storage'],
  targets: { directory: string; detail?: SimulatedPlanRow }[],
) {
  const byPath = new Map(locations.map(location => [location.path, location]))
  type Group = {
    path: string
    storage: DownloadStorage
    sourceBytes: number
    approximate: boolean
    count: number
  }
  const groups = new Map<string, Group>()
  for (const { directory, detail } of targets) {
    const storage = byPath.get(directory)
    if (!storage) continue
    const key = storage.kind === 'available' && storage.volume ? 'volume:' + storage.volume : 'path:' + directory
    const group = groups.get(key) ?? { path: directory, storage, sourceBytes: 0, approximate: false, count: 0 }
    if (storage.kind === 'available' && group.storage.kind === 'available' && storage.freeBytes < group.storage.freeBytes) {
      group.storage = storage
    }
    if (detail?.sourceBytes != null) {
      group.sourceBytes += detail.sourceBytes
      group.approximate ||= detail.approximate
      group.count += 1
    }
    groups.set(key, group)
  }
  return [...groups.values()].map(group => ({
    ...group,
    mayRunOut: group.storage.kind === 'available' && group.sourceBytes > group.storage.freeBytes,
  }))
}
