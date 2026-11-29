import type { DownloadOptions, RetryChange, RetryEdit } from './api'

export const retryChangeLabels: Record<RetryChange, string> = {
  automaticFormat: '改用自动选轨',
  removeQualityCap: '取消画质上限，改用最高可用画质',
  allowAudioFallback: '音轨语言无匹配时可选其他语言',
  allowCodecFallback: '视频编码无匹配时可选其他编码',
  allowPictureFallback: '画面规格无匹配时可选其他规格',
  wholeHls: '从所选 HLS 分段改为整条下载',
}

export function suggestedRetry(edit?: RetryEdit) {
  if (!edit?.changes.length) return
  const label = edit.changes.includes('automaticFormat') ? '核对自动选轨' :
    edit.changes.includes('removeQualityCap') ? '核对最高可用画质' :
    edit.changes.includes('wholeHls') ? '核对整条下载' : '核对可用轨道'
  const note = edit.changes.map(change => retryChangeLabels[change]).join('。') + '。'
  return { label, note, options: edit.options }
}

export function replacementSettings(original: DownloadOptions) {
  const { advanced } = original
  const options: DownloadOptions = { ...original, subtitleTracks: undefined, hlsSections: undefined }
  const changes: string[] = []
  if (advanced?.formatSelector?.trim()) {
    options.advanced = { ...advanced, formatSelector: null, audioMultistreams: false, videoMultistreams: false }
    changes.push('手动选轨已改为自动选轨')
  }
  if (original.subtitleTracks?.length) changes.push('请重新核对所选字幕')
  const note = changes.length ? changes.join('。') + '。' : '已沿用原任务的输出设置与保存位置。'
  return { options, note }
}
