import { useEffect, useState } from 'react'
import { getVersion } from '@tauri-apps/api/app'
import { api, message } from './api'
import type { AppRelease } from './api'
import { formatSize } from './size-limits'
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
  const previewArchive = release?.newerPreviewArchive
  const fallback = installer && installer.version !== release?.version
  const nativeInstaller = release?.runningUnderRosetta ? installer : undefined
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
      : nativeInstaller ? `当前运行的是 Intel 版，可换用 Apple Silicon 原生版 ${nativeInstaller.version}。`
      : '当前版本没有可用更新。'}</p>}
    {release && (release.newer || nativeInstaller) && <div className="app-update-download">
      {(!installer || (fallback && previewArchive?.version !== release.version)) && <p className="field-hint" role="status">
        {release.version} 暂未确认这台电脑可用的安装包。
        {fallback && ` 可先获取 ${installer.version}。`}
      </p>}
      <div className="app-update-actions">
        {installer && <button className="primary-button" type="button"
          onClick={() => void open(installer.url)}>
          <Icon name="tray" />{installer.previewArchive ? `获取 ${installer.platform} 试用 ZIP` :
            `下载 ${installer.platform} 安装包`}{fallback && ` ${installer.version}`}
        </button>}
        <button className="secondary-button" type="button"
          onClick={() => void open(`${releasesPage}/tag/v${release.version}`)}>打开 {release.version} 发布页</button>
      </div>
      {installer && <p className="field-hint">{installer.previewArchive ? `ZIP · ${formatSize(installer.bytes)}。在浏览器登录 GitHub，下载后解压安装。` :
        `安装包 · ${formatSize(installer.bytes)}`}</p>}
      {previewArchive && <div className="app-update-actions">
        <button className="secondary-button" type="button" onClick={() => void open(previewArchive.url)}>
          获取 {previewArchive.version} 试用 ZIP
        </button>
        <span className="field-hint">{formatSize(previewArchive.bytes)} · 登录 GitHub 后下载并解压</span>
      </div>}
      {Boolean(release.changes?.length) && <details className="app-update-changes">
        <summary>{release.version} 有哪些改动</summary>
        <ul>{release.changes?.map((change, index) => <li key={index}>{change}</li>)}</ul>
      </details>}
    </div>}
    {error && <p className="dialog-error" role="alert">{error}</p>}
  </section>
}
