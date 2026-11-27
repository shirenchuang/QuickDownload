import { useState } from 'react'
import { api, message } from './api'
import type { HistoryRelinkPlan, HistoryRelinkReceipt } from './api'
import { Icon } from './ui'
import './relink-outputs.css'

export function RelinkOutputs({ ids, single = false, onBusy, onComplete }: {
  ids: string[]
  single?: boolean
  onBusy: (busy: boolean) => void
  onComplete?: () => void
}) {
  const [plan, setPlan] = useState<HistoryRelinkPlan>()
  const [included, setIncluded] = useState<Set<string>>(new Set())
  const [receipt, setReceipt] = useState<HistoryRelinkReceipt>()
  const [working, setWorking] = useState<'choose' | 'confirm'>()
  const [error, setError] = useState('')
  const selected = plan?.rows.filter(row => included.has(row.id)) ?? []

  async function choose() {
    setWorking('choose')
    onBusy(true)
    setError('')
    try {
      const preview = await api.previewHistoryRelink(ids.slice(0, 500), single)
      if (!preview) return
      setPlan(preview)
      setReceipt(undefined)
      setIncluded(new Set(preview.rows.map(row => row.id)))
    } catch (failure) {
      setError(message(failure))
    } finally {
      setWorking(undefined)
      onBusy(false)
    }
  }

  async function confirm() {
    if (!plan || !selected.length) return
    setWorking('confirm')
    onBusy(true)
    setError('')
    try {
      const saved = await api.confirmHistoryRelink(plan.token, selected.map(row => row.id))
      setReceipt(saved)
      setPlan(undefined)
      if (saved.updated) onComplete?.()
    } catch (failure) {
      setPlan(undefined)
      setError(message(failure))
    } finally {
      setWorking(undefined)
      onBusy(false)
    }
  }

  return <section className="relink-outputs" aria-label="重新关联成品" aria-busy={Boolean(working)}>
    <p className="detail-text">{single
      ? '选择成品现在所在的文件夹。应用会核对原文件名，并显示可关联的新位置。'
      : '选择成品搬到的新位置。应用会按原任务目录和文件名查找当前历史范围内缺失的成品。'}</p>
    {ids.length > 500 && <p className="detail-text">本次核对前 500 项。可先搜索，缩小核对范围。</p>}
    <button type="button" className="secondary-button" disabled={Boolean(working) || !ids.length} onClick={() => void choose()}>
      <Icon name="folder" tiny />{working === 'choose' ? '正在选择并核对…' : plan ? '重新选择文件夹' : '选择新位置'}
    </button>
    {plan && <>
      <p className="relink-root" title={plan.directory}>{plan.directory}</p>
      <p className="detail-text" role="status">{plan.rows.length} 项可关联
        {plan.available > 0 && ` · ${plan.available} 项原位置可用`}
        {plan.unmatched > 0 && ` · ${plan.unmatched} 项未匹配`}
        {plan.ambiguous > 0 && ` · ${plan.ambiguous} 项有多个匹配位置`}</p>
      {plan.truncated && <p className="detail-text">扫描达到上限，可选择更靠近成品的文件夹继续核对。</p>}
      {!plan.rows.length && plan.unmatched > 0 && <p className="detail-text">
        {single ? '请检查文件名和成品是否齐全。' : '可打开单条成品详情，直接选择该成品所在的文件夹。'}
      </p>}
      {plan.rows.length > 0 && <>
        <ul className="relink-list" aria-label="可重新关联的成品">
          {plan.rows.map(row => <li key={row.id}><label>
            <input type="checkbox" checked={included.has(row.id)} disabled={Boolean(working)}
              onChange={event => {
                const checked = event.currentTarget.checked
                setIncluded(previous => {
                  const next = new Set(previous)
                  if (checked) next.add(row.id)
                  else next.delete(row.id)
                  return next
                })
              }} />
            <span>
              <strong>{row.title}</strong>
              <small title={row.oldPath}>原位置 {row.oldPath}</small>
              <small title={row.newPath}>新位置 {row.newPath}</small>
            </span>
          </label></li>)}
        </ul>
        <div className="dialog-actions">
          <button type="button" className="primary-button" disabled={Boolean(working) || !selected.length}
            onClick={() => void confirm()}>{working === 'confirm' ? '正在重新核对…' : `关联 ${selected.length} 项`}</button>
        </div>
      </>}
    </>}
    {receipt && <p role="status">已重新关联 {receipt.updated} 项{receipt.skipped > 0 && ` · ${receipt.skipped} 项位置发生变化，请重新核对`}</p>}
    {error && <p className="dialog-error" role="alert">{error}</p>}
  </section>
}
