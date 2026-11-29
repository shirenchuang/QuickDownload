import { useEffect, useId, useRef, useState } from 'react'
import type { ReactNode } from 'react'
import { createPortal } from 'react-dom'
import { api, safeWebUrl } from './api'
import type { MediaItem } from './api'

type IconName = 'tray' | 'list' | 'history' | 'settings' | 'link' | 'arrow' |
  'batch' | 'plus' | 'folder' | 'pause' | 'play' | 'retry' | 'clock' | 'check' |
  'chevron' | 'right' | 'video' | 'audio' | 'subs' | 'pack' | 'x' | 'alert' | 'bars'
  | 'search' | 'clipboard' | 'sun' | 'more'

export function Icon({ name, tiny }: { name: IconName; tiny?: boolean }) {
  return <svg aria-hidden="true" className={tiny ? 'icon tiny' : 'icon'} viewBox="0 0 24 24">
    {name === 'search' ? <><circle cx="10.75" cy="10.75" r="5.75" /><path d="m15 15 4 4" /></> :
      name === 'clipboard' ? <><path d="M8 6H6a2 2 0 0 0-2 2v11a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2V8a2 2 0 0 0-2-2h-2" /><rect x="8" y="3" width="8" height="6" rx="2" /><path d="M8 13h8m-8 4h6" /></> :
      name === 'sun' ? <><circle cx="12" cy="12" r="4" /><path d="M12 2v2m0 16v2M2 12h2m16 0h2M5 5l1.5 1.5m11 11L19 19m0-14-1.5 1.5m-11 11L5 19" /></> :
      name === 'more' ? <path d="M5 12h.01M12 12h.01M19 12h.01" strokeWidth="3" /> :
      <use href={'#i-' + name} />}
  </svg>
}

export function ActionMenu({ label, children }: { label: string; children: ReactNode }) {
  const [open, setOpen] = useState(false)
  const root = useRef<HTMLDivElement>(null)
  const trigger = useRef<HTMLButtonElement>(null)
  const panelId = useId()

  useEffect(() => {
    if (!open) return
    function dismissOutside(event: Event) {
      if (!root.current?.contains(event.target as Node)) setOpen(false)
    }
    document.addEventListener('pointerdown', dismissOutside)
    document.addEventListener('focusin', dismissOutside)
    return () => {
      document.removeEventListener('pointerdown', dismissOutside)
      document.removeEventListener('focusin', dismissOutside)
    }
  }, [open])

  function close() {
    trigger.current?.focus()
    setOpen(false)
  }

  return <div ref={root} className="action-menu" onKeyDown={event => {
    if (!open || event.key !== 'Escape' || !event.currentTarget.contains(event.target as Node)) return
    event.preventDefault()
    close()
  }}>
    <button ref={trigger} className="secondary-button" type="button" aria-expanded={open} aria-controls={panelId}
      onClick={event => { event.currentTarget.focus(); setOpen(!open) }}><Icon name="more" />{label}</button>
    <div id={panelId} className="action-menu-panel" role="group" aria-label={label} hidden={!open} onClick={event => {
      const button = (event.target as Element).closest('button:not(:disabled)')
      if (button && event.currentTarget.contains(button)) close()
    }}>{children}</div>
  </div>
}

export function Modal({ title, onClose, children, className, closeDisabled }: {
  title: string
  onClose: () => void
  children: ReactNode
  className?: string
  closeDisabled?: boolean
}) {
  const ref = useRef<HTMLDialogElement>(null)
  const titleId = useId()
  useEffect(() => {
    const dialog = ref.current
    if (!dialog) return
    dialog.showModal()
    dialog.querySelector<HTMLElement>('[data-autofocus]')?.focus()
    return () => { dialog.close() }
  }, [])
  return createPortal(
    <dialog ref={ref} className={className} aria-labelledby={titleId}
      onCancel={event => { event.preventDefault(); if (!closeDisabled) onClose() }}>
      <div className="dialog-heading">
        <h2 id={titleId}>{title}</h2>
        <button className="icon-button" type="button" aria-label="关闭" disabled={closeDisabled} onClick={onClose}><Icon name="x" /></button>
      </div>
      {children}
    </dialog>,
    document.body,
  )
}

type SourceImageProps = {
  alt?: string
  recover?: boolean
  lazy?: boolean
  fallback: (reason: 'missing' | 'loading' | 'failed') => ReactNode
}
const bilibiliImage = /^https?:\/\/i[0-9]\.(?:hdslb|biliimg)\.com\/bfs\//i

function sourceImageUrl(address: string | null) {
  const raw = address?.trim()
  const safe = safeWebUrl(raw?.startsWith('//') ? 'https:' + raw : raw ?? null)
  return safe && bilibiliImage.test(safe) ? safe.replace(/^http:/i, 'https:') : safe
}

