import { useState } from 'react'
import { api, message } from './api'
import type { DownloadOptions, PendingPresetPlan, PendingPresetResult, Task } from './api'
import { portableOptions } from './Presets'
import type { DownloadPreset } from './Presets'
import { displaySchedule } from './SchedulePicker'
import { Icon, Modal } from './ui'
import './batch-media.css'
import './pending-move.css'

export default function PendingPresetDialog({ tasks, presets, describe, onApplied, onClose }: {
  tasks: Task[]
  presets: DownloadPreset[]
  describe: (options: DownloadOptions) => string
  onApplied: () => Promise<void>
  onClose: () => void
}) {
  const [presetId, setPresetId] = useState('')
  const [plan, setPlan] = useState<PendingPresetPlan>()
  const [receipt, setReceipt] = useState<PendingPresetResult>()
  const [working, setWorking] = useState<'preview' | 'apply'>()
  const [restart, setRestart] = useState(false)
  const [error, setError] = useState('')
  const ids = tasks.map(task => task.id)
  const selected = presets.find(preset => preset.id === presetId)
  const rows = plan?.rows ?? []
  const restarted = rows.filter(row => row.kind === 'restart').length
  const changed = rows.filter(row => row.kind === 'change').length + restarted

  async function preview(id: string) {
    setPresetId(id)
    setPlan(undefined)
    setRestart(false)
    setError('')
    const preset = presets.find(entry => entry.id === id)
    if (!preset) return
    setWorking('preview')
    try {
      setPlan(await api.previewPendingPreset(ids, portableOptions(preset.options)))
    } catch (failure) {
      setError(message(failure))
    } finally {
      setWorking(undefined)
    }
  }

  async function apply() {
    if (!selected || !plan || working || !changed || (restarted && !restart)) return
    setWorking('apply')
    setError('')
    try {
      setReceipt(await api.applyPendingPreset(ids, portableOptions(selected.options), plan.token, restart))
      await onApplied()
    } catch (failure) {
      setError(message(failure))
      setPlan(undefined)
    } finally {
      setWorking(undefined)
    }
  }

  const shownRows = receipt ? rows.filter(row => row.kind === 'skipped' || row.kind === 'current') : rows

  return <Modal title="更换下载方案" className="batch-media-dialog pending-move pending-preset" onClose={onClose} closeDisabled={Boolean(working)}>
    <div className="batch-media-body">
      {receipt ? <div className="pending-move-result" role="status">
        <Icon name="check" /><div><strong>已更换 {receipt.changed} 项下载方案</strong>
          {receipt.restarted > 0 && <p>{receipt.restarted} 项会从头下载。</p>}
          {receipt.keptStaging > 0 && <p>{receipt.keptStaging} 项的旧暂存目录仍保留在原位置。</p>}
        </div>
      </div> : <>
        <p className="field-hint">已选 {tasks.length} 项。画质、格式和字幕等选项会按所选方案更新，原保存位置和计划开始时间会保留。</p>
        <div className="batch-media-options">
          <label>使用哪套方案
            <select value={presetId} disabled={Boolean(working)} data-autofocus onChange={event => void preview(event.currentTarget.value)}>
              <option value="">选择下载方案…</option>
              {presets.map(preset => <option key={preset.id} value={preset.id}>{preset.name}</option>)}
            </select>
          </label>
        </div>
        {selected && <p className="field-hint">新成品 · {describe(selected.options)}</p>}
        {working && <p className="field-hint" role="status">{working === 'preview' ? '正在核对所选任务…' : '正在保存下载方案…'}</p>}
        {plan && <p className="field-hint" role="status">
          {changed ? `可更换 ${changed} 项` : '没有可更换的任务'}
          {rows.length > changed && ` · 保留现状 ${rows.length - changed} 项`}
        </p>}
      </>}
      {shownRows.length > 0 && <ul className="pending-move-rows" aria-label="下载方案核对结果">
        {shownRows.map(row => <li key={row.id}>
          <strong>{row.title}</strong>
          {row.current && <span>当前 · {describe(row.current)}</span>}
          {row.destination && <span title={row.destination}>{row.destination}</span>}
          <small>{row.kind === 'current' ? '已使用相同设置' : row.kind === 'skipped' ? row.reason :
            row.kind === 'restart' ? '已有下载进度，应用后会从头下载' : '将使用新方案'}
            {row.kind !== 'skipped' && row.status === 'paused' && ' · 保持暂停'}
            {row.kind !== 'skipped' && row.scheduledAt != null && ` · 计划 ${displaySchedule(row.scheduledAt)}`}
          </small>
        </li>)}
      </ul>}
      {!receipt && restarted > 0 && <label className="checkline pending-move-restart">
        <input type="checkbox" checked={restart} disabled={Boolean(working)} onChange={event => setRestart(event.currentTarget.checked)} />
        同意这 {restarted} 项从头下载并清理原暂存文件
      </label>}
      {error && <p className="dialog-error" role="alert">{error}</p>}
    </div>
    <div className="dialog-actions">
      {receipt ? <button className="primary-button" type="button" disabled={Boolean(working)} onClick={onClose}>完成</button> : <>
        <button className="secondary-button" type="button" disabled={Boolean(working)} onClick={onClose}>取消</button>
        {selected && !plan && !working && <button className="secondary-button" type="button" onClick={() => void preview(selected.id)}>重新核对</button>}
        <button className="primary-button" type="button" disabled={Boolean(working) || !changed || (restarted > 0 && !restart)}
          onClick={() => void apply()}>{changed ? `应用到 ${changed} 项` : '应用方案'}</button>
      </>}
    </div>
  </Modal>
}
