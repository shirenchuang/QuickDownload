import { useState } from 'react'
import { api, message } from './api'
import type { Subscription, SubscriptionFile, SubscriptionFileResult } from './api'
import { describeContent } from './download-content'
import { Icon, Modal } from './ui'
import './task-files.css'

type Props = {
  entries: Subscription[]
  disabled: boolean
  onImported: (result: SubscriptionFileResult) => void
  onExported: (count: number) => void
}

export function SubscriptionFiles(props: Props) {
  const [open, setOpen] = useState(false)
  return <>
    <button type="button" className="secondary-button" disabled={props.disabled} onClick={() => setOpen(true)}>
      <Icon name="folder" />订阅文件
    </button>
    {open && <SubscriptionFileDialog {...props} onClose={() => setOpen(false)} />}
  </>
}

function SubscriptionFileDialog({ entries, onImported, onExported, onClose }: Props & { onClose: () => void }) {
  const [screen, setScreen] = useState<'menu' | 'export' | 'import'>('menu')
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState('')
  const [includeChecked, setIncludeChecked] = useState(true)
  const [checked, setChecked] = useState<ReadonlySet<string>>(() => new Set())
  const [file, setFile] = useState<SubscriptionFile>()
  const ids = entries.filter(item => checked.has(item.id)).map(item => item.id)
  const positions = file?.rows.flatMap((_, index) => checked.has(String(index)) ? [index] : []) ?? []
  const nextCount = screen === 'export' ? ids.length : positions.length

  function toggle(key: string) {
    setChecked(previous => {
      const next = new Set(previous)
      if (!next.delete(key)) next.add(key)
      return next
    })
  }

  function showExport() {
    setChecked(new Set(entries.map(item => item.id)))
    setError('')
    setScreen('export')
  }

  async function readFile() {
    setBusy(true)
    setError('')
    try {
      const imported = await api.importSubscriptionFile()
      if (!imported) return
      setFile(imported)
      setChecked(new Set(imported.rows.flatMap((row, index) => row.duplicate || row.reason ? [] : [String(index)])
        .slice(0, imported.remaining)))
      setScreen('import')
    } catch (failure) {
      setError(message(failure))
    } finally {
      setBusy(false)
    }
  }

  async function save() {
    if (busy || !nextCount) return
    setBusy(true)
    setError('')
    try {
      if (screen === 'export') {
        const count = await api.exportSubscriptionFile(ids, includeChecked)
        if (count === null) return
        onExported(count)
      } else if (file) {
        onImported(await api.addSubscriptionFile(file.token, positions))
      }
      onClose()
    } catch (failure) {
      setError(message(failure))
    } finally {
      setBusy(false)
    }
  }

  return <Modal title={screen === 'export' ? '导出来源订阅' : screen === 'import' ? '核对导入订阅' : '来源订阅文件'}
    onClose={onClose} closeDisabled={busy} className="task-file-dialog">
    {screen === 'menu' && <>
      <p className="detail-text">用 JSON 文件迁移订阅的链接、检查频率、筛选规则和下载设置。</p>
      <div className="dialog-actions">
        <button type="button" className="secondary-button" disabled={busy || !entries.length} onClick={showExport}>选择要导出的订阅</button>
        <button type="button" className="primary-button" disabled={busy} onClick={() => void readFile()} data-autofocus>
          <Icon name="folder" />{busy ? '正在读取…' : '打开订阅文件…'}
        </button>
      </div>
    </>}
    {screen === 'export' && <>
      <label className="checkline">
        <input type="checkbox" checked={includeChecked} onChange={event => setIncludeChecked(event.target.checked)} disabled={busy} />
        带上已检查记录，接收端可接续跟踪
      </label>
      <p className="detail-text">文件包含订阅来源的原始链接，分享前请核对。</p>
      <ul className="task-file-list" aria-label="可导出的订阅">
        {entries.map(item => <li key={item.id}><label>
          <input type="checkbox" checked={checked.has(item.id)} disabled={busy} onChange={() => toggle(item.id)} aria-label={item.name} />
          <span><strong>{item.name}</strong><small>{item.url}</small></span>
        </label></li>)}
      </ul>
    </>}
    {screen === 'import' && file && <>
      <p className="detail-text task-file-name">{file.fileName} · {file.rows.length} 个订阅 · 本机可再添加 {file.remaining} 个</p>
      <p className="detail-text">导入后的订阅为暂停状态。启用后，可按已有检查记录继续跟踪，或在首次完整检查时登记现有条目。</p>
      <ul className="task-file-list" aria-label="文件中的订阅">
        {file.rows.map((row, index) => {
          const key = String(index)
          const selected = checked.has(key)
          return <li key={key}><label>
            <input type="checkbox" checked={selected} disabled={busy || row.duplicate || Boolean(row.reason)
              || (!selected && positions.length >= file.remaining)} onChange={() => toggle(key)} aria-label={row.name} />
            <span>
              <strong>{row.name}</strong><small>{row.url}</small>
              <small>每 {row.intervalMinutes} 分钟 · {describeContent(row.options)} · 扫描 {row.rules.scanLimit} 项
                {row.rules.recentDays !== undefined && ` · 最近 ${row.rules.recentDays} 天`}</small>
              {(row.rules.includeTitles || row.rules.excludeTitles) && <small>
                {[row.rules.includeTitles && '包含 ' + row.rules.includeTitles, row.rules.excludeTitles && '排除 ' + row.rules.excludeTitles].filter(Boolean).join(' · ')}
              </small>}
              <small>{row.initialized ? '接续已检查的 ' + row.checkedCount + ' 项' : '首次完整检查登记现有条目'}</small>
              {(row.duplicate || row.reason) && <small className="task-file-alert">{row.duplicate ? '此来源已经订阅' : row.reason}</small>}
            </span>
          </label></li>
        })}
      </ul>
    </>}
    {error && <p className="dialog-error" role="alert">{error}</p>}
    {screen !== 'menu' && <div className="dialog-actions">
      <button type="button" className="secondary-button" disabled={busy} onClick={() => { setError(''); setScreen('menu') }}>返回</button>
      <button type="button" className="primary-button" disabled={busy || !nextCount} onClick={() => void save()}>
        {busy ? '正在处理…' : screen === 'export' ? '导出 ' + nextCount + ' 个订阅…' : '导入 ' + nextCount + ' 个订阅'}
      </button>
    </div>}
  </Modal>
}
