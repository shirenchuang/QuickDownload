import { useEffect, useId, useRef, useState } from 'react'
import type { Dispatch, SetStateAction } from 'react'
import { open } from '@tauri-apps/plugin-dialog'
import { api, message } from './api'
import type { WeChatServiceStatus, WeChatShareTest } from './api'
import { cookieBrowsers, sourceAddressError, youtubeMetadataLanguages } from './connection'
import type { Connection, CookieBrowser, ExtractorRetry, IpFamily, SiteLogin, SiteNetwork, SiteRequestHeaders, YoutubeMetadataLanguage } from './connection'
import { ExtractorRetryControls } from './RetryDelayControls'
import { linksInText, weChatShareUrl } from './link-analysis'
import { EngineCacheSettings } from './EngineCacheSettings'
import './connection-settings.css'

interface Props {
  value: Connection
  onChange: Dispatch<SetStateAction<Connection>>
  disabled?: boolean
  initialLoginSite?: string
  initialWeChatLink?: string
}

const isMac = typeof navigator !== 'undefined' && /Macintosh|Mac OS X/.test(navigator.userAgent)

type LoginChoice = 'inherit' | 'anonymous' | 'file' | 'netrc' | CookieBrowser

const commonSites = [
  ['youtube.com', 'YouTube'],
  ['douyin.com', '抖音'],
  ['bilibili.com', '哔哩哔哩'],
  ['soundcloud.com', 'SoundCloud'],
  ['vimeo.com', 'Vimeo'],
] as const

const siteNetworkLabels = { system: '系统默认', direct: '直连', proxy: '自定义代理' } as const

export function ConnectionSettings({ value, onChange, disabled = false, initialLoginSite, initialWeChatLink }: Props) {
  const network = value.direct ? 'direct' : value.proxy !== null ? 'proxy' : 'automatic'
  const addressError = sourceAddressError(value.sourceAddress, value.ipFamily)
  const addressInput = useRef<HTMLInputElement>(null)
  const addressHint = useId()
  const addressFeedback = useId()
  useEffect(() => { addressInput.current?.setCustomValidity(addressError) }, [addressError])

  return <fieldset className="connection-settings" disabled={disabled}>
    <legend>网络与登录</legend>
    <label>连接方式
      <select id="default-network" value={network} onChange={event => {
        const choice = event.currentTarget.value
        onChange({ ...value, direct: choice === 'direct', proxy: choice === 'proxy' ? '' : null })
      }}>
        <option value="automatic">系统默认</option>
        <option value="direct">直连</option>
        <option value="proxy">自定义代理</option>
      </select>
    </label>
    {network === 'proxy' && <label>代理地址
      <input type="url" required autoCapitalize="off" autoComplete="off" spellCheck={false}
        placeholder="http://127.0.0.1:7890" value={value.proxy ?? ''}
        onChange={event => onChange({ ...value, proxy: event.currentTarget.value })} />
      <span className="connection-hint">支持 HTTP、HTTPS 和 SOCKS 代理地址。请填写无需账号密码的地址。</span>
    </label>}
    <div className="connection-fields">
      <label>IP 版本
        <select value={value.ipFamily ?? 'automatic'} aria-describedby={addressHint}
          onChange={event => onChange({ ...value, ipFamily: event.currentTarget.value as IpFamily })}>
          <option value="automatic">自动选择</option>
          <option value="ipv4">仅 IPv4</option>
          <option value="ipv6">仅 IPv6</option>
        </select>
      </label>
      <label>绑定本机 IP
        <input ref={addressInput} type="text" maxLength={45} autoCapitalize="off" autoComplete="off" spellCheck={false}
          placeholder="可选，例如 192.168.1.10"
          value={value.sourceAddress ?? ''} aria-invalid={addressError ? true : undefined}
          aria-describedby={addressError ? addressHint + ' ' + addressFeedback : addressHint}
          onChange={event => onChange({ ...value, sourceAddress: event.currentTarget.value || null })} />
      </label>
    </div>
    <p className="connection-hint" id={addressHint}>留空使用系统分配的本机地址。这里的 IP 设置用于 yt-dlp 连接，FFmpeg 直接读取的流使用自己的网络设置。</p>
    {addressError && <p id={addressFeedback} className="dialog-error" role="alert">{addressError}</p>}
    <WebsiteSettings value={value} onChange={onChange} initialLoginSite={initialLoginSite} />
    <WeChatChannelsSettings value={value} onChange={onChange} initialLink={initialWeChatLink} />
    <EngineCacheSettings enabled={!value.disableExtractorCache}
      onEnabledChange={enabled => onChange(previous => ({ ...previous, disableExtractorCache: !enabled }))} />
    <details className="connection-tuning">
      <summary>下载网络参数</summary>
      <label className="checkline connection-auto-retry">
        <input type="checkbox" checked={value.autoRetryDownloads !== false}
          onChange={event => onChange({ ...value, autoRetryDownloads: event.currentTarget.checked })} />网络中断后自动重试下载
      </label>
      <p className="connection-hint">下载组件用完重试后，队列可再尝试两次。任务的 HTTP 重试次数为 0 时关闭自动重试。</p>
      <div className="connection-fields connection-limits">
        <label>重试次数
          <input type="number" min={0} max={20} value={value.retries} required
            onChange={event => onChange({ ...value, retries: Number(event.currentTarget.value) })} />
        </label>
        <label>分片并发数
          <input type="number" min={1} max={16} value={value.fragmentConcurrency} required
            onChange={event => onChange({ ...value, fragmentConcurrency: Number(event.currentTarget.value) })} />
        </label>
        <label>每任务限速（KiB/s）
          <input type="number" placeholder="不限速" min={1} max={1048576} value={value.speedLimitKib ?? ''}
            onChange={event => onChange({ ...value, speedLimitKib: event.currentTarget.value === '' ? null : event.currentTarget.valueAsNumber })} />
        </label>
      </div>
      <div className="connection-extractor-retries">
        <ExtractorRetryControls label="全局解析重试" inheritLabel="默认重试 1 次" value={value.extractorRetry}
          onChange={extractorRetry => onChange(previous => ({ ...previous, extractorRetry }))} />
        <p className="connection-hint">用于 yt-dlp 判定可重试的来源解析错误。打开链接、搜索、订阅检查都有各自的超时与站点限流等待。</p>
      </div>
    </details>
  </fieldset>
}