export function SourceImage({ address, alternatives = [], ...props }: SourceImageProps & {
  address: string | null
  alternatives?: string[]
}) {
  const urls = [...new Set([address, ...alternatives].map(sourceImageUrl).filter(url => url !== null))].slice(0, 4)
  if (!urls.length) return props.fallback('missing')
  return <SourceImageAttempts key={JSON.stringify(urls)} urls={urls} {...props} />
}

type ImageAttempt = { index: number; status: 'remote' | 'recovering' } |
  { index: number; status: 'recovered'; preview: string }

function SourceImageAttempts({ urls, alt = '', recover = false, lazy = false, fallback }: SourceImageProps & { urls: string[] }) {
  const [attempt, setAttempt] = useState<ImageAttempt>({ index: 0, status: 'remote' })
  const url = urls[attempt.index]
  useEffect(() => {
    if (attempt.status !== 'recovering') return
    let active = true
    void api.previewBilibiliCover(url).catch(() => null).then(preview => {
      if (!active) return
      setAttempt(preview ? { index: attempt.index, status: 'recovered', preview } :
        { index: attempt.index + 1, status: 'remote' })
    })
    return () => { active = false }
  }, [attempt, url])
  if (!url) return fallback('failed')
  if (attempt.status === 'recovering') return fallback('loading')
  return <img key={attempt.index} src={attempt.status === 'recovered' ? attempt.preview : url} alt={alt}
    loading={lazy ? 'lazy' : undefined} referrerPolicy="no-referrer"
    onError={() => setAttempt(current => {
      if (current !== attempt) return current
      if (attempt.status === 'remote' && recover && bilibiliImage.test(url)) return { ...attempt, status: 'recovering' }
      return { index: attempt.index + 1, status: 'remote' }
    })} />
}

export function MediaThumbnail({ item, preview = false }: { item: MediaItem; preview?: boolean }) {
  const [retry, setRetry] = useState(0)
  return <SourceImage key={retry} address={item.thumbnail} alternatives={preview ? item.thumbnailAlternatives : undefined}
    alt={preview ? '作品封面' : ''} recover={preview}
    fallback={reason => preview && reason === 'failed' ?
      <div className="media-fallback cover-load-failed">
        <span>封面暂时无法加载</span>
        <button className="media-link-button" type="button" onClick={() => setRetry(previous => previous + 1)}>重载封面</button>
      </div> : <div className="media-fallback"><Icon name="video" />
        {preview && <span>{reason === 'missing' ? '来源未提供封面' : '正在加载封面…'}</span>}
      </div>} />
}

export function Platform({ source }: { source: string }) {
  const normalized = source.toLowerCase()
  if (normalized.includes('youtube')) {
    return <span className="platform"><svg className="platform-icon" aria-hidden="true" viewBox="0 0 16 16"><rect x="1" y="3" width="14" height="10" rx="3" fill="#c74040" /><path d="m6.5 5.5 4 2.5-4 2.5z" fill="white" /></svg>YouTube</span>
  }
  if (normalized.includes('bilibili') || source.includes('哔哩哔哩')) {
    return <span className="platform"><svg className="platform-icon" aria-hidden="true" viewBox="0 0 16 16" fill="none" stroke="#1685ab" strokeWidth="1.2" strokeLinecap="round"><rect x="2" y="5" width="12" height="8" rx="2" /><path d="M6 5 4.5 2.7M10 5l1.5-2.3M5.2 8.6l1.7-.6m2.2 0 1.7.6" /></svg>哔哩哔哩</span>
  }
  return <span className="platform">{source || '媒体链接'}</span>
}

export function formatDuration(value: number) {
  const seconds = Math.max(0, Math.floor(value))
  const tail = String(seconds % 60).padStart(2, '0')
  const minutes = Math.floor(seconds / 60)
  return minutes >= 60
    ? `${Math.floor(minutes / 60)}:${String(minutes % 60).padStart(2, '0')}:${tail}`
    : `${minutes}:${tail}`
}

export function formatViewCount(value: number) {
  return value.toLocaleString('zh-CN') + ' 次播放'
}

export function formatSpeed(bytes: number) {
  if (bytes >= 1024 * 1024) return (bytes / (1024 * 1024)).toFixed(1) + ' MB/s'
  if (bytes >= 1024) return Math.round(bytes / 1024) + ' KB/s'
  return Math.round(Math.max(0, bytes)) + ' B/s'
}

export function qualityLabel(height: number | null, item?: MediaItem) {
  if (height === null) return '最高可用'
  const widths = new Set((item?.formats ?? []).flatMap(format =>
    format.height === height && format.videoCodec?.trim().toLowerCase() !== 'none' && format.width ? [format.width] : []))
  if (widths.size === 1) {
    const [width] = widths
    if (width < height) return `${width}×${height}（竖屏）`
    if (width === height) return `${width}×${height}（方形）`
  }
  if ([...widths].some(width => width <= height) ||
    (!widths.size && (item?.orientation === 'portrait' || item?.orientation === 'square'))) return `${height} 像素高`
  if (height === 2160) return '4K'
  return height + 'p'
}
