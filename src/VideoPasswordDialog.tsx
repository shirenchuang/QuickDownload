import { useEffect, useId, useState } from 'react'
import { api, message } from './api'
import { Modal } from './ui'

const persistent = /Macintosh|Mac OS X|Windows/.test(navigator.userAgent)

export function VideoPasswordDialog({ url, label, retry, onClose, onApplied }: {
  url: string
  label?: string
  retry: boolean
  onClose: () => void
  onApplied: () => void
}) {
  const passwordField = useId()
  const [password, setPassword] = useState('')
  const [remember, setRemember] = useState(false)
  const [status, setStatus] = useState<'none' | 'session' | 'remembered'>('none')
  const [loading, setLoading] = useState(true)
  const [working, setWorking] = useState(false)
  const [error, setError] = useState('')

  useEffect(() => {
    let active = true
    void api.videoPasswordStatus(url).then(current => {
      if (!active) return
      setStatus(current)
      setRemember(current === 'remembered')
    }).catch(failure => {
      if (active) setError(message(failure))
    }).finally(() => {
      if (active) setLoading(false)
    })
    return () => { active = false }
  }, [url])

  async function apply(forget: boolean) {
    if (working || (!forget && !password.length)) return
    setWorking(true)
    setError('')
    try {
      await api.setVideoPassword(url, forget ? null : password, !forget && remember)
      setPassword('')
      if (forget) onClose()
      else onApplied()
    } catch (failure) {
      setError(message(failure))
    } finally {
      setWorking(false)
    }
  }

  return <Modal title="作品密码" onClose={onClose} closeDisabled={working}>
    <form className="settings-form" onSubmit={event => { event.preventDefault(); void apply(false) }}>
      <p className="detail-text">{label && <strong dir="auto">{label} · </strong>}{new URL(url).hostname}</p>
      <label htmlFor={passwordField}>输入作品密码
        <input id={passwordField} data-autofocus type="password" autoComplete="off"
          value={password} disabled={working} required maxLength={512}
          onChange={event => setPassword(event.currentTarget.value)} />
      </label>
      {persistent && <label className="checkline">
        <input type="checkbox" checked={remember} disabled={loading || working}
          onChange={event => setRemember(event.currentTarget.checked)} />在系统凭据中记住此链接的密码
      </label>}
      <p className="field-hint">{remember ? '系统凭据用于之后解析和下载此链接。' : '密码用于本次运行中的解析和下载。'}</p>
      {error && <p className="dialog-error" role="alert">{error}</p>}
      <div className="dialog-actions">
        {status !== 'none' && <button className="secondary-button" type="button" disabled={working}
          onClick={() => void apply(true)}>移除密码</button>}
        <button className="secondary-button" type="button" disabled={working} onClick={onClose}>取消</button>
        <button className="primary-button" type="submit" disabled={working || loading || !password.length}>
          {working ? '正在保存…' : retry ? '使用密码并重试' : '保存密码'}
        </button>
      </div>
    </form>
  </Modal>
}
