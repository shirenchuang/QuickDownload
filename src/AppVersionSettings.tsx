import { useEffect, useState } from 'react'
import { getVersion } from '@tauri-apps/api/app'
import { api, message } from './api'
import type { AppRelease } from './api'
import { Icon } from './ui'

const releasesPage = 'https://github.com/shirenchuang/QuickDownload/releases'

export function AppVersionSettings() {
  const [version, setVersion] = useState('')
  const [release, setRelease] = useState<AppRelease>()
  const [checking, setChecking] = useState(false)
  const [error, setError] = useState('')

  useEffect(() => {
    let active = true
    void getVersion().then(
      value => { if (active) setVersion(value) },
      () => { if (active) setVersion('版本暂不可读') },
    )
    return () => { active = false }
  }, [])

  async function check() {
    setChecking(true)
    setError('')
    setRelease(undefined)
    try {
      setRelease(await api.checkAppRelease())
    } catch (failure) {
      setError(message(failure))
    } finally {
      setChecking(false)
    }
  }

  async function open(url: string) {
    setError('')
    try {
      await api.openSourcePage(url)
    } catch (failure) {
      setError(message(failure))
    }
  }

  const installer = release?.installer
  return <section className="tool-panel" aria-labelledby="app-version-heading">
    <div className="tool-heading">
      <h2 id="app-version-heading">QuickDownload {version || '版本'}</h2>
      <div className="tool-heading-actions">
        <button className="secondary-button" type="button" disabled={checking} onClick={() => void check()}>
          <Icon name="retry" />{checking ? '正在检查…' : '检查应用更新'}
        </button>
        <button className="secondary-button" type="button" onClick={() => void open(releasesPage)}>版本记录</button>
      </div>
    </div>
    {release && <p className="field-hint" role="status">{release.newer
      ? `发现${release.prerelease ? '预览版' : '新版本'} ${release.version}`
      : '当前版本没有可用更新。'}</p>}
    {release?.newer && <div className="app-update-download">
      <div className="app-update-actions">
        {installer && <button className="primary-button" type="button"
          onClick={() => void open(installer.url)}>
          <Icon name="tray" />{installer.previewArchive ? '获取' : '下载'} {installer.platform} 安装包
        </button>}
        <button className="secondary-button" type="button"
          onClick={() => void open(`${releasesPage}/tag/v${release.version}`)}>打开 {release.version} 发布页</button>
      </div>
      {installer?.previewArchive && <p className="field-hint">在浏览器登录 GitHub，下载 ZIP 后解压安装。</p>}
    </div>}
    {error && <p className="dialog-error" role="alert">{error}</p>}
  </section>
}
