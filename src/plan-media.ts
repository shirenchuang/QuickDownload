import type { PlannedVideoAudio, SourceTrackDescription } from './api'
import { audioChannelLabel } from './audio-preference'
import { fpsLabel } from './video-picture'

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

export function trackDimensions(track: SourceTrackDescription) {
  return track.height ? (track.width ? `${track.width}×${track.height}` : `${track.height} 像素高`) : undefined
}

const sourceTrackLabel: Record<SourceTrackDescription['kind'], string> = {
  video: '视频分轨',
  audio: '音轨',
  muxed: '自带声音',
  unknown: '轨道信息未知',
}

export function trackDescription(track: SourceTrackDescription) {
  return [sourceTrackLabel[track.kind], trackDimensions(track), track.dynamicRange, fpsLabel(track.fps), track.videoCodec,
    track.audioCodec, track.audioChannels && audioChannelLabel(track.audioChannels), track.note, track.language, track.id].filter(Boolean).join(' · ')
}
