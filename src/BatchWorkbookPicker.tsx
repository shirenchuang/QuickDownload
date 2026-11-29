import { useState } from 'react'
import { api, message } from './api'
import type { BatchImport, WorkbookPreview } from './api'
import { Icon } from './ui'
import './batch-workbook-picker.css'

export function BatchWorkbookPicker({ initial, existing, disabled, onBusyChange, onClose, onAdd }: {
  initial: WorkbookPreview
  existing: ReadonlySet<string>
  disabled: boolean
  onBusyChange: (busy: boolean) => void
  onClose: () => void
  onAdd: (file: BatchImport) => void
}) {
  const [preview, setPreview] = useState(initial)
  const [reading, setReading] = useState(false)
  const [error, setError] = useState('')
  const [firstRow, setFirstRow] = useState('')
  const [lastRow, setLastRow] = useState('')
  const selection = preview.selection
  const selectedColumn = preview.columns.find(column => column.index === selection?.index)
  const busy = disabled || reading
  const remaining = Math.max(0, preview.limit - existing.size)
  const fresh = selection?.links.filter(link => !existing.has(link.url)) ?? []
  const tooMany = Boolean(selection && (selection.validCount > preview.limit || fresh.length > remaining))
  const prefix = !remaining ? undefined : fresh.slice(0, remaining).at(-1)
  const changedRange = Boolean(selection && (
    firstRow !== String(selection.firstRow ?? '') || lastRow !== String(selection.lastRow ?? '')
  ))

  async function read(sheet: number, column?: number, from?: number, to?: number) {
    setReading(true)
    onBusyChange(true)
    setError('')
    try {
      const result = await api.inspectBatchWorkbook({ importId: initial.importId, sheet, column, firstRow: from, lastRow: to })
      setPreview(result)
      setFirstRow(String(result.selection?.firstRow ?? ''))
      setLastRow(String(result.selection?.lastRow ?? ''))
    } catch (failure) {
      setError(message(failure))
    } finally {
      setReading(false)
      onBusyChange(false)
    }
  }

  function changeRange() {
    if (!selection) return
    const from = firstRow ? Number(firstRow) : undefined
    const to = lastRow ? Number(lastRow) : undefined
    const validRow = (value?: number) => value === undefined ||
      (Number.isInteger(value) && value >= 1 && value <= selection.maxRow)
    if (!validRow(from) || !validRow(to) || (from ?? 1) > (to ?? selection.maxRow)) {
      setError(`请填写 1 到 ${selection.maxRow} 的行号，起始行须在结束行之前或相同。`)
      return
    }
    void read(preview.sheet, selection.index, from, to)
  }

  function append() {
    if (!selection || !selectedColumn || busy || tooMany || changedRange) return
    const column = selectedColumn.heading || selectedColumn.letter + ' 列'
    onAdd({
      fileName: `${preview.fileName} · ${preview.sheets[preview.sheet]} · ${column}`,
      urls: selection.links.map(link => link.url),
      titles: Object.fromEntries(selection.links.flatMap(link => link.title ? [[link.url, link.title]] : [])),
      duplicates: selection.duplicates,
      invalid: selection.invalid,
      ignored: selection.ignored,
      limit: preview.limit,
    })
  }

  return <fieldset className="batch-workbook" disabled={busy} aria-busy={reading}>
    <legend>选择 Excel 链接</legend>
    <p className="batch-workbook-name" title={preview.fileName}>{preview.fileName}</p>
    <div className="batch-workbook-fields">
      <label>工作表
        <select value={preview.sheet} onChange={event => void read(Number(event.currentTarget.value))}>
          {preview.sheets.map((name, index) => <option key={index} value={index}>{name}</option>)}
        </select>
      </label>
      <label>链接列
        <select value={selection?.index ?? ''} disabled={!selection}
          onChange={event => void read(preview.sheet, Number(event.currentTarget.value))}>
          {!selection && <option value="">未找到链接列</option>}
          {preview.columns.map(column => <option key={column.index} value={column.index}>
            {column.letter} 列{column.heading ? ' · ' + column.heading : ''}（{column.totalLinks} 条）
          </option>)}
        </select>
      </label>
    </div>
    {reading && <p className="field-hint" role="status">正在核对工作表…</p>}
    {!reading && (!selection || selection.validCount === 0) &&
      <p className="field-hint" role="status">当前选择没有可导入的 HTTP 或 HTTPS 链接。</p>}
    {selection && <>
      <p className="batch-workbook-summary" role="status">{selection.validCount} 条唯一链接
        {selection.duplicates > 0 && ` · 重复 ${selection.duplicates} 条`}
        {selection.invalid > 0 && ` · 无效 ${selection.invalid} 项`}
        {selection.ignored > 0 && ` · 忽略 ${selection.ignored} 项`}
      </p>
      {selection.links.length > 0 && <ol className="batch-workbook-links" aria-label="链接示例">
        {selection.links.slice(0, 3).map(link => <li key={link.row + ':' + link.url}>
          <small>第 {link.row} 行</small>
          <span title={link.url}>{link.title && <strong>{link.title}</strong>}{link.url}</span>
        </li>)}
      </ol>}
      <details className="batch-workbook-range" open={tooMany || undefined}>
        <summary>限定行范围{selection.firstRow !== null || selection.lastRow !== null ?
          ` · 第 ${selection.firstRow ?? 1}–${selection.lastRow ?? selection.maxRow} 行` : ''}</summary>
        <div className="batch-workbook-fields">
          <label>起始行
            <input type="number" min={1} max={selection.maxRow} placeholder="第一行" value={firstRow}
              onChange={event => { setFirstRow(event.currentTarget.value); setError('') }} />
          </label>
          <label>结束行
            <input type="number" min={1} max={selection.maxRow} placeholder="最后一行" value={lastRow}
              onChange={event => { setLastRow(event.currentTarget.value); setError('') }} />
          </label>
        </div>
        <button className="secondary-button" type="button" onClick={changeRange} disabled={!changedRange}>核对行范围</button>
      </details>
      {tooMany && <p className="field-hint">当前列表还能加入 {remaining} 条。可限定行范围后加入。</p>}
      {tooMany && prefix && <button className="media-link-button" type="button" disabled={changedRange}
        onClick={() => void read(preview.sheet, selection.index, selection.firstRow ?? undefined, prefix.row)}>
        预览前 {Math.min(fresh.length, remaining)} 条新链接
      </button>}
    </>}
    {error && <p className="dialog-error" role="alert">{error}</p>}
    <div className="batch-workbook-actions">
      <button className="secondary-button" type="button" onClick={onClose}>关闭表格预览</button>
      <button className="primary-button" type="button"
        disabled={!selection?.validCount || tooMany || changedRange} onClick={append}>
        <Icon name="list" tiny />加入批量列表
      </button>
    </div>
  </fieldset>
}
