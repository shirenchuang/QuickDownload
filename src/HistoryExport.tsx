import { useState } from 'react'
import type { FormEvent } from 'react'
import { api, message } from './api'
import type { HistoryExportFormat } from './api'
import { Icon, Modal } from './ui'

type Props = {
  total: number
  searchIds: string[] | null
  scope?: { label: string; ids: string[] }
  onExported: (count: number) => void
}

export function HistoryExport({ total, searchIds, scope, onExported }: Props) {
  const [open, setOpen] = useState(false)
  return <>
    <button className="secondary-button" type="button" disabled={total === 0} onClick={() => setOpen(true)}>
      <Icon name="arrow" />导出历史
    </button>
    {open && <ExportDialog total={total} searchIds={searchIds} scope={scope}
      onExported={onExported} onClose={() => setOpen(false)} />}
  </>
}

function ExportDialog({ total, searchIds, scope, onExported, onClose }: Props & { onClose: () => void }) {
  const [format, setFormat] = useState<HistoryExportFormat>('csv')
  const [searchOnly, setSearchOnly] = useState(Boolean(searchIds?.length))
  const [saving, setSaving] = useState(false)
  const [error, setError] = useState('')
  const count = searchOnly ? searchIds?.length ?? 0 : total

  async function submit(event: FormEvent) {
    event.preventDefault()
    if (saving || count === 0) return
    setSaving(true)
    setError('')
    try {
      const exported = await api.exportHistory(format, searchOnly ? searchIds ?? [] : scope?.ids)
      if (exported !== null) {
        onClose()
        onExported(exported)
      }
    } catch (failure) {
      setError(message(failure))
    } finally {
      setSaving(false)
    }
  }

  return <Modal title="导出下载历史" onClose={() => { if (!saving) onClose() }}>
    <form onSubmit={event => void submit(event)}>
      <div className="history-export-fields">
        <label>导出范围
          <select value={searchOnly ? 'search' : 'all'} onChange={event => setSearchOnly(event.target.value === 'search')} disabled={saving} data-autofocus>
            <option value="all">{scope?.label ?? '全部历史'} · {total} 项</option>
            {searchIds !== null && <option value="search" disabled={searchIds.length === 0}>当前搜索结果 · {searchIds.length} 项</option>}
          </select>
        </label>
        <label>文件格式
          <select value={format} onChange={event => setFormat(event.target.value as HistoryExportFormat)} disabled={saving}>
            <option value="csv">CSV（表格）</option>
            <option value="json">JSON（结构化记录）</option>
          </select>
        </label>
      </div>
      {error && <p className="dialog-error" role="alert">{error}</p>}
      <div className="dialog-actions">
        <button className="secondary-button" type="button" onClick={onClose} disabled={saving}>取消</button>
        <button className="primary-button" type="submit" disabled={saving || count === 0}>{saving ? '正在导出…' : '选择保存位置…'}</button>
      </div>
    </form>
  </Modal>
}
