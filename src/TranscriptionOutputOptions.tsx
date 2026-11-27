import type { TranscriptionFormat } from './api'
import type { TranscriptionLanguage } from './transcription'

export function TranscriptionOutputOptions({ language, format, includeTranscript, disabled, onLanguage, onFormat, onIncludeTranscript }: {
  language: TranscriptionLanguage
  format: TranscriptionFormat
  includeTranscript: boolean
  disabled: boolean
  onLanguage: (language: TranscriptionLanguage) => void
  onFormat?: (format: TranscriptionFormat) => void
  onIncludeTranscript: (includeTranscript: boolean) => void
}) {
  return <>
    <label>原声语言
      <select value={language} disabled={disabled} onChange={event => onLanguage(event.target.value as TranscriptionLanguage)}>
        <option value="auto">自动识别</option><option value="zh">中文</option><option value="en">英语</option>
      </select>
    </label>
    {onFormat && <label>字幕格式
      <select value={format} disabled={disabled} onChange={event => onFormat(event.target.value as TranscriptionFormat)}>
        <option value="srt">SRT 字幕（默认）</option>
        <option value="vtt">WebVTT 字幕</option>
        <option value="ass">ASS 字幕</option>
        <option value="lrc">LRC 歌词</option>
      </select>
    </label>}
    {format !== 'txt' && <label className="checkline transcription-text-option">
      <input type="checkbox" checked={includeTranscript} disabled={disabled}
        onChange={event => onIncludeTranscript(event.currentTarget.checked)} />
      同时保存纯文字稿 TXT
    </label>}
  </>
}
