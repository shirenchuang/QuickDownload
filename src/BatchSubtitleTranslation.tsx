import { useEffect, useState } from 'react'
import { api, batchLinkLimit, message } from './api'
import type { HistorySubtitle, HistorySubtitleDiscovery, Task } from './api'
import { useBackgroundTranscription } from './BackgroundTranscription'
import { BatchMediaSelection } from './BatchMediaSelection'
import { SubtitleTranslationLanguage, SubtitleTranslationSetup } from './SubtitleTranslation'
import { Icon, Modal } from './ui'
import './batch-media.css'

const subtitleKey = (file: HistorySubtitle) => JSON.stringify([file.taskId, file.name])

export default function BatchSubtitleTranslation({ tasks, onClose }: { tasks: Task[]; onClose: () => void }) {
  const background = useBackgroundTranscription()
  const [scope] = useState(tasks)
  const [ids, setIds] = useState(() => tasks.length <= batchLinkLimit ? tasks.map(task => task.id) : undefined)
  const [checkedTasks, setCheckedTasks] = useState<ReadonlySet<string>>(new Set())
  const [checkedFiles, setCheckedFiles] = useState<ReadonlySet<string>>(new Set())
  const [bilingual, setBilingual] = useState(false)
  const [plan, setPlan] = useState<HistorySubtitleDiscovery>()
  const [error, setError] = useState('')
  const selected = plan?.files.filter(file => checkedFiles.has(subtitleKey(file))) ?? []

  useEffect(() => {
    if (!ids?.length) return
    let current = true
    void api.prepareHistorySubtitles(ids, bilingual).then(plan => {
      if (!current) return
      setPlan(plan)
      setCheckedFiles(previous => new Set(plan.files.map(subtitleKey).filter(key => plan.files.length === 1 || previous.has(key))))
    }, failure => {
      if (current) setError(message(failure))
    })
    return () => { current = false }
  }, [ids, bilingual])

  function adjustTasks() {
    setCheckedTasks(new Set(ids))
    setCheckedFiles(new Set())
    setPlan(undefined)
    setError('')
    setIds(undefined)
  }

  return <Modal title="批量翻译字幕" className="batch-media-dialog" onClose={onClose}>
    <div className="batch-media-body">
      <SubtitleTranslationLanguage bilingual={bilingual} onChange={value => {
        setBilingual(value)
        setPlan(undefined)
        setError('')
      }} />
      {!ids ? <>
        <BatchMediaSelection entries={scope} checked={checkedTasks} onChange={setCheckedTasks}
          itemKey={task => task.id} title={task => task.item.title} detail={task => task.item.source}
          label="可查找字幕的历史任务" unit="历史任务" empty="当前范围没有已完成的下载。" limit={batchLinkLimit} busy={false} />
        <div className="dialog-actions">
          <button type="button" className="primary-button" disabled={!checkedTasks.size} onClick={() => {
            setIds(scope.filter(task => checkedTasks.has(task.id)).map(task => task.id))
          }}><Icon name="subs" />查找字幕</button>
        </div>
      </> : <>
        <p className="field-hint">查找 SRT、VTT、ASS 和 SSA 字幕。已有可读取的同类译文时会跳过。</p>
        {plan ? <>
          <BatchMediaSelection entries={plan.files} checked={checkedFiles} onChange={setCheckedFiles}
            itemKey={subtitleKey} title={file => file.name} detail={file => file.title ?? ''}
            label="可翻译字幕" unit="字幕文件" empty="当前范围内没有待翻译的字幕。" limit={plan.limit} busy={false} />
          {!!plan.warnings.length && <details className="batch-media-warnings" open={!plan.files.length}>
            <summary>{plan.warnings.length} 项历史任务未找到可用字幕</summary>
            <ul>{plan.warnings.map((warning, index) => <li key={index}>{warning}</li>)}</ul>
          </details>}
          {plan.files.length > 0 && <SubtitleTranslationSetup locked={!selected.length} onStart={() => {
            background.translate(selected.map(({ taskId, name }) => ({ taskId, name })), true, bilingual)
            onClose()
          }} />}
        </> : error ? <p className="dialog-error" role="alert">{error}</p> :
          <p className="field-hint" role="status">正在从所选历史任务中查找字幕…</p>}
        {error && <button type="button" className="secondary-button" onClick={() => {
          setError('')
          setIds([...ids])
        }}>重新查找</button>}
        {scope.length > 1 && <button type="button" className="media-link-button" onClick={adjustTasks}>重新选择历史任务</button>}
      </>}
    </div>
  </Modal>
}
