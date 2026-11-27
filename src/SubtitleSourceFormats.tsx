import { useState } from 'react'
import type { MediaItem } from './api'
import { maxSourceSubtitleFormats, sourceSubtitleExtension } from './subtitle-formats'
import { Icon } from './ui'
import './subtitle-picker.css'

const commonFormats = ['ass', 'srt', 'vtt', 'ttml', 'lrc', 'json3']

export function SubtitleSourceFormats({ value = [], items, disabled, onChange }: {
  value?: string[]
  items: MediaItem[]
  disabled: boolean
  onChange: (value: string[]) => void
}) {
  const [custom, setCustom] = useState('')
  const [error, setError] = useState('')
  const detected = new Set(items.flatMap(item => item.subtitles.flatMap(track => track.formats ?? [])))
  const available = [...new Set([...commonFormats, ...detected])]
    .filter(format => sourceSubtitleExtension(format) === format && !value.includes(format))
  const atLimit = value.length >= maxSourceSubtitleFormats

  function add(text: string) {
    const format = sourceSubtitleExtension(text)
    if (!format) {
      setError('请输入 1 至 12 位英文字母或数字，例如 SRV3。')
    } else if (value.includes(format)) {
      setError('该格式已在列表中。')
    } else if (!atLimit) {
      onChange([...value, format])
      setCustom('')
      setError('')
    }
  }

  function move(index: number, direction: -1 | 1) {
    const next = [...value]
    const other = index + direction
    next[index] = value[other]
    next[other] = value[index]
    onChange(next)
  }

  return <details className="subtitle-picker subtitle-source-formats">
    <summary>
      <span>来源格式优先级</span>
      <span className="subtitle-picker-value">{value.length ? value.map(format => format.toUpperCase()).join(' → ') : '自动选择'}<Icon name="chevron" tiny /></span>
    </summary>
    <div className="subtitle-picker-panel">
      <p>每条字幕按顺序选择来源提供的格式。无匹配时自动选择，文件保留原格式。</p>
      {value.length > 0 && <ol aria-label="来源字幕格式顺序" className="subtitle-format-order">
        {value.map((format, index) => {
          const label = format.toUpperCase()
          return <li key={format}>
            <strong>{label}</strong>
            <span>
              <button type="button" className="track-action" aria-label={'上移 ' + label} disabled={disabled || index === 0} onClick={() => move(index, -1)}>↑</button>
              <button type="button" className="track-action" aria-label={'下移 ' + label} disabled={disabled || index === value.length - 1} onClick={() => move(index, 1)}>↓</button>
              <button type="button" className="track-action" aria-label={'移除 ' + label} disabled={disabled} onClick={() => {
                onChange(value.filter(entry => entry !== format))
                setError('')
              }}>×</button>
            </span>
          </li>
        })}
      </ol>}
      {atLimit ? <p>已达到 {maxSourceSubtitleFormats} 种格式上限。</p> : <>
        <label className="subtitle-format-add">添加来源格式
          <select value="" disabled={disabled || !available.length} onChange={event => add(event.currentTarget.value)}>
            <option value="">{available.length ? '选择格式…' : '可用格式已选完'}</option>
            {available.map(format => <option key={format} value={format}>{format.toUpperCase()}{detected.has(format) ? ' · 来源可用' : ''}</option>)}
          </select>
        </label>
        <div className="subtitle-format-custom">
          <label>自定义扩展名
            <input value={custom} disabled={disabled} placeholder="如 DFXP" spellCheck={false} maxLength={12}
              aria-invalid={Boolean(error)}
              onChange={event => { setCustom(event.currentTarget.value); setError('') }}
              onKeyDown={event => { if (event.key === 'Enter') { event.preventDefault(); add(custom) } }} />
          </label>
          <button type="button" className="secondary-button" disabled={disabled || !custom.trim()} onClick={() => add(custom)}>添加</button>
        </div>
      </>}
      {error && <p className="dialog-error" role="alert">{error}</p>}
    </div>
  </details>
}
