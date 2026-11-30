import { useEffect, useRef, useState } from 'react'
import type { FormEvent } from 'react'
import { api, message, type WebsiteRetryTask } from './api'
import { WebsiteSettings } from './ConnectionSettings'
import { defaultConnection } from './connection'
import type { Connection, WebsiteSetting } from './connection'
import { RetryTime, useRetryClock } from './RetryTime'
import { TaskPages } from './TaskPages'
import { Modal } from './ui'

type RelatedFailure = WebsiteRetryTask & { retryAt?: number }
export type WebsiteRetryLink = RelatedFailure & { url: string }

export function WebsiteRecoveryDialog({ url, label, field, taskId, linkCandidates, retryAt, initial, onClose, onSave }: {
  url: string
  label: string
  field: WebsiteSetting['kind']
  taskId?: string
  linkCandidates?: WebsiteRetryLink[]
  retryAt?: number
  initial?: Connection
  onClose: () => void
  onSave: (site: string, setting: WebsiteSetting, retry: boolean, relatedIds: string[]) => Promise<void>
}) {
  const [site, setSite] = useState('')
  const [connection, setConnection] = useState(initial ?? defaultConnection)
  const [error, setError] = useState('')
  const [saving, setSaving] = useState(false)
  const [picking, setPicking] = useState(false)
  const [related, setRelated] = useState<RelatedFailure[]>([])
  const [retryRelated, setRetryRelated] = useState(false)
  const [relatedLoadFailed, setRelatedLoadFailed] = useState(false)
  const form = useRef<HTMLFormElement>(null)
  const now = useRetryClock([retryAt, ...related.map(row => row.retryAt)])
  const cooling = retryAt !== undefined && retryAt > now
  const waiting = cooling || (retryRelated && related.some(row => (row.retryAt ?? 0) > now))
  const unit = taskId ? '项' : '条链接'

  useEffect(() => {
    let open = true
    void api.resolveLoginSite(url).then(
      resolved => { if (open) setSite(resolved) },
      failure => { if (open) setError(message(failure)) },
    )
    return () => { open = false }
  }, [url])

  useEffect(() => {
    setRelated([])
    setRetryRelated(false)
    setRelatedLoadFailed(false)
    if (!site) return
    const lookup = taskId ? api.websiteRetryTasks(taskId, field) : linkCandidates?.length ?
      api.resolveLoginSites(linkCandidates.map(link => link.url)).then(sites =>
        linkCandidates.filter((_, index) => sites[index] === site)) : undefined
    if (!lookup) return
    let current = true
    void lookup.then(
      candidates => { if (current) setRelated(candidates) },
      () => { if (current) setRelatedLoadFailed(true) },
    )
    return () => { current = false }
  }, [site, taskId, field, linkCandidates])

  useEffect(() => {
    if (site) form.current?.querySelector<HTMLElement>('[data-autofocus]')?.focus()
  }, [site])

  async function submit(event: FormEvent) {
    event.preventDefault()
    if (!site || saving || picking) return
    const retry = (event.nativeEvent as SubmitEvent).submitter?.getAttribute('name') === 'retry'
    const setting: WebsiteSetting = field === 'login'
      ? { kind: 'login', value: connection.siteLogins?.[site] ?? null }
      : { kind: 'network', value: connection.siteNetworks?.[site] ?? null }
    setError('')
    setSaving(true)
    try {
      await onSave(site, setting, retry, retry && retryRelated ? related.map(row => row.id) : [])
    } catch (failure) {
      setError(message(failure))
    } finally {
      setSaving(false)
    }
  }

  return <Modal title={field === 'login' ? '网站登录设置' : '网站连接设置'} className="website-recovery"
    onClose={onClose} closeDisabled={saving || picking}>
    <p className="detail-name">{label}</p>
    <form ref={form} className="settings-form website-recovery-form" onSubmit={submit}>
      {site ? <WebsiteSettings value={connection} onChange={setConnection} focus={field} initialLoginSite={site}
        disabled={saving} onWorkingChange={setPicking} /> :
        !error && <p className="field-hint" role="status">正在识别网站…</p>}
      {site && <p className="field-hint">保存后，此网站的解析和下载都使用这项设置。</p>}
      {cooling && <p className="detail-text" role="status"><RetryTime until={retryAt} /></p>}
      {site && related.length > 0 && <div className="website-retry-tasks">
        <label className="checkline">
          <input type="checkbox" checked={retryRelated} disabled={saving || picking}
            onChange={event => setRetryRelated(event.currentTarget.checked)} />
          同时重试同站另外 {related.length} {unit}
        </label>
        <details>
          <summary>查看{field === 'login' ? '登录失败' : '连接失败'}的{taskId ? '任务' : '链接'}</summary>
          <TaskPages tasks={related} label={taskId ? '同站失败任务' : '同站失败链接'} listTag="ol" listClassName="website-retry-list" pageSize={10}
            empty={null} renderTask={row => <li key={row.id}>
              <span dir="auto">{row.title}</span>
              {row.retryAt !== undefined && row.retryAt > now && <small><RetryTime until={row.retryAt} /></small>}
            </li>} />
        </details>
      </div>}
      {site && relatedLoadFailed && <p className="field-hint">{taskId
        ? '暂时无法核对同站的其他任务。可以继续处理当前任务。'
        : '暂时无法核对同站的其他链接。可以继续处理当前链接。'}</p>}
      {error && <p className="dialog-error" role="alert">{error}</p>}
      <div className="dialog-actions">
        <button className="secondary-button" type="button" disabled={saving || picking} onClick={onClose}>取消</button>
        <button className="secondary-button" type="submit" disabled={!site || saving || picking}>仅保存</button>
        <button className="primary-button" type="submit" name="retry" disabled={!site || saving || picking}>
          {saving ? '正在保存…' : retryRelated && related.length ? `保存并${waiting ? '安排' : ''}重试 ${related.length + 1} ${unit}`
            : cooling ? '保存并等待重试' : taskId ? '保存并重试下载' : '保存并重试此链接'}
        </button>
      </div>
    </form>
  </Modal>
}
