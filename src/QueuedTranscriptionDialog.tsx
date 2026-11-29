import { useState } from 'react'
import { api, message } from './api'
import type { AutomaticTranscriptionOptions, QueuedTranscriptionResult, Task } from './api'
import { DownloadTranscriptionOptions } from './DownloadTranscriptionOptions'
import { automaticTranscriptionOutputs, transcriptionOutputLanguage, transcriptionOutputLanguages } from './transcription'
import type { TranscriptionSettingsValue } from './transcription'
import { TranscriptionSettings } from './TranscriptionSettings'
import { automaticTranscriptionReady, useDeepSeekReadiness, useTranscriptionReadiness } from './useTranscriptionReadiness'
import { Icon, Modal } from './ui'
import './batch-media.css'
import './pending-move.css'

function hasVideo(task: Task) {
  return task.options.mode === 'video' || (task.options.mode === 'pack' && task.options.packVideo)
}

export default function QueuedTranscriptionDialog({ tasks, transcription, onConfigured, onApplied, onClose }: {
  tasks: Task[]
  transcription?: TranscriptionSettingsValue
  onConfigured: (settings: TranscriptionSettingsValue) => void
  onApplied: () => Promise<void>
  onClose: () => void
}) {
  const first = tasks[0].options.afterDownloadTranscription
  const shared = first && tasks.every(task => {
    const value = task.options.afterDownloadTranscription
    return value?.output === first.output && transcriptionOutputLanguage(value) === transcriptionOutputLanguage(first)
  }) ? first : undefined
  const [options, setOptions] = useState<AutomaticTranscriptionOptions | undefined>(shared)
  const [defaultEnabled, setDefaultEnabled] = useState(!shared)
  const [settings, setSettings] = useState(transcription)
  const [setupOpen, setSetupOpen] = useState(false)
  const [setupBusy, setSetupBusy] = useState(false)
  const [saving, setSaving] = useState(false)
  const [error, setError] = useState('')
  const [receipt, setReceipt] = useState<QueuedTranscriptionResult>()
  const { state, recheck } = useTranscriptionReadiness(settings, true)
  const { configured: keyReady, markConfigured: markKeyReady } = useDeepSeekReadiness(true)
  const readyToSave = !defaultEnabled && automaticTranscriptionReady(options, state, keyReady)
  const busy = saving || setupBusy
  const canVideo = tasks.some(hasVideo)

  async function save() {
    if (!readyToSave || busy) return
    setSaving(true)
    setError('')
    try {
      const targets = tasks.map(task => ({
        id: task.id, expected: task.options.afterDownloadTranscription ?? null,
        wasCancelled: task.automaticTranscription?.kind === 'cancelled',
      }))
      setReceipt(await api.setQueuedTranscription(targets, options ?? null))
      await onApplied()
    } catch (failure) {
      setError(message(failure))
    } finally {
      setSaving(false)
    }
  }

  return <Modal title="设置下载后转写" className="batch-media-dialog pending-move"
    onClose={onClose} closeDisabled={busy}>
    <div className="batch-media-body">
      {setupOpen ? <TranscriptionSettings value={settings} inline onBusyChange={setSetupBusy} onChange={value => {
        setSettings(value)
        onConfigured(value)
        recheck()
        setSetupBusy(false)
        setSetupOpen(false)
      }} /> : receipt ? <>
        <div className="pending-move-result" role="status">
          <Icon name={receipt.updated ? 'check' : 'list'} />
          <div>
            <strong>{receipt.updated ? `已更新 ${receipt.updated} 项转写设置` : '已核对转写设置'}</strong>
            {receipt.readyNow > 0 && <p>{receipt.readyNow} 项已下载，已加入转写队列。</p>}
            {receipt.unchanged > 0 && <p>{receipt.unchanged} 项已使用相同设置。</p>}
            {receipt.skipped.length > 0 && <p>{receipt.skipped.length} 项保留原设置。</p>}
          </div>
        </div>
        {receipt.skipped.length > 0 && <ul className="pending-move-rows" aria-label="保留原设置的任务">
          {receipt.skipped.map(row => <li key={row.id}><strong>{row.title}</strong><small>{row.reason}</small></li>)}
        </ul>}
      </> : <>
        <p className="field-hint">已选 {tasks.length} 项。保存后保留原任务的下载进度、保存位置和开始时间。</p>
        <ul className="pending-move-rows" aria-label="所选下载任务">
          {tasks.map(task => {
            const prior = task.options.afterDownloadTranscription
            return <li key={task.id}>
              <strong>{task.item.title}</strong>
              <small>{task.automaticTranscription?.kind === 'cancelled' ? '转写已停止' : prior
                ? automaticTranscriptionOutputs[prior.output] + ' · ' + transcriptionOutputLanguages[transcriptionOutputLanguage(prior)]
                : '转写未开启'}</small>
            </li>
          })}
        </ul>
        <DownloadTranscriptionOptions value={options} defaultEnabled={defaultEnabled} canVideo={canVideo}
          model={state} keyReady={keyReady} onKeySaved={markKeyReady} disabled={busy} onChange={value => {
            setDefaultEnabled(false)
            setOptions(value)
          }} onSetup={() => setSetupOpen(true)} />
        {options && (options.output === 'soft' || options.output === 'softMp4' || options.output === 'hard') && tasks.some(task => !hasVideo(task)) &&
          <p className="field-hint">本次选中的音频会生成独立 SRT 字幕。</p>}
      </>}
      {error && <p className="dialog-error" role="alert">{error}</p>}
    </div>
    <div className="dialog-actions">
      {setupOpen ? <button type="button" className="secondary-button" disabled={busy} onClick={() => setSetupOpen(false)}>返回转写设置</button>
        : receipt ? <button type="button" className="primary-button" disabled={busy} onClick={onClose}>完成</button>
          : <>
            <button type="button" className="secondary-button" disabled={busy} onClick={onClose}>取消</button>
            <button type="button" className="primary-button" disabled={!readyToSave || busy}
              onClick={() => void save()}>{saving ? '正在保存…' : '保存转写设置'}</button>
          </>}
    </div>
  </Modal>
}
