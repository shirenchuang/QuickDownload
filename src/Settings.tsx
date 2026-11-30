import { useState } from 'react'
import type { FormEvent } from 'react'
import { open } from '@tauri-apps/plugin-dialog'
import { api, message } from './api'
import type { ExtensionBrowser, PreparedBrowserExtension, Settings as SettingsValue, Tools } from './api'
import { Icon } from './ui'
import { ConnectionSettings } from './ConnectionSettings'
import { defaultConnection, isValidExtractorRetry } from './connection'
import { TranscriptionSettings } from './TranscriptionSettings'
import { DeepSeekSettings } from './DeepSeekSettings'
import type { TranscriptionSettingsValue } from './transcription'
import { EngineUpdateSettings } from './EngineUpdateSettings'
import { AppVersionSettings } from './AppVersionSettings'
import { ArchiveSettings } from './ArchiveSettings'
import { Aria2Install } from './Aria2Install'
import type { Aria2InstallState } from './Aria2Install'
import type { DownloadPreset } from './Presets'
import { WebsiteDownloadPresets } from './WebsiteDownloadPresets'
import type { WebsitePresets } from './website-presets'
import './settings.css'
import { FolderOrganization } from './FolderOrganization'

type Props = {
  initial: SettingsValue
  tools: Tools | null
  toolsError: string
  checkingTools: boolean
  showInstallerRecovery: boolean
  aria2InstallState?: Aria2InstallState
  taskNotifications: boolean
  onTaskNotifications: (enabled: boolean) => Promise<void>
  returnToQueue?: boolean
  initialLoginSite?: string
  initialWeChatLink?: string
  extensionCreatorUrl?: string
  presets: DownloadPreset[]
  defaultPresetId: string
  onDefaultPreset: (id: string) => void
  websitePresets: WebsitePresets
  onWebsitePreset: (site: string, id: string) => void
  onCheckTools: () => void
  onOpenFolder: () => void
  onOpenExtractorCatalog: () => void
  onSave: (settings: SettingsValue, retryWeChat: boolean) => Promise<void>
  onTranscriptionInstalled: (value: TranscriptionSettingsValue) => void
  onOpenTranscription: () => void
}

const browserBookmark = "javascript:if(/^https?:$/.test(location.protocol))location.assign('quickdownload://add?url='+encodeURIComponent(location.href))"
const aria2Sources = { bundled: '随应用提供', downloaded: '已下载安装', system: '系统已安装', custom: '本机自定义' } as const
const extensionBrowserNames: Record<ExtensionBrowser, string> = { chrome: 'Chrome', edge: 'Edge', chromium: 'Chromium' }
const extensionAddresses: Record<ExtensionBrowser, string> = { chrome: 'chrome://extensions', edge: 'edge://extensions', chromium: 'chrome://extensions' }