const defaultWeChatPort = 2022
const weChatStatusMessages: Record<WeChatServiceStatus, string> = {
  ready: '服务报告可以解析视频号分享链接。可用下方链接验证具体作品。',
  notReady: '已连接下载器。请在下载器里完成分享解析授权，或按它的提示连接电脑微信，再试解析。',
  unreported: '端口有响应，但未报告视频号解析状态。可用下方链接试解析。',
}

type WeChatFeedback = { text: string; error?: boolean; media?: WeChatShareTest; retryOriginal?: boolean }

function WeChatChannelsSettings({ value, onChange, initialLink = '' }: Pick<Props, 'value' | 'onChange'> & { initialLink?: string }) {
  const [link, setLink] = useState(initialLink)
  const [working, setWorking] = useState<'service' | 'share'>()
  const [feedback, setFeedback] = useState<WeChatFeedback>()
  const port = value.wechatChannelsPort ?? defaultWeChatPort
  const validPort = Number.isInteger(port) && port >= 1 && port <= 65535

  async function check(kind: 'service' | 'share') {
    if (!validPort || working || (kind === 'share' && !link.trim())) return
    setWorking(kind)
    setFeedback(undefined)
    try {
      if (kind === 'service') {
        const status = await api.checkWeChatService(port)
        setFeedback({ text: weChatStatusMessages[status] })
        if (status !== 'unreported') onChange(previous => ({ ...previous, wechatChannelsPort: previous.wechatChannelsPort ?? port }))
      } else {
        const shares = new Set(linksInText(link).map(url => weChatShareUrl(new URL(url))).filter(url => url !== null))
        const [share] = shares
        if (!share || shares.size !== 1) {
          setFeedback({ text: '请粘贴一条视频号作品的分享链接或含该链接的分享文字。', error: true })
          return
        }
        const media = await api.testWeChatShare(share, { ...value, wechatChannelsPort: port })
        setFeedback({ text: `试解析成功 · ${media.formatCount} 个可读 MP4 格式`, media,
          retryOriginal: Boolean(initialLink && weChatShareUrl(new URL(initialLink)) === share) })
        onChange(previous => ({ ...previous, wechatChannelsPort: previous.wechatChannelsPort ?? port }))
      }
    } catch (failure) {
      setFeedback({ text: message(failure), error: true })
    } finally {
      setWorking(undefined)
    }
  }

  async function openHelper(url: string) {
    try {
      await api.openSourcePage(url)
    } catch (failure) {
      setFeedback({ text: message(failure), error: true })
    }
  }

  return <details id="wechat-channels-setup" className="connection-tuning wechat-setup">
    <summary>微信视频号解析</summary>
    <p className="connection-hint wechat-setup-intro">启动视频号下载器并完成授权后，把微信分享链接粘贴到下载队列。QuickDownload 会自动连接使用默认端口的下载器。</p>
    <div className="wechat-setup-actions">
      <button className="secondary-button" type="button" onClick={() => void openHelper('https://github.com/ltaoo/wx_channels_download/releases/latest')}>获取视频号下载器</button>
      <button className="batch-link" type="button" onClick={() => void openHelper('https://ltaoo.github.io/wx_channels_download/guide/start.html')}>查看使用说明</button>
    </div>
    <div className="wechat-connection-row">
      <label>视频号分享链接（可选）
        <input id="wechat-share-link" type="text" inputMode="url" autoCapitalize="off" autoComplete="off" spellCheck={false}
          placeholder="粘贴视频号链接或分享文字" maxLength={8192} value={link} disabled={Boolean(working)}
          onChange={event => { setLink(event.currentTarget.value); setFeedback(undefined) }} />
      </label>
      <button type="button" className="secondary-button" disabled={!validPort || !link.trim() || Boolean(working)}
        onClick={() => void check('share')}>{working === 'share' ? '正在试解析…' : '试解析作品'}</button>
    </div>
    <details className="wechat-port-settings">
      <summary>本机服务设置</summary>
      <div className="wechat-connection-row">
        <label>本机解析服务端口
          <input id="wechat-channels-port" type="number" min={1} max={65535} step={1}
            placeholder={String(defaultWeChatPort)} value={value.wechatChannelsPort ?? ''}
            aria-describedby="wechat-channels-hint" disabled={Boolean(working)} onChange={event => {
              const next = event.currentTarget.value === '' ? null : event.currentTarget.valueAsNumber
              onChange(previous => ({ ...previous, wechatChannelsPort: next }))
              setFeedback(undefined)
            }} />
        </label>
        <button type="button" className="secondary-button" disabled={!validPort || Boolean(working)}
          onClick={() => void check('service')}>{working === 'service' ? '正在检测…' : '检测服务'}</button>
      </div>
      <p className="connection-hint" id="wechat-channels-hint">默认自动检测本机 2022 端口。下载器使用其他端口时，填写端口后保存。</p>
    </details>
    {feedback && <div className={feedback.error ? 'dialog-error' : 'wechat-connection-result'} role={feedback.error ? 'alert' : 'status'}>
      <p>{feedback.text}</p>
      {feedback.media && <p><strong dir="auto">{feedback.media.title}</strong>{feedback.media.author && ` · ${feedback.media.author}`}</p>}
      {feedback.retryOriginal && <button className="primary-button" type="submit" name="retry-wechat">保存并重试此链接</button>}
    </div>}
  </details>
}

