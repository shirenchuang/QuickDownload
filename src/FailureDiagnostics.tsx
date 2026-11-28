import { useEffect, useRef, useState } from 'react'
import { api } from './api'
import type { DownloadOptions, TaskDiagnostics } from './api'
import { suggestedRetry } from './retry-suggestion'
import { Icon } from './ui'

export function FailureDiagnostics({ id, options, disabled, retryLabel, retryError, onRetry, onRestart, onMove, onEdit, onApply, onOpenSource, onReplaceSource, onLoginSettings, onNetworkSettings, onVideoPassword }: {
  id: string
  options?: DownloadOptions
  disabled: boolean
  retryLabel: string
  retryError: string
  onRetry: () => void
  onRestart?: () => void
  onMove?: () => void
  onEdit: () => void
  onApply: (options: DownloadOptions, note: string) => void
  onOpenSource?: () => void
  onReplaceSource?: () => void
  onLoginSettings: () => void
  onNetworkSettings: () => void
  onVideoPassword?: () => void
}) {
  const [report, setReport] = useState<TaskDiagnostics | null>(null)
  const [unavailable, setUnavailable] = useState(false)
  const [copyState, setCopyState] = useState<'copied' | 'manual'>()
  const selection = useRef<HTMLTextAreaElement>(null)

  useEffect(() => {
    let open = true
    void api.taskDiagnostics(id).then(
      diagnostic => { if (open) setReport(diagnostic) },
      () => { if (open) setUnavailable(true) },
    )
    return () => { open = false }
  }, [id])

  const text = report ? ['QuickDownload 下载诊断', report.summary, report.recovery, '', ...report.events].join('\n') : ''
  const suggestion = options && suggestedRetry(report?.retryEdit)
  const move = report?.storageRecovery && onMove

  async function copyDiagnostics() {
    try {
      await navigator.clipboard.writeText(text)
      setCopyState('copied')
    } catch {
      setCopyState('manual')
      requestAnimationFrame(() => {
        selection.current?.focus()
        selection.current?.select()
      })
    }
  }

  return <>
    <p className="diagnostic-recovery" role={report ? undefined : 'status'}>
      {report?.recovery ?? (unavailable ? '暂时无法读取诊断记录。' : '正在读取诊断记录…')}
    </p>
    {(suggestion || move || report?.loginSettings || report?.networkSettings || report?.passwordRequired || onOpenSource) && <div className="diagnostic-actions">
      {move && <button className="primary-button" type="button" disabled={disabled}
        onClick={move}><Icon name="folder" tiny />更换位置并重试</button>}
      {suggestion && <button className="primary-button" type="button" disabled={disabled}
        onClick={() => onApply(suggestion.options, suggestion.note)}><Icon name="settings" tiny />{suggestion.label}</button>}
      {report?.loginSettings && <button className="media-link-button" type="button" disabled={disabled} onClick={onLoginSettings}>
        <Icon name="settings" tiny />设置此网站的登录状态
      </button>}
      {report?.networkSettings && <button className="media-link-button" type="button" disabled={disabled} onClick={onNetworkSettings}>
        <Icon name="settings" tiny />设置此网站的连接方式
      </button>}
      {onOpenSource && <button className="media-link-button" type="button" disabled={disabled} onClick={onOpenSource}>
        <Icon name="link" tiny />打开原网页
      </button>}
      {report?.passwordRequired && onVideoPassword && <button className="primary-button" type="button" disabled={disabled}
        onClick={onVideoPassword}>输入作品密码</button>}
    </div>}
    {report && <details className="failure-diagnostics">
      <summary>诊断详情</summary>
      <ol>{report.events.map((event, index) => <li key={index}>{event}</li>)}</ol>
      <button className="secondary-button" type="button" onClick={() => void copyDiagnostics()}>
        <Icon name="clipboard" />复制诊断
      </button>
      {copyState === 'copied' && <p className="field-hint" role="status">已复制诊断记录。</p>}
      {copyState === 'manual' && <>
        <p className="field-hint" role="status">剪贴板不可用，请手动复制已选中的诊断文本。</p>
        <textarea readOnly ref={selection} aria-label="诊断文本" value={text} rows={4} />
      </>}
    </details>}
    {retryError && <p className="dialog-error" role="alert">{retryError}</p>}
    <div className="dialog-actions">
      {onReplaceSource && <button className="secondary-button" type="button" disabled={disabled} onClick={onReplaceSource}>
        <Icon name="link" tiny />更换下载链接
      </button>}
      {options && <button className="secondary-button" type="button" disabled={disabled} onClick={onEdit}>调整选项后重试</button>}
      {onRestart && <button className="secondary-button" type="button" disabled={disabled} onClick={onRestart}>从头下载</button>}
      <button className={suggestion || move ? 'secondary-button' : 'primary-button'} type="button" disabled={disabled} onClick={onRetry}>
        <Icon name="retry" />{retryLabel}
      </button>
    </div>
  </>
}
