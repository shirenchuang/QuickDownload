import { useId } from 'react'
import type { DownloadTransfer } from './connection'
import { Aria2Install } from './Aria2Install'
import type { Aria2InstallState } from './Aria2Install'
import { isHlsDownloader, isTransferNumber, isValidDownloadDelay, isValidDownloadTransfer, isValidExtractorRetry,
  isValidRetryDelay, transferLimits, transferPacingError } from './connection'
import { ExtractorRetryControls, RetryDelayControls } from './RetryDelayControls'
import { Icon } from './ui'
import './transfer-options.css'

type Props = {
  value?: DownloadTransfer
  onChange: (value: DownloadTransfer) => void
  disabled: boolean
  canKeepFragments: boolean
  canAccelerateHttp: boolean
  aria2Available?: boolean
  aria2InstallState?: Aria2InstallState
}

const countFields = [
  { key: 'retries', label: 'HTTP 重试次数', min: 0, max: transferLimits.retries, placeholder: '使用全局设置' },
  { key: 'fragmentRetries', label: '分片重试次数', min: 0, max: transferLimits.retries, placeholder: '使用全局设置' },
  { key: 'fileAccessRetries', label: '文件访问重试次数', min: 0, max: transferLimits.retries, placeholder: '引擎默认' },
  { key: 'fragmentConcurrency', label: '分片并发数', min: 1, max: transferLimits.fragmentConcurrency, placeholder: '使用全局设置' },
  { key: 'socketTimeoutSeconds', label: '请求超时（秒）', min: 1, max: transferLimits.socketTimeout, placeholder: '默认 15 秒' },
] as const

const pacingDelayFields = [
  { key: 'extractorRequestDelaySeconds', label: '解析请求间隔（秒）', min: 0, max: transferLimits.downloadDelay },
  { key: 'subtitleDelaySeconds', label: '字幕下载前等待（秒）', min: 0, max: transferLimits.downloadDelay },
] as const

