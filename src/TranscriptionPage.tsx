import { lazy, Suspense, useEffect, useRef, useState } from 'react'
import { api, message } from './api'
import type { BatchMediaDiscovery, Task } from './api'
import { TranscriptionSettings } from './TranscriptionSettings'
import { DeepSeekSettings } from './DeepSeekSettings'
import { isTranscribableTask, transcriptionConfigured } from './transcription'
import type { TranscriptionSettingsValue } from './transcription'
import { Icon } from './ui'

const BatchTranscriptionDialog = lazy(() => import('./BatchTranscriptionDialog'))

export function TranscriptionPage({ tasks, settings, onConfigured }: {
  tasks: Task[]
  settings?: TranscriptionSettingsValue
  onConfigured: (settings: TranscriptionSettingsValue) => void
}) {
  const [picking, setPicking] = useState(false)
  const [error, setError] = useState('')
  const [source, setSource] = useState<{ mode: 'history' } | { mode: 'local'; plan: BatchMediaDiscovery }>()
  const [settingUp, setSettingUp] = useState(false)
  const chooseFiles = useRef<HTMLButtonElement>(null)
  const focusAfterSetup = useRef(false)
  const history = tasks.filter(isTranscribableTask).reverse()
    .sort((a, b) => (b.completedAt ?? 0) - (a.completedAt ?? 0))

  useEffect(() => {
    if (focusAfterSetup.current && !settingUp && transcriptionConfigured(settings)) {
      focusAfterSetup.current = false
      chooseFiles.current?.focus()
    }
  }, [settings, settingUp])

  async function chooseLocalFiles() {
    setPicking(true)
    setError('')
    try {
      const plan = await api.pickTranscriptionMedia()
      if (plan) setSource({ mode: 'local', plan })
    } catch (failure) {
      setError(message(failure))
    } finally {
      setPicking(false)
    }
  }

  return <div className="transcription-page">
    <TranscriptionSettings value={settings} onBusyChange={setSettingUp} onChange={next => {
      focusAfterSetup.current = Boolean(next.model && (next.model !== settings?.model || next.executable !== settings?.executable))
      onConfigured(next)
    }} inline disabled={picking} mediaActions={(working, configured) => <div className="transcription-media-source">
      {!configured && <p className="transcription-hint">也可以先选要转写的文件。</p>}
      <div className="transcription-page-actions">
        <button type="button" ref={chooseFiles} className={configured ? 'primary-button' : 'secondary-button'} disabled={working || picking} onClick={() => void chooseLocalFiles()}>
          <Icon name="folder" />{picking ? '正在选择…' : '选择音视频文件'}
        </button>
        {history.length > 0 && <button type="button" className="secondary-button" disabled={working || picking} onClick={() => {
          setError('')
          setSource({ mode: 'history' })
        }}><Icon name="history" />从下载历史选择</button>}
      </div>
    </div>} />
    <DeepSeekSettings />
    {error && <p className="dialog-error" role="alert">{error}</p>}
    {source && <Suspense fallback={<p className="field-hint" role="status">正在打开转写工具…</p>}>
      <BatchTranscriptionDialog tasks={history} settings={settings}
        onConfigured={onConfigured} initialSource={source.mode}
        initialPlan={source.mode === 'local' ? source.plan : undefined}
        title={source.mode === 'local' ? '转写本地文件' : '转写下载成品'} onClose={() => setSource(undefined)} />
    </Suspense>}
  </div>
}