export function WebsiteSettings({ value, onChange, initialLoginSite = '', disabled, focus, onWorkingChange }: Omit<Props, 'initialWeChatLink'> & {
  focus?: 'login' | 'network'
  onWorkingChange?: (working: boolean) => void
}) {
  const [site, setSite] = useState(initialLoginSite)
  const [adding, setAdding] = useState(false)
  const [siteInput, setSiteInput] = useState('')
  const [working, setWorking] = useState(false)
  const [error, setError] = useState('')
  const configured = value.siteLogins ?? {}
  const networks = value.siteNetworks ?? {}
  const downloadLimits = value.siteDownloadLimits ?? {}
  const siteHeaders = value.siteRequestHeaders ?? {}
  const retries = value.siteExtractorRetries ?? {}
  const extractorArguments = value.siteExtractorArguments ?? {}
  const stored = site && Object.hasOwn(configured, site) ? configured[site] : undefined
  const useBilibiliLogin = site === 'space.bilibili.com' && Object.hasOwn(configured, 'bilibili.com')
  const network = site && Object.hasOwn(networks, site) ? networks[site] : undefined
  const downloadLimit = site && Object.hasOwn(downloadLimits, site) ? downloadLimits[site] : undefined
  const headers = site && Object.hasOwn(siteHeaders, site) ? siteHeaders[site] : undefined
  const retry = site && Object.hasOwn(retries, site) ? retries[site] : undefined
  const browser = site ? stored?.mode === 'browser' ? stored.browser : null : value.cookieBrowser
  const profile = site ? stored?.mode === 'browser' ? stored.profile : undefined : value.cookieProfile
  const file = site ? stored?.mode === 'file' ? stored.path : null : value.cookieFile
  const netrc = stored?.mode === 'netrc' ? stored.path : null
  const choice = browser ?? (file ? 'file' : netrc ? 'netrc' : site && !stored ? 'inherit' : 'anonymous')
  const sites = new Map<string, string>(commonSites)
  for (const host of [...Object.keys(configured), ...Object.keys(networks), ...Object.keys(siteHeaders),
    ...Object.keys(downloadLimits), ...Object.keys(retries), ...Object.keys(extractorArguments), site]) {
    if (host && !sites.has(host)) sites.set(host, host)
  }

  function updateRetry(retry?: ExtractorRetry) {
    if (!site) return
    onChange(previous => {
      const siteExtractorRetries = { ...previous.siteExtractorRetries }
      if (retry) siteExtractorRetries[site] = retry
      else delete siteExtractorRetries[site]
      return { ...previous, siteExtractorRetries }
    })
  }

  function updateExtractorArguments(text: string) {
    if (!site) return
    onChange(previous => {
      const siteExtractorArguments = { ...previous.siteExtractorArguments }
      if (text.trim()) siteExtractorArguments[site] = text
      else delete siteExtractorArguments[site]
      return { ...previous, siteExtractorArguments }
    })
  }

  function updateNetwork(network?: SiteNetwork) {
    if (!site) return
    onChange(previous => {
      const siteNetworks = { ...previous.siteNetworks }
      if (network) siteNetworks[site] = network
      else delete siteNetworks[site]
      return { ...previous, siteNetworks }
    })
  }

  function updateDownloadLimit(limit: string) {
    onChange(previous => {
      if (limit) return { ...previous, siteDownloadLimits: { ...previous.siteDownloadLimits, [site]: Number(limit) } }
      const siteDownloadLimits = { ...previous.siteDownloadLimits }
      delete siteDownloadLimits[site]
      return { ...previous, siteDownloadLimits }
    })
  }

  function updateHeader(name: keyof SiteRequestHeaders, text: string) {
    if (!site) return
    onChange(previous => {
      const siteRequestHeaders = { ...previous.siteRequestHeaders }
      const next = { ...(Object.hasOwn(siteRequestHeaders, site) ? siteRequestHeaders[site] : {}), [name]: text.trim() ? text : undefined }
      if (next.referer || next.userAgent) siteRequestHeaders[site] = next
      else delete siteRequestHeaders[site]
      return { ...previous, siteRequestHeaders }
    })
  }

  function update(login?: SiteLogin) {
    if (!site) {
      const cookieBrowser = login?.mode === 'browser' ? login.browser : null
      const cookieProfile = login?.mode === 'browser' ? login.profile ?? null : null
      const cookieFile = login?.mode === 'file' ? login.path : null
      onChange(previous => ({ ...previous, cookieBrowser, cookieProfile, cookieFile }))
      return
    }
    onChange(previous => {
      const siteLogins = login ? { ...previous.siteLogins, [site]: login } : { ...previous.siteLogins }
      if (!login) delete siteLogins[site]
      return { ...previous, siteLogins }
    })
  }

  async function chooseLoginFile(mode: 'file' | 'netrc') {
    setError('')
    setWorking(true)
    onWorkingChange?.(true)
    try {
      const path = await open({
        title: mode === 'netrc' ? '选择账号文件（.netrc）' : '选择 Netscape Cookies 文件',
        defaultPath: (mode === 'netrc' ? netrc : file) ?? undefined,
        directory: false,
        multiple: false,
      })
      if (path) update({ mode, path })
    } catch (failure) {
      setError(message(failure))
    } finally {
      setWorking(false)
      onWorkingChange?.(false)
    }
  }

  function chooseLogin(next: LoginChoice) {
    setError('')
    switch (next) {
      case 'file':
      case 'netrc': void chooseLoginFile(next); break
      case 'inherit': update(); break
      case 'anonymous': update({ mode: 'anonymous' }); break
      default: update({ mode: 'browser', browser: next })
    }
  }

  async function selectOtherSite() {
    if (!siteInput.trim() || working) return
    setWorking(true)
    setError('')
    try {
      setSite(await api.resolveLoginSite(siteInput))
      setAdding(false)
      setSiteInput('')
      requestAnimationFrame(() => document.getElementById('website-login')?.focus())
    } catch (failure) {
      setError(message(failure))
    } finally {
      setWorking(false)
    }
  }

  return <fieldset className="website-login" disabled={disabled || working}>
    <legend>{focus ? site : '网站连接与登录'}</legend>
    {focus !== 'network' && <div className={focus ? undefined : 'connection-fields'}>
      {!focus && <label htmlFor="login-website">应用到
        <select id="login-website" value={site} onChange={event => {
          setSite(event.currentTarget.value)
          setError('')
        }}>
          <option value="">所有网站的默认设置</option>
          {[...sites].map(([host, name]) => <option key={host} value={host}>
            {name}{Object.hasOwn(configured, host) ? ' · 已配置' : ''}{Object.hasOwn(networks, host) ? ' · ' + siteNetworkLabels[networks[host].mode] : ''}
            {Object.hasOwn(downloadLimits, host) ? ` · 同时下载 ${downloadLimits[host]} 项` : ''}
            {Object.hasOwn(retries, host) ? ' · 自定义解析重试' : ''}
            {Object.hasOwn(extractorArguments, host) ? ' · 自定义解析参数' : ''}
          </option>)}
        </select>
      </label>}
      <label htmlFor="website-login">登录来源
        <select id="website-login" data-autofocus={focus === 'login' || undefined} value={choice} onChange={event => chooseLogin(event.currentTarget.value as LoginChoice)}>
          {site && <option value="inherit">{useBilibiliLogin ? '沿用哔哩哔哩登录设置' : '使用默认设置'}</option>}
          <option value="anonymous">{site ? '不使用登录信息' : '不使用 Cookies'}</option>
          {cookieBrowsers.filter(([id]) => id !== 'safari' || isMac).map(([id, label]) => <option key={id} value={id}>{label}</option>)}
          <option value="file">使用 Cookies 文件…</option>
          {site && <option value="netrc">使用账号文件（.netrc）…</option>}
        </select>
      </label>
    </div>}
    {site && focus !== 'login' && <div className={focus ? 'connection-auth' : 'connection-fields'}>
      <label>此网站的连接方式
        <select id="website-network" data-autofocus={focus === 'network' || undefined} value={network?.mode ?? 'inherit'} onChange={event => {
          const next = event.currentTarget.value
          if (next === 'proxy') updateNetwork({ mode: 'proxy', url: '' })
          else if (next === 'direct' || next === 'system') updateNetwork({ mode: next })
          else updateNetwork()
        }}>
          <option value="inherit">沿用全局设置</option>
          {Object.entries(siteNetworkLabels).map(([mode, label]) => <option value={mode} key={mode}>{label}</option>)}
        </select>
      </label>
      {!focus && <label>此网站同时下载上限
        <select value={downloadLimit ?? ''} onChange={event => updateDownloadLimit(event.currentTarget.value)}>
          <option value="">沿用队列总并发数</option>
          {[1, 2, 3, 4].map(count => <option key={count} value={count}>{count} 项</option>)}
        </select>
        <span className="connection-hint">到达上限后，同站任务排队，其他网站可继续下载。</span>
      </label>}
      {network?.mode === 'proxy' && <label>此网站的代理地址
        <input type="url" required autoCapitalize="off" autoComplete="off" spellCheck={false}
          placeholder="http://127.0.0.1:7890" value={network.url}
          onChange={event => updateNetwork({ mode: 'proxy', url: event.currentTarget.value })} />
      </label>}
    </div>}
    {site && !focus && <details className="website-request-headers" key={`headers-${site}`}>
      <summary>自定义请求头</summary>
      <div className="connection-fields">
        <label>来源页地址（Referer）
          <input type="text" inputMode="url" autoComplete="off" autoCapitalize="off" spellCheck={false}
            maxLength={2048} placeholder="https://example.com/watch" value={headers?.referer ?? ''}
            onChange={event => updateHeader('referer', event.currentTarget.value)} />
        </label>
        <label>客户端标识（User-Agent）
          <input type="text" autoComplete="off" autoCapitalize="off" spellCheck={false}
            maxLength={512} placeholder="留空使用引擎默认值" value={headers?.userAgent ?? ''}
            onChange={event => updateHeader('userAgent', event.currentTarget.value)} />
        </label>
      </div>
      <p className="connection-hint">网站要求提供播放页时，填入该网页的 HTTP 或 HTTPS 地址。保存后用于此来源的 yt-dlp 请求，清空字段即可恢复默认。</p>
    </details>}
    {site && !focus && <ExtractorRetryControls key={site} label="此网站的解析重试" inheritLabel="沿用全局设置" value={retry}
      inherited={value.extractorRetry} onChange={updateRetry} />}
    {site === 'youtube.com' && !focus && <label htmlFor="youtube-metadata-language">YouTube 标题与简介语言
      <select id="youtube-metadata-language" value={value.youtubeMetadataLanguage ?? ''}
        onChange={event => {
          const language = event.currentTarget.value as YoutubeMetadataLanguage | ''
          onChange(previous => ({ ...previous, youtubeMetadataLanguage: language || undefined }))
        }}>
        <option value="">自动选择</option>
        {youtubeMetadataLanguages.map(([language, label]) => <option key={language} value={language}>{label}</option>)}
      </select>
      <span className="connection-hint">优先使用 YouTube 提供的该语种标题和简介。自定义的 youtube:lang 优先。</span>
    </label>}
    {site && !focus && <details className="website-extractor-arguments" key={site}>
      <summary>高级解析参数</summary>
      <label>自定义提取器参数
        <textarea rows={3} maxLength={8192} autoCapitalize="off" autoComplete="off" spellCheck={false}
          value={Object.hasOwn(extractorArguments, site) ? extractorArguments[site] : ''}
          placeholder={site === 'youtube.com' ? 'youtube:skip=translated_subs' : 'extractor:parameter=value'}
          onChange={event => updateExtractorArguments(event.currentTarget.value)} />
      </label>
      <p className="connection-hint">每行填写一个提取器，多个参数用分号分隔。清空后恢复默认。保存后用于此网站的新请求。</p>
    </details>}
    {!focus && <p className="connection-hint">按来源网站应用连接和登录设置，用于解析、搜索、下载计划、订阅和下载。</p>}
    {focus === 'login' && browser && <p className="connection-hint">请先在所选浏览器登录这个网站。</p>}
    {focus !== 'network' && browser && browser !== 'safari' && <label>浏览器配置名称
      <input placeholder="留空自动选择" autoComplete="off" maxLength={255} value={profile ?? ''}
        onChange={event => update({ mode: 'browser', browser, profile: event.currentTarget.value || undefined })} />
    </label>}
    {focus !== 'network' && (file || netrc) && <div className="connection-cookie-file">
      <span title={file ?? undefined}>{(file ?? netrc)?.split(/[\\/]/).pop()}</span>
      <button type="button" className="secondary-button" onClick={() => void chooseLoginFile(netrc ? 'netrc' : 'file')}>更换文件</button>
    </div>}
    {focus !== 'network' && netrc && <p className="connection-hint">适用于支持账号登录的提取器。按提取器的 machine 名称填写文件，Vimeo 使用 vimeo。设置只保存文件路径。</p>}
    {!focus && (adding ? <div className="connection-auth">
      <label>网站域名或链接
        <input value={siteInput} placeholder="example.com" autoComplete="off" onChange={event => setSiteInput(event.currentTarget.value)}
          onKeyDown={event => {
            if (event.key === 'Enter') {
              event.preventDefault()
              void selectOtherSite()
            }
          }} />
      </label>
      <div className="connection-site-actions">
        <button type="button" className="secondary-button" disabled={!siteInput.trim()} onClick={() => void selectOtherSite()}>选择网站</button>
        <button type="button" className="media-link-button" onClick={() => { setAdding(false); setError('') }}>取消</button>
      </div>
    </div> : <button type="button" className="media-link-button connection-add-site" onClick={() => setAdding(true)}>添加其他网站</button>)}
    {error && <p className="dialog-error" role="alert">{error}</p>}
  </fieldset>
}
