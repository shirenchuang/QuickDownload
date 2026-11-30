import type { EnqueuePreview, PlanReviewRow, SimulatedPlanRow } from './api'

export const planOutcomeLabels = {
  download: '预计下载', pending: '待核对', filtered: '筛选跳过', archived: '归档跳过',
  paused: '暂停后等待', duplicate: '重复项', reuse: '复用成品', excluded: '已排除',
} as const

export type PlanOutcome = keyof typeof planOutcomeLabels

type PlanRowContext = {
  firstBoundary: number
  firstArchive: number
  excluded: ReadonlySet<string>
  excludedNoAudio: ReadonlySet<string>
  duplicateOnly: boolean
  mergeRequested: boolean
  saveCopy?: true
}

export function missingPlanDetails(row: SimulatedPlanRow) {
  return Boolean(row.warning && !row.filtered && !row.sourceId && !row.files.length && !row.sidecars?.length && !row.formatIds.length)
}

export function planReviewStatus(detail?: SimulatedPlanRow): PlanReviewRow['status'] {
  if (!detail) return 'notChecked'
  if (detail.filtered) return 'filtered'
  if (!missingPlanDetails(detail)) return 'reviewed'
  return detail.rateLimitedUntil === undefined ? 'missingDetails' : 'rateLimited'
}

export function planReviewAction(row: Pick<EnqueuePreview['rows'][number], 'key' | 'duplicate' | 'archived'>,
  index: number, status: PlanReviewRow['status'], context: PlanRowContext): PlanReviewRow['action'] {
  const { firstBoundary, firstArchive, excluded, excludedNoAudio, duplicateOnly, mergeRequested, saveCopy } = context
  if (excludedNoAudio.has(row.key)) return 'excludedNoAudio'
  if (excluded.has(row.key)) return 'excluded'
  if (index === firstBoundary) return index === firstArchive ? 'pauseOnArchive' : 'pauseOnFilter'
  if (row.duplicate && !duplicateOnly && !saveCopy) return mergeRequested ? 'reuse' : 'duplicate'
  if (firstBoundary >= 0 && index > firstBoundary) return 'afterPause'
  if (row.archived && !duplicateOnly && !saveCopy) return 'archived'
  if (status === 'filtered') return 'filtered'
  return duplicateOnly || saveCopy ? 'saveAgain' : 'queue'
}

export function planOutcome(action: PlanReviewRow['action'], status: PlanReviewRow['status']): PlanOutcome {
  switch (action) {
    case 'queue': case 'saveAgain': return status === 'reviewed' ? 'download' : 'pending'
    case 'archived': case 'pauseOnArchive': return 'archived'
    case 'filtered': case 'pauseOnFilter': return 'filtered'
    case 'afterPause': return 'paused'
    case 'duplicate': return 'duplicate'
    case 'reuse': return 'reuse'
    case 'excluded': case 'excludedNoAudio': case 'excludedManually': return 'excluded'
  }
}
