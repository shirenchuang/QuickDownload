import { useState } from 'react'
import { api, message } from './api'

type ConnectionState = { status: 'checking' | 'available' } | { status: 'failed'; error: string }

export function DeepSeekConnectionCheck({ disabled }: { disabled?: boolean }) {
  const [state, setState] = useState<ConnectionState>()
  const checking = state?.status === 'checking'

  async function check() {
    if (checking || disabled) return
    setState({ status: 'checking' })
    try {
      await api.checkDeepSeekTranslationConnection()
      setState({ status: 'available' })
    } catch (failure) {
      setState({ status: 'failed', error: message(failure) })
    }
  }

  return <div className="deepseek-connection">
    <button type="button" className="media-link-button" disabled={disabled || checking}
      onClick={() => void check()}>{checking ? '正在测试 DeepSeek…' : '测试 DeepSeek 连接'}</button>
    {state?.status === 'available' && <p className="field-hint" role="status">密钥可用，账户余额可供 API 调用。</p>}
    {state?.status === 'failed' && <p className="dialog-error" role="alert">{state.error}</p>}
  </div>
}
