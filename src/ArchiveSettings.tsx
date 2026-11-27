import { useEffect, useState } from 'react'
import { api, message } from './api'
import type { ArchiveInfo } from './api'

export function ArchiveSettings() {
  const [archive, setArchive] = useState<ArchiveInfo | null>(null)
  const [busy, setBusy] = useState(false)
  const [notice, setNotice] = useState('')
  const [error, setError] = useState('')

  useEffect(() => {
    let active = true
    const refresh = async () => {
      try {
        const value = await api.archiveInfo()
        if (active) setArchive(value)
      } catch (failure) {
        if (active) setError(message(failure))
      }
    }
    if (!busy) void refresh()
    const timer = busy ? undefined : window.setInterval(() => void refresh(), 3000)
    return () => { active = false; if (timer !== undefined) window.clearInterval(timer) }
  }, [busy])

  async function run(action: () => Promise<void>) {
    setBusy(true)
    setError('')
    setNotice('')
    try {
      await action()
    } catch (failure) {
      setError(message(failure))
    } finally {
      setBusy(false)
    }
  }

  return <section className="tool-panel" aria-labelledby="archive-settings-heading">
    <div className="tool-heading">
      <h2 id="archive-settings-heading">下载归档</h2>
      {archive && <span className="task-badge" data-color={archive.skipping ? 'green' : undefined}>{archive.count} 项</span>}
    </div>
    <label className="checkline">
      <input type="checkbox" checked={archive?.skipping ?? false} disabled={!archive || busy}
        onChange={event => {
          const enabled = event.target.checked
          void run(async () => setArchive(await api.setArchiveSkipping(enabled)))
        }} />
      <span>跳过归档中已有的媒体</span>
    </label>
    <p className="field-hint">整条视频和音频下载成功后会写入归档。启用跳过后，同一媒体即使换了格式也会匹配，仍可在队列里选择重新下载。</p>
    <div className="tool-heading archive-actions">
      <button type="button" className="secondary-button" disabled={busy} onClick={() => void run(async () => {
        const result = await api.importArchive()
        if (result) {
          setArchive(result.info)
          setNotice(`已新增 ${result.added} 项${result.invalid ? `，忽略 ${result.invalid} 行无效内容` : ''}`)
        }
      })}>导入 yt-dlp 归档</button>
      <button type="button" className="secondary-button" disabled={busy || !archive?.count} onClick={() => void run(async () => {
        const count = await api.exportArchive()
        if (count !== null) setNotice(`已导出 ${count} 项归档`)
      })}>导出文本归档</button>
    </div>
    {notice && <p className="field-hint" role="status">{notice}</p>}
    {error && <p className="dialog-error" role="alert">{error}</p>}
  </section>
}
