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
  targets: { directory: string; includesMedia: boolean; detail?: SimulatedPlanRow }[],
) {
  const byPath = new Map(locations.map(location => [location.path, location]))
  type Group = {
    path: string
    storage: DownloadStorage
    sourceBytes: number
    approximate: boolean
    knownCount: number
    partialCount: number
    unknownCount: number
    uncheckedCount: number
  }
  const groups = new Map<string, Group>()
  for (const { directory, includesMedia, detail } of targets) {
    const storage = byPath.get(directory)
    if (!storage) continue
    const key = storage.kind === 'available' && storage.volume ? 'volume:' + storage.volume : 'path:' + directory
    const group = groups.get(key) ?? {
      path: directory, storage, sourceBytes: 0, approximate: false,
      knownCount: 0, partialCount: 0, unknownCount: 0, uncheckedCount: 0,
    }
    if (storage.kind === 'available' && group.storage.kind === 'available' && storage.freeBytes < group.storage.freeBytes) {
      group.storage = storage
    }
    if (includesMedia) {
      if (!detail) {
        group.uncheckedCount += 1
      } else if (detail.sourceBytes === null) {
        group.unknownCount += 1
      } else {
        group.sourceBytes += detail.sourceBytes
        group.approximate ||= detail.approximate
        if (detail.sourceSizeIncomplete) group.partialCount += 1
        else group.knownCount += 1
      }
    }
    groups.set(key, group)
  }
  return [...groups.values()].map(group => ({
    ...group,
    shortfall: group.storage.kind === 'available' ? Math.max(0, group.sourceBytes - group.storage.freeBytes) : 0,
  }))
}

export function storageWarning(group: ReturnType<typeof storageGroups>[number]): string | undefined {
  if (storageNeedsAttention(group.storage)) return storageLabel(group.storage)
  if (group.shortfall > 0) return `空间可能不足，已知源文件比可用空间多约 ${formatSize(group.shortfall)}。`
}

export function storageCoverage(group: ReturnType<typeof storageGroups>[number]): string {
  return [
    group.knownCount > 0 && `${group.knownCount} 项已查到大小`,
    group.partialCount > 0 && `${group.partialCount} 项仅查到部分轨道`,
    group.unknownCount > 0 && `${group.unknownCount} 项大小未知`,
    group.uncheckedCount > 0 && `${group.uncheckedCount} 项待核对`,
  ].filter(Boolean).join(' · ')
}
