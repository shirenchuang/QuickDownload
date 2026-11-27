import type { HistoryMergeMode } from './api'

export const minMergeInputs = 2
export const maxMergeInputs = 24

export const mergeModes: Record<HistoryMergeMode, { label: string; format: 'MP4' | 'MKV'; description: string }> = {
  compatible: {
    label: '兼容 MP4',
    format: 'MP4',
    description: '按首段画面比例适配，最高全高清。仅使用主视频和第一条音轨，输出 30 fps H.264 与双声道 AAC，缺音频时补静音。适用于 SDR。',
  },
  copy: {
    label: '快速 MKV',
    format: 'MKV',
    description: '轨道顺序与参数一致时直接拼接，可保留兼容的音视频和内嵌字幕轨道。',
  },
}