export function Settings({ initial, tools, toolsError, checkingTools, showInstallerRecovery, aria2InstallState,
  taskNotifications, onTaskNotifications, returnToQueue, initialLoginSite, initialWeChatLink, extensionCreatorUrl,
  presets, defaultPresetId, onDefaultPreset, websitePresets, onWebsitePreset, onCheckTools, onOpenFolder,
  onOpenExtractorCatalog, onSave, onTranscriptionInstalled, onOpenTranscription }: Props) {
  const [destination, setDestination] = useState(initial.destination)
  const [concurrency, setConcurrency] = useState(initial.concurrency)
  const [connection, setConnection] = useState(initial.connection ?? defaultConnection)
  const [transcriptionBusy, setTranscriptionBusy] = useState(false)
  const [folderBy, setFolderBy] = useState(initial.folderBy ?? 'flat')
  const [error, setError] = useState('')
  const [saving, setSaving] = useState(false)
  const [picking, setPicking] = useState(false)
  const [cliReference, setCliReference] = useState('')
  const [cliStatus, setCliStatus] = useState('')
  const [bookmarkStatus, setBookmarkStatus] = useState('')
  const [extensionStatus, setExtensionStatus] = useState('')
  const [extensionError, setExtensionError] = useState('')
  const [extensionSetup, setExtensionSetup] = useState<PreparedBrowserExtension>()
  const [extensionReload, setExtensionReload] = useState(false)
  const [extensionAction, setExtensionAction] = useState<'prepare' | 'open' | 'update' | 'zip' | 'creator' | ExtensionBrowser>()
  const [setupBrowser, setSetupBrowser] = useState<ExtensionBrowser>()
  const extensionFolder = extensionSetup?.folder
  const [aria2Busy, setAria2Busy] = useState(false)
  const [aria2Error, setAria2Error] = useState('')
  const [notificationBusy, setNotificationBusy] = useState(false)
  const [notificationError, setNotificationError] = useState('')
  const [notificationNotice, setNotificationNotice] = useState('')

  async function configureNotification(enabled?: boolean) {
    if (notificationBusy) return
    setNotificationBusy(true)
    setNotificationError('')
    setNotificationNotice('')
    try {
      if (enabled !== undefined) {
        await onTaskNotifications(enabled)
      } else {
        await api.testTaskNotification()
        setNotificationNotice('已请求发送测试提醒。若未看到，请查看系统通知设置。')
      }
    } catch (failure) {
      setNotificationError(message(failure))
    } finally {
      setNotificationBusy(false)
    }
  }

  async function configureAria2(action: 'select' | 'reset' | 'docs') {
    setAria2Error('')
    setAria2Busy(true)
    try {
      if (action === 'docs') {
        await api.openSourcePage('https://aria2.github.io/')
        return
      }
      const path = action === 'select' ? await open({
        title: '选择本机的 aria2c 程序', defaultPath: tools?.aria2Path ?? undefined, directory: false, multiple: false,
      }) : null
      if (action === 'select' && !path) return
      await api.setAria2Path(path)
      onCheckTools()
    } catch (failure) {
      setAria2Error(message(failure))
    } finally {
      setAria2Busy(false)
    }
  }

  async function prepareExtension(action: NonNullable<typeof extensionAction>) {
    if (extensionAction) return
    setExtensionStatus('')
    setExtensionError('')
    setExtensionAction(action)
    try {
      if (action === 'zip') {
        if (await api.exportBrowserExtension()) setExtensionStatus('ZIP 已导出。可复制到另一台电脑解压并安装。')
      } else if (action === 'prepare' || action === 'open') {
        setExtensionSetup(await api.prepareBrowserExtension(action === 'open'))
        setExtensionReload(false)
        if (action === 'prepare') setExtensionStatus('扩展文件夹已准备好。')
      } else if (action === 'update') {
        const update = await api.updateBrowserExtension()
        if (update) {
          setExtensionSetup(update)
          setExtensionReload(true)
          setExtensionStatus(update.backup ? `扩展已更新到 ${update.version}。` : `扩展文件已是 ${update.version}。`)
        }
      } else if (action === 'creator') {
        if (extensionCreatorUrl && setupBrowser) await api.openSourcePage(extensionCreatorUrl, setupBrowser)
      } else {
        await api.openBrowserExtensionGuide(action)
        setSetupBrowser(action)
      }
    } catch (failure) {
      setExtensionError(message(failure))
    } finally {
      setExtensionAction(undefined)
    }
  }

  async function copyExtensionValue(value: string, label: string) {
    setExtensionStatus('')
    setExtensionError('')
    try {
      await navigator.clipboard.writeText(value)
      setExtensionStatus(`已复制${label}。`)
    } catch {
      setExtensionError(`无法访问剪贴板。可选中${label}手动复制。`)
    }
  }

  async function copyBookmark() {
    try {
      await navigator.clipboard.writeText(browserBookmark)
      setBookmarkStatus('已复制书签代码')
    } catch {
      setBookmarkStatus('可选中下方代码并复制')
    }
  }

  async function showReference() {
    try {
      const reference = await api.engineReference()
      setCliReference(reference)
      setCliStatus('')
      try {
        await navigator.clipboard.writeText(reference)
        setCliStatus('已复制到剪贴板')
      } catch {
        setCliStatus('可选中下方命令并复制')
      }
    } catch (failure) {
      setCliStatus(message(failure))
    }
  }

  async function chooseFolder() {
    setError('')
    setPicking(true)
    try {
      const chosen = await open({ title: '选择保存位置', defaultPath: destination || undefined, directory: true, multiple: false })
      if (chosen) setDestination(chosen)
    } catch (failure) {
      setError(message(failure))
    } finally {
      setPicking(false)
    }
  }

  async function save(event: FormEvent) {
    event.preventDefault()
    if (transcriptionBusy || saving) return
    const retryWeChat = ((event.nativeEvent as SubmitEvent).submitter as HTMLButtonElement | null)?.name === 'retry-wechat'
    if (!destination.trim()) {
      setError('请填写保存位置。')
      return
    }
    const invalidSite = Object.entries(connection.siteExtractorRetries ?? {}).find(([, retry]) => !isValidExtractorRetry(retry))
    if (invalidSite || !isValidExtractorRetry(connection.extractorRetry)) {
      setError(`请核对${invalidSite ? ` ${invalidSite[0]} 的` : '全局'}解析重试次数和等待间隔。`)
      return
    }
    setError('')
    setSaving(true)
    try {
      await onSave({ destination: destination.trim(), concurrency, connection, transcription: initial.transcription, folderBy }, retryWeChat)
    } catch (failure) {
      setError(message(failure))
    } finally {
      setSaving(false)
    }
  }

  return <>
    <AppVersionSettings showInstallerRecovery={showInstallerRecovery} />
    <form className="settings-form" onSubmit={save}>
      <div className="setting-field">
        <label htmlFor="save-path">保存位置</label>
        <div className="path-field">
          <input id="save-path" value={destination} onChange={event => { setDestination(event.target.value); setError('') }} />
          <button className="secondary-button" type="button" disabled={picking} onClick={chooseFolder}><Icon name="folder" />选择文件夹</button>
        </div>
      </div>
      <label>同时下载任务数
        <select value={concurrency} onChange={event => setConcurrency(Number(event.target.value))}>
          {[1, 2, 3, 4].map(value => <option key={value} value={value}>{value}</option>)}
        </select>
      </label>
      <TranscriptionSettings value={initial.transcription} onChange={onTranscriptionInstalled}
        onBusyChange={setTranscriptionBusy} disabled={saving} mediaActions={(working, configured) => configured &&
          <button className="primary-button transcription-open" type="button" disabled={working} onClick={onOpenTranscription}>
            <Icon name="audio" />开始使用转写
          </button>} />
      <FolderOrganization value={folderBy} onChange={setFolderBy} disabled={saving} />
      <div className="setting-field">
        <label htmlFor="default-download-preset">默认下载方案</label>
        <select id="default-download-preset" value={defaultPresetId} onChange={event => onDefaultPreset(event.currentTarget.value)}>
          <option value="">使用初始选项</option>
          {presets.map(preset => <option key={preset.id} value={preset.id}>{preset.name}</option>)}
        </select>
        <p className="field-hint">解析新链接或快速下载时自动应用。</p>
      </div>
      <WebsiteDownloadPresets presets={presets} defaultPresetId={defaultPresetId} rules={websitePresets}
        onChange={onWebsitePreset} disabled={saving} />
      <ConnectionSettings value={connection} onChange={setConnection} disabled={saving} initialLoginSite={initialLoginSite} initialWeChatLink={initialWeChatLink} />
      {error && <p className="dialog-error" role="alert">{error}</p>}
      <div className="settings-actions">
        <button className="primary-button" type="submit" disabled={saving || transcriptionBusy}>{saving ? '正在保存…' : returnToQueue ? '保存并返回队列' : '保存设置'}</button>
        <button className="secondary-button" type="button" onClick={onOpenFolder}>打开当前保存位置</button>
      </div>
    </form>
    <DeepSeekSettings />
    <section className="tool-panel" aria-labelledby="task-notifications-heading">
      <div className="tool-heading">
        <h2 id="task-notifications-heading">后台任务提醒</h2>
        <button type="button" className="secondary-button" disabled={notificationBusy}
          onClick={() => void configureNotification()}>发送测试提醒</button>
      </div>
      <label className="checkline">
        <input type="checkbox" checked={taskNotifications} disabled={notificationBusy}
          aria-describedby="task-notifications-help"
          onChange={event => void configureNotification(event.currentTarget.checked)} />
        <span>在系统通知中显示任务结果</span>
      </label>
      <p id="task-notifications-help" className="field-hint">窗口在后台时，合并提醒下载、转写和字幕翻译的结果。</p>
      {notificationNotice && <p className="field-hint" role="status">{notificationNotice}</p>}
      {notificationError && <p className="dialog-error" role="alert">{notificationError}</p>}
    </section>
    <section className="tool-panel" aria-labelledby="tool-heading">
      <div className="tool-heading">
        <h2 id="tool-heading">下载工具</h2>
        <div className="tool-heading-actions">
          <button className="secondary-button" type="button" onClick={onOpenExtractorCatalog}><Icon name="search" />网站支持</button>
          <button className="secondary-button" type="button" disabled={checkingTools} onClick={onCheckTools}><Icon name="retry" />重新检测</button>
        </div>
      </div>
      {tools ? (
        <dl className="tool-list">
          {([
            ['yt-dlp', tools.ytDlp],
            ['FFmpeg', tools.ffmpeg],
            ['ffprobe', tools.ffprobe],
            ['Deno', tools.deno],
          ] as const).map(([name, available]) => (
            <div key={name}><dt>{name}</dt><dd className="task-badge" data-color={available ? 'green' : 'amber'}><Icon name={available ? 'check' : 'alert'} />{available ? '可用' : '未检测到'}</dd></div>
          ))}
        </dl>
      ) : <p className="field-hint" role={toolsError ? 'alert' : 'status'}>{toolsError || '正在检测下载工具…'}</p>}
      <section className="aria2-tool" aria-labelledby="aria2-heading">
        <div className="aria2-tool-heading">
          <h3 id="aria2-heading">HTTP 多连接下载</h3>
          {tools && <span role="status" className="task-badge" data-color={tools.aria2Available ? 'green' : 'amber'}>
            {tools.aria2Available ? (tools.aria2Source ? aria2Sources[tools.aria2Source] : '可用') : '待启用'}
          </span>}
        </div>
        <p className="field-hint">启用组件后，可在下载选项为支持 Range 的 HTTP 文件选择多条连接。</p>
        {!tools?.aria2Available && aria2InstallState && <Aria2Install state={aria2InstallState} disabled={aria2Busy || checkingTools} />}
        <details className="advanced">
          <summary>多连接高级配置</summary>
          {tools?.aria2Path && <p className="field-hint aria2-path" title={tools.aria2Path}>{tools.aria2Path}</p>}
          <div className="settings-actions">
            <button className="secondary-button" type="button" disabled={aria2Busy || checkingTools || Boolean(aria2InstallState?.progress)}
              onClick={() => void configureAria2('select')}><Icon name="folder" />选择 aria2c 程序</button>
            {tools?.aria2Path && <button className="secondary-button" type="button" disabled={aria2Busy || checkingTools || Boolean(aria2InstallState?.progress)}
              onClick={() => void configureAria2('reset')}>恢复自动选择</button>}
            <button className="secondary-button" type="button" disabled={aria2Busy}
              onClick={() => void configureAria2('docs')}>打开 aria2 官网</button>
          </div>
          {aria2Error && <p className="dialog-error" role="alert">{aria2Error}</p>}
        </details>
      </section>
      <EngineUpdateSettings missing={tools?.ytDlp === false} onChanged={onCheckTools} />
      {tools?.ytDlp && <details className="advanced">
        <summary>yt-dlp 命令行</summary>
        <p className="field-hint">在终端运行帮助命令可查看当前下载引擎的全部参数。</p>
        <button className="secondary-button" type="button" onClick={() => void showReference()}>复制帮助命令</button>
        {cliReference && <textarea className="cli-reference" aria-label="yt-dlp 帮助命令" readOnly value={cliReference} rows={2} onFocus={event => event.currentTarget.select()} />}
        {cliStatus && <p className="field-hint" role="status">{cliStatus}</p>}
      </details>}
    </section>
    <section className="tool-panel" aria-labelledby="browser-integration-heading">
      <div className="tool-heading">
        <h2 id="browser-integration-heading">从浏览器发送链接</h2>
        <button id="export-browser-extension" className="secondary-button" type="button" disabled={Boolean(extensionAction)}
          onClick={() => void prepareExtension(extensionFolder && !extensionReload ? 'open' : 'prepare')}>
          <Icon name="folder" />{extensionAction === 'prepare' ? '正在准备…' : extensionFolder && !extensionReload ? '打开扩展文件夹' : '准备 Chrome / Edge 扩展'}
        </button>
      </div>
      {extensionSetup && <p className="field-hint">{extensionReload
        ? '在浏览器的扩展管理页开启「开发者模式」，在原来的 QuickDownload 扩展上点「重新加载」。'
        : '打开浏览器的扩展管理页，开启「开发者模式」，点「加载已解压的扩展程序」，选择下面的文件夹。'}</p>}
      {extensionReload && <p className="field-hint">重新加载会清除浏览器里已收集的作品。可先发送或保存链接清单。</p>}
      {extensionFolder && <input className="cli-reference" aria-label="扩展文件夹路径" readOnly value={extensionFolder}
        onFocus={event => event.currentTarget.select()} />}
      <div className="settings-actions">
        <button className="secondary-button" type="button" disabled={Boolean(extensionAction)}
          onClick={() => void prepareExtension('update')}><Icon name="retry" />
          {extensionAction === 'update' ? '正在核对扩展…' : '更新已安装的扩展'}
        </button>
        {extensionSetup?.browsers.map(browser => <button key={browser} className="secondary-button" type="button"
          disabled={Boolean(extensionAction)} onClick={() => void prepareExtension(browser)}>
          <Icon name="link" />在 {extensionBrowserNames[browser]} 查看{extensionReload ? '管理' : '安装'}步骤
        </button>)}
        {extensionFolder && <button className="secondary-button" type="button"
          onClick={() => void copyExtensionValue(extensionFolder, '扩展文件夹路径')}>
          <Icon name="clipboard" />复制文件夹路径
        </button>}
        <button className="media-link-button" type="button" disabled={Boolean(extensionAction)} onClick={() => void prepareExtension('zip')}>
          {extensionAction === 'zip' ? '正在导出…' : '导出 ZIP'}
        </button>
      </div>
      {setupBrowser && <div>
        <p className="field-hint">将下方地址粘贴到 {extensionBrowserNames[setupBrowser]} 的地址栏。</p>
        <input className="cli-reference" aria-label="扩展管理地址" readOnly value={extensionAddresses[setupBrowser]}
          onFocus={event => event.currentTarget.select()} />
        <button className="media-link-button" type="button"
          onClick={() => void copyExtensionValue(extensionAddresses[setupBrowser], '扩展管理地址')}>
          <Icon name="clipboard" />复制扩展管理地址
        </button>
      </div>}
      {extensionCreatorUrl && setupBrowser && <button className="media-link-button" type="button"
        disabled={Boolean(extensionAction)} onClick={() => void prepareExtension('creator')}>
        <Icon name="link" />在 {extensionBrowserNames[setupBrowser]} 打开博主作品
      </button>}
      {extensionSetup && !setupBrowser && <details className="advanced">
        <summary>手动打开扩展管理</summary>
        <p className="field-hint">在 Chrome 或 Chromium 地址栏输入 <code>chrome://extensions</code>，在 Edge 输入 <code>edge://extensions</code>。</p>
      </details>}
      {extensionSetup?.backup && <details className="advanced">
        <summary>旧版备份位置</summary>
        <input className="cli-reference" aria-label="旧版扩展备份路径" readOnly value={extensionSetup.backup}
          onFocus={event => event.currentTarget.select()} />
      </details>}
      <p className="field-hint">安装后可用工具栏发送当前网页，或右键发送链接、媒体地址及选中的链接。收到的链接可在 QuickDownload 中核对。</p>
      <p className="field-hint">在 B 站投稿页或抖音博主主页，打开扩展即可勾选已显示的视频。用同一标签页翻页或滚动，再打开扩展可继续收集，每批可发送 100 项。</p>
      {extensionStatus && <p className="field-hint" role="status">{extensionStatus}</p>}
      {extensionError && <p className="dialog-error" role="alert">{extensionError}</p>}
      <details className="advanced">
        <summary>使用浏览器书签</summary>
        <p className="field-hint">在浏览器新建书签，把代码填入网址。打开网页后点击书签发送当前链接。</p>
        <button className="secondary-button" type="button" onClick={() => void copyBookmark()}><Icon name="clipboard" />复制书签代码</button>
        {bookmarkStatus && <>
          <textarea className="cli-reference" aria-label="发送到 QuickDownload 的书签代码" readOnly value={browserBookmark}
            rows={2} onFocus={event => event.currentTarget.select()} />
          <p className="field-hint" role="status">{bookmarkStatus}</p>
        </>}
      </details>
    </section>
    <ArchiveSettings />
  </>
}