export function TransferOptions({ value = {}, onChange, disabled, canKeepFragments, canAccelerateHttp, aria2Available, aria2InstallState }: Props) {
  const hlsHelpId = useId()
  const chunkHelpId = useId()
  const fragmentHelpId = useId()
  const parallelHelpId = useId()
  const speed = value.speedLimit
  const customSpeed = typeof speed === 'object' ? speed.kibPerSecond : undefined
  const mode = speed === 'unlimited' ? 'unlimited' : customSpeed === undefined ? 'inherit' : 'limited'
  const retryDelays = [value.httpRetryDelay, value.fragmentRetryDelay, value.fileAccessRetryDelay]
  const count = [speed, value.fragmentPolicy, value.hlsDownloader, value.downloadDelay, value.throttledRateKib, value.httpChunkSizeKib, value.httpConnections,
    value.extractorRetry, value.keepFragments || undefined, ...retryDelays, ...countFields.map(({ key }) => value[key]), ...pacingDelayFields.map(({ key }) => value[key])]
    .filter(setting => setting !== undefined).length
  const pacingError = transferPacingError(value)
  const invalidChunk = value.httpChunkSizeKib !== undefined && !isTransferNumber(value.httpChunkSizeKib, 1, transferLimits.httpChunkKib)
  const error = pacingError || (invalidChunk ? 'HTTP 分块大小须为 1–1048576 KiB 的整数。' :
    isValidDownloadTransfer(value) ? '' : !isValidExtractorRetry(value.extractorRetry) ?
      '请检查解析重试次数和间隔。重试次数须为 0–20 的整数。' : !retryDelays.every(isValidRetryDelay) ?
      '等待须为 0–120 秒的整数。起始值不能超过上限，递增步长和指数退避的初始值至少为 1 秒。' :
    value.socketTimeoutSeconds !== undefined && !isTransferNumber(value.socketTimeoutSeconds, 1, transferLimits.socketTimeout) ?
      '请求超时须为 1–300 秒的整数。' :
      '限速须为 1–1048576 KiB/s，重试次数为 0–20，分片并发为 1–16，请填写整数。')
  const downloadDelay = value.downloadDelay
  const parallelAllowed = canAccelerateHttp && value.httpChunkSizeKib === undefined && value.throttledRateKib === undefined &&
    (value.httpRetryDelay === undefined || value.httpRetryDelay.mode === 'fixed')
  const needsAria2 = parallelAllowed && value.httpConnections !== undefined && aria2Available === false

  return <details className="transfer-options">
    <summary>
      <span>下载网络</span>
      <span className="transfer-options-value">{count ? `${count} 项自定义` : '使用默认设置'}<Icon name="chevron" tiny /></span>
    </summary>
    <fieldset disabled={disabled}>
      <div className="transfer-options-fields">
        <label>下载限速
          <select value={mode} onChange={event => {
            const choice = event.currentTarget.value
            onChange({ ...value, speedLimit: choice === 'limited' ? { kibPerSecond: 1024 } :
              choice === 'unlimited' ? 'unlimited' : undefined })
          }}>
            <option value="inherit">使用全局设置</option>
            <option value="unlimited">不限速</option>
            <option value="limited">自定义限速</option>
          </select>
        </label>
        {customSpeed !== undefined && <label>限速值（KiB/s）
          <input type="number" value={customSpeed || ''} min={1} max={transferLimits.speedKib} step={1}
            aria-invalid={!isTransferNumber(customSpeed, 1, transferLimits.speedKib)}
            onChange={event => onChange({ ...value, speedLimit: { kibPerSecond: event.currentTarget.valueAsNumber || 0 } })} />
        </label>}
        {countFields.map(({ key, label, min, max, placeholder }) => (
          <label key={key}>{label}
            <input type="number" value={value[key] ?? ''} min={min} max={max} step={1}
              placeholder={placeholder}
              aria-invalid={value[key] !== undefined && !isTransferNumber(value[key], min, max)}
              onChange={event => onChange({ ...value, [key]:
                event.currentTarget.value === '' ? undefined : event.currentTarget.valueAsNumber })} />
          </label>
        ))}
        <label>遇到缺失分片
          <select value={value.fragmentPolicy ?? ''} onChange={event => {
            const policy = event.currentTarget.value
            onChange({ ...value, fragmentPolicy: policy === 'skip' || policy === 'abort' ? policy : undefined })
          }}>
            <option value="">引擎默认</option>
            <option value="skip">跳过后继续</option>
            <option value="abort">中止下载</option>
          </select>
        </label>
      </div>
      <div className="transfer-options-fields transfer-retry-settings">
        <label>HLS 点播下载器
          <select value={value.hlsDownloader ?? ''} aria-describedby={hlsHelpId} onChange={event => {
            const selected = event.currentTarget.value
            onChange({ ...value, hlsDownloader: isHlsDownloader(selected) ? selected : undefined })
          }}>
            <option value="">自动</option>
            <option value="native">yt-dlp 原生</option>
            <option value="ffmpeg">FFmpeg</option>
          </select>
        </label>
        <p className="transfer-scope-help" id={hlsHelpId}>仅作用于 HLS 点播。分片设置主要用于原生下载器，直播录制和在线截取使用 FFmpeg。</p>
      </div>
      <div className="transfer-retry-settings">
        <label className="checkline">
          <input type="checkbox" checked={value.keepFragments === true}
            disabled={!canKeepFragments && !value.keepFragments} aria-describedby={fragmentHelpId}
            onChange={event => onChange({ ...value, keepFragments: event.currentTarget.checked || undefined })} />
          保留原始分片
        </label>
        <p id={fragmentHelpId}>{canKeepFragments
          ? '将原生下载器实际收到的分片另存为 ZIP。分片来自后处理前的音视频，会额外占用保存空间。'
          : '适用于用原生下载器保存的点播音视频。在线截取、按章节截取和录制直播时无需此选项。'}</p>
      </div>
      <div className="transfer-options-fields transfer-retry-settings">
        <RetryDelayControls scope="HTTP " value={value.httpRetryDelay}
          onChange={httpRetryDelay => onChange({ ...value, httpRetryDelay })} />
        <RetryDelayControls scope="分片" value={value.fragmentRetryDelay}
          onChange={fragmentRetryDelay => onChange({ ...value, fragmentRetryDelay })} />
        <RetryDelayControls scope="文件访问" value={value.fileAccessRetryDelay}
          onChange={fileAccessRetryDelay => onChange({ ...value, fileAccessRetryDelay })} />
        <p className="transfer-scope-help">文件访问重试适用于 yt-dlp 读写下载临时文件遇到的短暂失败。</p>
      </div>
      <div className="transfer-options-fields transfer-retry-settings transfer-extractor-retries">
        <ExtractorRetryControls label="本任务的解析重试" inheritLabel="沿用站点或全局设置" value={value.extractorRetry}
          onChange={extractorRetry => onChange({ ...value, extractorRetry })} />
        <p>用于核对下载计划和实际下载时的 yt-dlp 解析，可随预设保存。</p>
      </div>
      <div className="transfer-options-fields transfer-retry-settings">
        <label>HTTP 直链下载
          <select value={value.httpConnections ?? ''} aria-label="HTTP 直链下载" aria-describedby={parallelHelpId}
            disabled={!parallelAllowed && value.httpConnections === undefined}
            onChange={event => onChange({ ...value, httpConnections: Number(event.currentTarget.value) || undefined })}>
            <option value="">原生下载器（默认）</option>
            {[2, 3, 4, 5, 6, 7, 8].map(count => <option key={count} value={count}
              disabled={!parallelAllowed && count !== value.httpConnections}>{count} 条连接</option>)}
          </select>
        </label>
        <p id={parallelHelpId} className="transfer-scope-help">{!parallelAllowed
          ? '当前下载范围或进阶网络设置使用原生下载方式。'
          : needsAria2 && !aria2InstallState
            ? '可在「设置 → 下载工具」选择本机的 aria2c。'
            : '服务器支持 Range 时，可用多条连接读取同一个文件。'}</p>
      </div>
      {needsAria2 && aria2InstallState && <Aria2Install state={aria2InstallState} disabled={disabled} />}
      <div className="transfer-options-fields transfer-retry-settings">
        <label>HTTP 分块大小（KiB）
          <input type="number" value={value.httpChunkSizeKib ?? ''} min={1} max={transferLimits.httpChunkKib}
            step={1} placeholder="默认关闭" aria-invalid={invalidChunk} aria-describedby={chunkHelpId}
            onChange={event => onChange({ ...value, httpChunkSizeKib:
              event.currentTarget.value === '' ? undefined : event.currentTarget.valueAsNumber })} />
        </label>
        <p id={chunkHelpId} className="transfer-scope-help">支持 Range 的原生 HTTP 直链可分块请求。填 4096 表示每块约 4 MiB。</p>
      </div>
      <div className="transfer-options-fields transfer-retry-settings">
        {pacingDelayFields.map(({ key, label, min, max }) => <label key={key}>{label}
          <input type="number" value={value[key] ?? ''} min={min} max={max} step={1} placeholder="引擎默认"
            aria-invalid={value[key] !== undefined && !isTransferNumber(value[key], min, max)}
            onChange={event => onChange({ ...value, [key]:
              event.currentTarget.value === '' ? undefined : event.currentTarget.valueAsNumber })} />
        </label>)}
        <label>媒体下载前最短等待（秒）
          <input type="number" value={downloadDelay?.minSeconds ?? ''} min={0} max={transferLimits.downloadDelay}
            step={1} placeholder="引擎默认"
            aria-invalid={downloadDelay !== undefined && !isTransferNumber(downloadDelay.minSeconds, 0, transferLimits.downloadDelay)}
            onChange={event => onChange({ ...value, downloadDelay: event.currentTarget.value === '' ? undefined : {
              ...downloadDelay, minSeconds: event.currentTarget.valueAsNumber,
            } })} />
        </label>
        {downloadDelay && <label>媒体下载前最长等待（秒）
          <input type="number" value={downloadDelay.maxSeconds ?? ''} min={downloadDelay.minSeconds}
            max={transferLimits.downloadDelay} step={1} placeholder="留空使用固定等待"
            aria-invalid={!isValidDownloadDelay(downloadDelay)}
            onChange={event => onChange({ ...value, downloadDelay: { ...downloadDelay,
              maxSeconds: event.currentTarget.value === '' ? undefined : event.currentTarget.valueAsNumber,
            } })} />
        </label>}
        <label>低速恢复阈值（KiB/s）
          <input type="number" value={value.throttledRateKib ?? ''} min={1} max={transferLimits.speedKib}
            step={1} placeholder="默认关闭"
            aria-invalid={value.throttledRateKib !== undefined &&
              (!isTransferNumber(value.throttledRateKib, 1, transferLimits.speedKib) ||
                (customSpeed !== undefined && value.throttledRateKib >= customSpeed))}
            onChange={event => onChange({ ...value, throttledRateKib:
              event.currentTarget.value === '' ? undefined : event.currentTarget.valueAsNumber })} />
        </label>
      </div>
      {error && <p className="transfer-options-error" role="alert">{error}</p>}
      {retryDelays.some(delay => delay?.mode === 'exponential') &&
        <p>指数退避每次翻倍，到达等待上限后保持不变。</p>}
      {value.fragmentPolicy === 'skip' && <p>跳过后，成品可能缺少部分内容。</p>}
      <p>重试填 0 可关闭。原生分片策略也适用于 DASH 和 ISM。</p>
      <p>解析间隔从第二次解析请求开始。等待在每次远程字幕或媒体下载前生效，队列任务仍可并行。</p>
      {value.throttledRateKib !== undefined && <p>yt-dlp 原生 HTTP(S) 下载持续低于阈值约 3 秒时会重新解析地址。阈值过高可能反复触发。FFmpeg 传输跳过此检测。</p>}
    </fieldset>
  </details>
}
