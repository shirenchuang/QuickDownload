import { useEffect, useRef, useState } from 'react'
import type { FormEvent } from 'react'
import { api, message } from './api'
import { WebsiteSettings } from './ConnectionSettings'
import { defaultConnection } from './connection'
import type { Connection, WebsiteSetting } from './connection'
import { RetryTime, useRetryClock } from './RetryTime'
import { Modal } from './ui'

export function WebsiteRecoveryDialog({ url, label, field, task, retryAt, initial, onClose, onSave }: {
  url: string
  label: string
  field: WebsiteSetting['kind']
  task: boolean
  retryAt?: number
  initial?: Connection
  onClose: () => void
  onSave: (site: string, setting: WebsiteSetting, retry: boolean) => Promise<void>
}) {
  const [site, setSite] = useState('')
  const [connection, setConnection] = useState(initial ?? defaultConnection)
  const [error, setError] = useState('')
  const [saving, setSaving] = useState(false)
  const [picking, setPicking] = useState(false)
  const form = useRef<HTMLFormElement>(null)
  const now = useRetryClock([retryAt])
  const cooling = retryAt !== undefined && retryAt > now
  const canRetry = task || !cooling

  useEffect(() => {
    let open = true
    void api.resolveLoginSite(url).then(
      resolved => { if (open) setSite(resolved) },
      failure => { if (open) setError(message(failure)) },
    )
    return () => { open = false }
  }, [url])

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
      await onSave(site, setting, retry && canRetry)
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
      {error && <p className="dialog-error" role="alert">{error}</p>}
      <div className="dialog-actions">
        <button className="secondary-button" type="button" disabled={saving || picking} onClick={onClose}>取消</button>
        <button className={canRetry ? 'secondary-button' : 'primary-button'} type="submit" disabled={!site || saving || picking}>
          {canRetry ? '仅保存' : '保存设置'}
        </button>
        {canRetry && <button className="primary-button" type="submit" name="retry" disabled={!site || saving || picking}>
          {saving ? '正在保存…' : cooling ? '保存并等待重试' : task ? '保存并重试下载' : '保存并重试此链接'}
        </button>}
      </div>
    </form>
  </Modal>
}
