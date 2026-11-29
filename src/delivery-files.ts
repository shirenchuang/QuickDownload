import type { DeliveryFile, DeliveryPreview, OutputFile } from './api'

export const deliveryFileChoices = [
  ['common', '常用成品（音视频、字幕、封面）'],
  ['primary', '仅主成品'],
  ['subtitle', '仅字幕和文字稿'],
  ['transcription', '仅转写版本'],
  ['all', '全部文件'],
] as const

export type DeliveryFileChoice = typeof deliveryFileChoices[number][0]
type DeliveryGroups = DeliveryPreview['groups']
const commonFiles = new Set<OutputFile['kind']>(['video', 'audio', 'subtitle', 'cover'])
export const deliveryFileKey = (taskId: string, name: string, recoveryTaskId?: string) =>
  JSON.stringify(recoveryTaskId ? [taskId, name, recoveryTaskId] : [taskId, name])

const matchesChoice: Record<DeliveryFileChoice, (file: DeliveryFile) => boolean> = {
  common: file => !file.editingSource && !file.sourceTrack && (commonFiles.has(file.kind) || Boolean(file.recoveryTaskId)),
  primary: file => file.primary && !file.editingSource && !file.sourceTrack && !file.recoveryTaskId,
  subtitle: file => file.kind === 'subtitle',
  transcription: file => Boolean(file.transcription),
  all: () => true,
}

export function deliveryFileKeys(groups: DeliveryGroups, choice: DeliveryFileChoice): ReadonlySet<string> {
  return new Set(groups.flatMap(group => group.files.filter(matchesChoice[choice])
    .map(file => deliveryFileKey(group.taskId, file.name, file.recoveryTaskId))))
}

export function findDeliveryGroups(groups: DeliveryGroups, query: string): DeliveryGroups {
  const normalize = (text: string) => text.normalize('NFKC').toLocaleLowerCase()
  const term = normalize(query.trim())
  if (!term) return groups
  return groups.flatMap(group => {
    if (normalize(group.title).includes(term)) return [group]
    const files = group.files.filter(file => normalize(file.name).includes(term))
    return files.length ? [{ ...group, files }] : []
  })
}
