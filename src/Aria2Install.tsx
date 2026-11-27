import type { Aria2InstallPackage, Aria2InstallProgress } from './api'
import { Icon } from './ui'

export type Aria2InstallState = {
  package: Aria2InstallPackage
  progress?: Aria2InstallProgress
  error: string
  onInstall: () => void
  onOpenRelease: () => void
}

export function Aria2Install({ state, disabled }: { state: Aria2InstallState; disabled?: boolean }) {
  const { package: release, progress, error } = state
  const percent = progress?.phase === 'downloading' ? Math.floor(progress.downloaded / release.bytes * 100) : 0
  return <div className="aria2-install">
    {progress ? <>
      <span role="status">{progress.phase === 'checking' ? '正在校验并启用组件…' : `正在下载多连接组件 · ${percent}%`}</span>
      <progress aria-label="多连接组件下载进度" max={release.bytes}
        value={progress.phase === 'downloading' ? progress.downloaded : undefined} />
    </> : <>
      <button className="secondary-button" type="button" disabled={disabled} onClick={state.onInstall}>
        <Icon name="tray" tiny />{error ? '重新下载并启用' : '下载并启用'} · {(release.bytes / 1_000_000).toFixed(1)} MB
      </button>
      {error && <>
        <p className="dialog-error" role="alert">{error}</p>
        <button className="media-link-button" type="button" disabled={disabled} onClick={state.onOpenRelease}>在浏览器下载官方发布包</button>
      </>}
    </>}
  </div>
}
