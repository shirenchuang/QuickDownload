import { useId, useState } from 'react'
import type { FormEvent } from 'react'
import { message } from './api'
import { Modal } from './ui'

const calendarOptions: Intl.DateTimeFormatOptions = {
  year: 'numeric', month: '2-digit', day: '2-digit', hour: '2-digit', minute: '2-digit', hourCycle: 'h23',
}
const calendar = new Intl.DateTimeFormat('zh-CN', calendarOptions)
const detailedCalendar = new Intl.DateTimeFormat('zh-CN', { ...calendarOptions, second: '2-digit' })

export function displaySchedule(timestamp: number, withSeconds = false) {
  return (withSeconds ? detailedCalendar : calendar).format(timestamp * 1000)
}

export function parseSchedule(value: string) {
  const date = new Date(value)
  const time = date.getTime()
  if (!/^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}$/.test(value) || !Number.isFinite(time)) return null
  return localDateTime(date) === value && time > Date.now() ? time / 1000 : null
}

function localDateTime(date: Date) {
  return new Date(date.getTime() - date.getTimezoneOffset() * 60_000).toISOString().slice(0, 16)
}

export function scheduleInputValue(timestamp: number) {
  return localDateTime(new Date(timestamp * 1000))
}

export function EditSchedule({ timestamp, title = '修改计划开始时间', onSave, onClose }:
  { timestamp?: number; title?: string; onSave: (at: number) => Promise<void>; onClose: () => void }) {
  const [value, setValue] = useState(() => timestamp === undefined ? '' : scheduleInputValue(timestamp))
  const [error, setError] = useState('')
  const [saving, setSaving] = useState(false)

  async function submit(event: FormEvent) {
    event.preventDefault()
    const at = parseSchedule(value)
    if (at === null) {
      setError('请选择晚于当前时间的计划开始时间。')
      return
    }
    setSaving(true)
    setError('')
    try {
      await onSave(at)
      onClose()
    } catch (failure) {
      setError(message(failure))
    } finally {
      setSaving(false)
    }
  }

  return <Modal title={title} onClose={onClose} closeDisabled={saving}>
    <form onSubmit={event => void submit(event)}>
      <label className="batch-field">开始时间（本机时间）
        <input type="datetime-local" value={value} disabled={saving} data-autofocus
          onChange={event => { setValue(event.target.value); setError('') }} />
      </label>
      {error && <p className="dialog-error" role="alert">{error}</p>}
      <div className="dialog-actions">
        <button type="button" className="secondary-button" onClick={onClose} disabled={saving}>取消</button>
        <button type="submit" className="primary-button" disabled={saving}>{saving ? '正在保存…' : '保存时间'}</button>
      </div>
    </form>
  </Modal>
}

type Props = { value: string | null; onChange: (value: string | null) => void; disabled: boolean; openWhenScheduled?: boolean }

export function SchedulePicker({ value, onChange, disabled, openWhenScheduled }: Props) {
  const descriptionId = useId()
  return <details className="advanced" open={openWhenScheduled ? value !== null : undefined}>
    <summary>{value === null ? '计划开始' : '计划开始 · 已启用'}</summary>
    <label className="checkline schedule-toggle">
      <input type="checkbox" checked={value !== null} disabled={disabled}
        onChange={event => onChange(event.target.checked ? '' : null)} />
      <span>按指定时间开始</span>
    </label>
    {value !== null && <div className="fields">
      <label>开始时间（本机时间）
        <input type="datetime-local" value={value} onChange={event => onChange(event.target.value)}
          placeholder="YYYY-MM-DDTHH:mm" disabled={disabled} aria-describedby={descriptionId} />
      </label>
    </div>}
    {value !== null && <p className="field-hint" id={descriptionId}>到点后会自动排队。若当时应用已关闭或设备正在休眠，恢复运行后再排队。</p>}
  </details>
}

