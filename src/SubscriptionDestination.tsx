import { useState } from 'react'
import { open } from '@tauri-apps/plugin-dialog'
import { message } from './api'
import type { SubscriptionDestination } from './api'
import { Icon } from './ui'

export const defaultSubscriptionDestination = { kind: 'default' } as const

const policies = {
  default: '沿用默认规则',
  bySubscription: '按订阅归档',
  custom: '指定文件夹',
} as const

export function subscriptionDestinationReady(destination: SubscriptionDestination) {
  return destination.kind !== 'custom' || Boolean(destination.path)
}

export function subscriptionDestinationLabel(destination?: SubscriptionDestination) {
  return policies[destination?.kind ?? 'default']
}

export function SubscriptionDestinationFields({ value, defaultPath, disabled, onChange }: {
  value: SubscriptionDestination
  defaultPath: string
  disabled: boolean
  onChange: (destination: SubscriptionDestination) => void
}) {
  const [picking, setPicking] = useState(false)
  const [error, setError] = useState('')
  const path = value.kind === 'custom' ? value.path : defaultPath

  async function pick() {
    setPicking(true)
    setError('')
    try {
      const directory = await open({ title: '选择订阅保存文件夹', defaultPath: path || defaultPath || undefined, directory: true, multiple: false })
      if (directory) onChange({ kind: 'custom', path: directory })
    } catch (failure) {
      setError(message(failure))
    } finally {
      setPicking(false)
    }
  }

  return <fieldset className="subscription-rule-fields" disabled={disabled || picking}>
    <label>保存规则
      <select aria-label="保存规则" value={value.kind} onChange={event => {
        setError('')
        const kind = event.currentTarget.value
        onChange(kind === 'custom' ? { kind, path: '' } : kind === 'bySubscription' ? { kind } : defaultSubscriptionDestination)
      }}>
        {Object.entries(policies).map(([kind, label]) => <option key={kind} value={kind}>{label}</option>)}
      </select>
    </label>
    {value.kind === 'bySubscription' && <p className="field-hint">在默认保存位置的「来源订阅」内为此来源建立文件夹。</p>}
    {value.kind === 'default' && path && <p className="subscription-destination-path" title={path}>{path}</p>}
    {value.kind === 'custom' && <div className="subscription-destination-choice">
      <p className="subscription-destination-path" title={path || undefined}>{path || '请选择一个保存文件夹'}</p>
      <button className="secondary-button" type="button" onClick={() => void pick()}><Icon name="folder" tiny />{picking ? '正在选择…' : '选择文件夹'}</button>
    </div>}
    {error && <p className="dialog-error" role="alert">{error}</p>}
  </fieldset>
}
