import { safeWebUrl, type LinkFailure } from './api'
import type { WebsiteSetting } from './connection'
import { isWeChatPlaybackUrl, weChatShareUrl } from './link-analysis'
import { RetryTime, useRetryClock } from './RetryTime'
import { Icon } from './ui'
import type { ComponentProps } from 'react'

type Props = {
  failures: LinkFailure[]
  urls: string[]
  disabled: boolean
  retrying: readonly number[]
  onRetry: (failures: LinkFailure[]) => void
  onSchedule: (failures: LinkFailure[]) => void
  onCancelScheduled: (position: number) => void
  onOpen: (url: string) => void
  onSettings: (url: string, failure: LinkFailure, field: WebsiteSetting['kind']) => void
  onExtension: (url: string) => void
  onWeChat: (url: string, failure: LinkFailure) => void
  onCheckSite: (url: string, failure: LinkFailure) => void
  onVideoPassword: (url: string, failure: LinkFailure) => void
}

type RecoveryAction = {
  key: 'retry' | 'open' | 'extension' | 'wechat' | 'support' | 'login' | 'network' | 'password'
  label: string
  icon?: ComponentProps<typeof Icon>['name']
  run: () => void
  disabled?: boolean
}

export function AnalysisFailures({ failures, urls, disabled, retrying, onRetry, onSchedule, onCancelScheduled, onOpen, onSettings, onExtension, onWeChat, onCheckSite, onVideoPassword }: Props) {
  const now = useRetryClock(failures.map(failure => failure.rateLimitedUntil))
  if (!failures.length) return null
  const unscheduled = failures.filter(failure => failure.scheduledRetryAt === undefined)
  const ready = unscheduled.filter(failure => (failure.rateLimitedUntil ?? 0) <= now)
  const waiting = unscheduled.filter(failure => (failure.rateLimitedUntil ?? 0) > now)

  return <section className="analysis-failures" aria-label="未解析的链接" aria-busy={retrying.length > 0}>
    {failures.length > 1 && <div className="analysis-failure-head">
      <strong>{failures.length} 条链接未解析</strong>
      {ready.length > 0 && <button type="button" className="batch-link" disabled={disabled} onClick={() => onRetry(ready)}>
        <Icon name="retry" />{ready.length > 0 && ready.length < failures.length ? '重试可用链接' : '重试未解析链接'}
      </button>}
      {waiting.length > 1 && <button type="button" className="batch-link" disabled={disabled} onClick={() => onSchedule(waiting)}>
        <Icon name="clock" />安排 {waiting.length} 条限流链接重试
      </button>}
    </div>}
    <ul className="analysis-failure-list">
      {failures.map(failure => {
        const resolved = safeWebUrl(failure.resolvedUrl ?? null)
        const url = resolved ?? safeWebUrl(urls[failure.position - 1] ?? null)
        const source = url ? new URL(url) : null
        const pending = retrying.includes(failure.position)
        const until = failure.rateLimitedUntil
        const cooling = until !== undefined && until > now
        const scheduled = failure.scheduledRetryAt !== undefined
        const douyinVideo = Boolean(resolved && source?.hostname === 'www.douyin.com' && source.pathname.startsWith('/video/'))
        const creator = source && creatorWorksPage(source)
        const wechatShare = source && weChatShareUrl(source)
        const wechatPlayback = source && isWeChatPlaybackUrl(source)
        const wechat = wechatShare || wechatPlayback
        const actions: RecoveryAction[] = [{
          key: 'retry',
          label: pending ? '正在重试…' : scheduled ? '取消自动重试' : cooling ? '到时自动重试' : '重试此链接',
          icon: pending || scheduled || cooling ? 'clock' : 'retry',
          run: () => {
            if (scheduled) onCancelScheduled(failure.position)
            else if (cooling) onSchedule([failure])
            else onRetry([failure])
          },
          disabled: pending || !url || (disabled && !scheduled),
        }]
        if (url) {
          actions.push({
            key: 'open', icon: 'link', run: () => onOpen(creator?.url ?? url),
            label: creator?.label ?? (douyinVideo ? '打开抖音视频详情' : wechatPlayback ? '打开视频号播放页' :
              wechatShare ? '打开视频号分享页' : '在浏览器打开链接'),
          })
          if (wechatShare) actions.push({
            key: 'wechat', icon: 'settings', label: '设置视频号解析', run: () => onWeChat(url, failure), disabled,
          })
          if (!creator && !wechat && /没有识别到|unsupported url/i.test(failure.message)) actions.push({
            key: 'support', icon: 'search', label: '查看网站支持', run: () => onCheckSite(url, failure), disabled,
          })
          if (failure.passwordRequired) actions.push({
            key: 'password', label: '输入作品密码', run: () => onVideoPassword(url, failure), disabled: disabled || cooling,
          })
        }
        if (creator) actions.push({ key: 'extension', icon: 'settings', label: '浏览器扩展设置', run: () => onExtension(creator.url) })
        if (url && (failure.loginSettings || failure.networkSettings)) {
          const field = failure.loginSettings ? 'login' : 'network'
          actions.push({ key: field, icon: 'settings', disabled,
            label: field === 'login' ? '设置网站登录状态' : '设置此网站的连接方式',
            run: () => onSettings(url, failure, field),
          })
        }
        const next = scheduled ? undefined : until !== undefined ? 'retry' :
          failure.passwordRequired ? 'password' : wechatShare ? 'wechat' : failure.loginSettings ? 'login' :
            failure.networkSettings ? 'network' : creator ? 'open' : actions.some(action => action.key === 'support') ? 'support' : 'retry'
        const primaryIndex = actions.findIndex(action => action.key === next && !action.disabled)
        if (primaryIndex > 0) actions.unshift(...actions.splice(primaryIndex, 1))
        return <li key={failure.position}>
          <div className="analysis-failure-source">
            <strong>{urls.length > 1 ? `第 ${failure.position} 条链接` : '链接暂未解析'}</strong>
            {scheduled && <strong className="analysis-failure-status">已安排重试</strong>}
            {!scheduled && until !== undefined && <strong className="analysis-failure-status">{cooling ? '网站限流' : '可以重试'}</strong>}
            {douyinVideo && <strong className="analysis-failure-status">已识别抖音精选视频</strong>}
            {wechat && <strong className="analysis-failure-status">微信视频号</strong>}
            {source && <span title={source.host + source.pathname}>{source.host}{source.pathname === '/' ? '' : source.pathname}</span>}
          </div>
          <p>{failure.message}</p>
          {creator && <p>在浏览器打开「{creator.tab}」，用 QuickDownload 扩展的「博主作品」勾选视频。翻页或滚动后，可再次打开扩展继续收集。</p>}
          {cooling && <p className="analysis-retry-time"><RetryTime until={until} /></p>}
          <div className="analysis-actions">
            {actions.map(action => <button key={action.key} type="button" className="batch-link"
              data-next={action.key === next && !action.disabled} disabled={action.disabled} onClick={action.run}>
              {action.icon && <Icon name={action.icon} />}{action.label}
            </button>)}
          </div>
        </li>
      })}
    </ul>
  </section>
}

function creatorWorksPage(url: URL) {
  if (url.port) return null
  const bilibili = url.hostname === 'space.bilibili.com' && url.pathname.match(/^\/(\d+)(?:\/(?:upload\/)?video)?\/?$/)
  if (bilibili) {
    const posts = new URL(url)
    if (/^\/\d+\/?$/.test(posts.pathname)) posts.pathname = `/${bilibili[1]}/video`
    return { tab: '投稿', label: '在浏览器打开 B 站投稿', url: posts.href }
  }
  if (['douyin.com', 'www.douyin.com'].includes(url.hostname) && /^\/user\/[\w-]+\/?$/.test(url.pathname) &&
    !url.searchParams.has('modal_id') && !url.searchParams.has('aweme_id')) {
    return { tab: '作品', label: '在浏览器打开主页', url: url.href }
  }
  return null
}
