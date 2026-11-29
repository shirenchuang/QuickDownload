import type { PlannedVideoAudio, SimulatedPlanRow } from './api'

export const planFormatCheckLabels = {
  selected: '所选轨道已通过试读',
  all: '已按「检查全部格式」选出可用轨道',
} as const

export const videoAudioLabels: Record<PlannedVideoAudio, string> = {
  source: '预计保留原音轨',
  merge: '预计自动合并音轨',
  silent: '预计无音轨',
  unknown: '音轨待确认',
}

export function videoAudioSummary(states?: PlannedVideoAudio[]) {
  if (!states?.length) return
  if (states.length === 1) return videoAudioLabels[states[0]]
  if (states.includes('silent')) {
    return states.includes('unknown') ? '部分成品预计无音轨，另有成品的音轨待确认' : '部分成品预计无音轨'
  }
  return states.includes('unknown') ? '部分成品的音轨待确认' : '预计各成品均含音轨'
}

export function trackDimensions(track: NonNullable<SimulatedPlanRow['tracks']>[number]) {
  return track.height ? (track.width ? `${track.width}×${track.height}` : `${track.height} 像素高`) : undefined
}
