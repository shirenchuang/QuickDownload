import type { BatchMergeRequest } from './api'
import { maxMergeInputs, mergeModes, minMergeInputs } from './merge-modes'
import { Icon } from './ui'
import './batch-merge-options.css'

type Props = {
  value: BatchMergeRequest | null
  onChange: (value: BatchMergeRequest | null) => void
  disabled: boolean
  unavailable: string | null
  titleInvalid: boolean
  selectedCount: number
}

export function BatchMergeOptions({ value, onChange, disabled, unavailable, titleInvalid, selectedCount }: Props) {
  return <details className="batch-merge-options">
    <summary>
      <span>下载后合并</span>
      <span className="batch-merge-summary">{value ? mergeModes[value.mode].label : '未启用'}<Icon name="chevron" tiny /></span>
    </summary>
    <div className="batch-merge-fields">
      <label className="checkline">
        <input type="checkbox" checked={value !== null} disabled={disabled || (!value && unavailable !== null)}
          onChange={event => onChange(event.currentTarget.checked ? { mode: 'compatible' } : null)} />
        <span>自动合并视频</span>
      </label>
      {value && <>
        <label>合并格式
          <select value={value.mode} disabled={disabled} onChange={event => onChange({
            ...value, mode: event.currentTarget.value === 'copy' ? 'copy' : 'compatible',
          })}>
            <option value="compatible">{mergeModes.compatible.label}</option>
            <option value="copy">{mergeModes.copy.label}</option>
          </select>
        </label>
        <p>{mergeModes[value.mode].description}</p>
        <label>合并成品名称（可选）
          <input type="text" value={value.title ?? ''} placeholder="留空自动命名" disabled={disabled} aria-invalid={titleInvalid}
            onChange={event => onChange({ ...value, title: event.currentTarget.value })} />
        </label>
      </>}
      <p>{selectedCount > 1 ? `按入队顺序合并所选的 ${selectedCount} 个条目。` : '按入队顺序合并所选条目。'}每个条目的主视频按成品顺序排列，合计 {minMergeInputs}–{maxMergeInputs} 个文件。保留原视频并复用匹配的任务或成品。</p>
      {unavailable && <p className="batch-merge-unavailable">{unavailable}</p>}
    </div>
  </details>
}
