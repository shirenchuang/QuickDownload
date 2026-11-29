import type { ReactNode } from 'react'
import {
  advancedCapabilities, advancedDefaults, advancedOptionsForTarget, filenameStyles, fileTimeChoices, formatCheckModes, sponsorCategories,
  mediaFixupModes, sourceLinkFormats, taskFolderStyles, thumbnailFormats, thumbnailSelections,
} from './advanced'
import type { AdvancedOptions, AdvancedTarget, SponsorCategory } from './advanced'
import { FilenameCleanupEditor, FilenameTemplateEditor } from './FilenameTemplateEditor'
import { FormatSortEditor } from './FormatSortEditor'
import { filenameReplacementsError, previewFilename, selectedFilenameTemplate } from './filename-template'
import type { FilenamePreviewContext } from './filename-template'
import { availableMediaTagFields, maxMediaTagLength, mediaTagsError } from './media-tags'
import { subtitleEmbeddingHint } from './subtitle-formats'
import { Icon } from './ui'
import './advanced.css'

type Action = 'off' | 'mark' | 'remove'
type Props = {
  value: AdvancedOptions | undefined
  onChange: (value: AdvancedOptions) => void
  target: AdvancedTarget
  disabled?: boolean
  hasSubtitles?: boolean
  filenamePreview?: FilenamePreviewContext
  onVideoPassword?: () => void
}

function Toggle({ children, checked, disabled, onChange }: {
  children: ReactNode
  checked: boolean
  disabled?: boolean
  onChange: (checked: boolean) => void
}) {
  return <label className="checkline expert-toggle">
    <input type="checkbox" checked={checked} disabled={disabled} onChange={event => onChange(event.currentTarget.checked)} />
    <span>{children}</span>
  </label>
}

function Expression({ label, value, placeholder, disabled, onChange }: {
  label: string
  value: string | null
  placeholder: string
  disabled?: boolean
  onChange: (value: string | null) => void
}) {
  return <label className="expert-control">{label}
    <input
      type="text" value={value ?? ''} placeholder={placeholder} disabled={disabled}
      maxLength={240} spellCheck={false} autoCapitalize="off" autoComplete="off"
      onChange={event => onChange(event.currentTarget.value || null)}
    />
  </label>
}

function Choice<T extends string>({ label, defaultLabel, choices, value, onChange }: {
  label: string
  defaultLabel: string
  choices: ReadonlyArray<{ id: T; label: string }>
  value: T | null
  onChange: (value: T | null) => void
}) {
  return <label className="expert-control">{label}
    <select value={value ?? ''} onChange={event => {
      const selected = choices.find(choice => choice.id === event.currentTarget.value)
      onChange(selected?.id ?? null)
    }}>
      <option value="">{defaultLabel}</option>
      {choices.map(choice => <option key={choice.id} value={choice.id}>{choice.label}</option>)}
    </select>
  </label>
}

export function AdvancedOptionsPanel({ value: input, onChange, target, disabled, hasSubtitles = true, filenamePreview, onVideoPassword }: Props) {
  const value = { ...advancedDefaults, ...input }
  const capabilities = advancedCapabilities(value, target)
  const active = advancedOptionsForTarget(value, target)
  const coverOnly = target.kind === 'sidecars' && target.coverOnly
  const tagFields = availableMediaTagFields(target)
  const tagError = mediaTagsError(active.mediaTags)
  const embeddingHint = target.kind === 'video' && !capabilities.subtitles && (hasSubtitles || value.embedSubtitles)
    ? target.clipping || value.chapterFilter?.trim()
      ? '截取片段时，字幕可作为独立文件保存。'
      : subtitleEmbeddingHint(target.container, target.subtitleFormat)
    : null
  const enabled = Object.entries(active).filter(([key, option]) =>
    key !== 'filenameTemplate' && key !== 'linkFormats' && (Array.isArray(option) ? option.length > 0 : Boolean(option)),
  ).length
  const nameLimits = [...new Set([32, 48, 64, 96, 128, 160, value.filenameStemLimit ?? 160])].sort((a, b) => a - b)
  const filenameRules = value.filenameReplacements ?? []
  const cleanupError = filenameReplacementsError(filenameRules)
  const nameTemplate = value.filenameStyle === 'custom' || filenameRules.length ? selectedFilenameTemplate(value) : null
  const exampleName = !cleanupError && !value.asciiFilenames && nameTemplate?.parts && previewFilename(nameTemplate.parts, {
    ...(filenamePreview ?? { extension: target.kind === 'video' ? target.container : target.kind === 'audio' ? target.format : 'srt', quality: null }),
    formatSelector: active.formatSelector,
    chapterFilter: active.chapterFilter,
    stemLimit: value.filenameStemLimit,
    style: value.filenameStyle,
    replacements: filenameRules,
  })

  function set<K extends keyof AdvancedOptions>(key: K, next: AdvancedOptions[K]) {
    onChange({ ...value, [key]: next })
  }

  function setFormatSort(next: string | null) {
    onChange({ ...value, formatSort: next, formatSortForce: Boolean(next?.trim()) && value.formatSortForce === true })
  }

  function setSponsor(category: SponsorCategory, action: Action) {
    const mark = value.sponsorMark.filter(id => id !== category)
    const remove = value.sponsorRemove.filter(id => id !== category)
    if (action === 'mark') mark.push(category)
    if (action === 'remove') remove.push(category)
    onChange({ ...value, sponsorMark: mark, sponsorRemove: remove })
  }

  return <details className="expert-options">
    <summary className="expert-summary">
      <span><Icon name="settings" tiny />高级选项</span>
      <span>{enabled > 0 && <small>{enabled} 项已启用</small>}<Icon name="chevron" tiny /></span>
    </summary>
    <fieldset className="expert-body" disabled={disabled} aria-label="高级选项">
      {capabilities.media && <section className="expert-group" aria-label="格式与轨道">
        <h4>格式与轨道</h4>
        <Expression label="yt-dlp 格式选择式" value={value.formatSelector} placeholder="bv+ba/b" onChange={next => set('formatSelector', next)} />
        <p className="expert-note">填写后按表达式选轨道。可用 <code>ba[language^=en]</code> 匹配英语音轨。</p>
        <FormatSortEditor expression={value.formatSort} onChange={setFormatSort} />
        <Expression label="格式排序" value={value.formatSort} placeholder="res:1080,fps" onChange={setFormatSort} />
        {active.formatSort && <Toggle checked={active.formatSortForce === true} onChange={next => set('formatSortForce', next)}>优先使用自定义排序</Toggle>}
        <Toggle checked={active.preferFreeFormats} onChange={next => set('preferFreeFormats', next)}>优先开放格式</Toggle>
        <Choice label="格式可用性检查" defaultLabel="引擎默认" choices={formatCheckModes}
          value={active.formatCheck ?? null} onChange={next => onChange({ ...value, checkFormats: false, formatCheck: next })} />
        {(active.formatCheck === 'selected' || active.formatCheck === 'all') && <p className="expert-note">
          核对下载计划时会先试读轨道。{active.formatCheck === 'all' && '检查全部候选会增加请求和等待时间。'}
        </p>}
        <Choice label="媒体兼容性检查" defaultLabel="自动修复常见问题" choices={mediaFixupModes}
          value={active.mediaFixup ?? null} onChange={next => set('mediaFixup', next)} />
        {active.mediaFixup === 'warn' && <p className="expert-note">发现画面比例、容器或时间戳问题时，在「成品文件」中显示提示。</p>}
        {active.mediaFixup === 'force' && <p className="expert-note">任务暂存目录已有媒体文件时，也会尝试修复已知问题。</p>}
        {capabilities.video && value.formatSelector?.trim() && <>
          <Toggle checked={active.audioMultistreams} onChange={next => set('audioMultistreams', next)}>保留多条音轨</Toggle>
          <Toggle checked={active.videoMultistreams} onChange={next => set('videoMultistreams', next)}>保留多条视频轨</Toggle>
          <p className="expert-note">在选择式中用 + 指定轨道，例如 <code>bv+140+251</code>。</p>
        </>}
      </section>}

      <section className="expert-group" aria-label="命名与封面">
        <h4>命名与封面</h4>
        <Choice label="任务文件夹" defaultLabel="标题 + 任务编号" choices={taskFolderStyles}
          value={value.taskFolderStyle ?? null} onChange={next => set('taskFolderStyle', next)} />
        <Choice label="文件名" defaultLabel="标题" choices={filenameStyles} value={value.filenameStyle}
          onChange={next => onChange({ ...value, filenameStyle: next,
            filenameTemplate: next === 'custom' ? value.filenameTemplate ?? '{title}' : value.filenameTemplate })} />
        {value.filenameStyle === 'custom' && <FilenameTemplateEditor value={value.filenameTemplate}
          error={nameTemplate?.error} onChange={next => set('filenameTemplate', next)} />}
        <FilenameCleanupEditor rules={filenameRules} error={cleanupError}
          onChange={next => set('filenameReplacements', next.length ? next : undefined)} />
        {exampleName && <div className="filename-template-preview"><span>文件名预览</span><output>{exampleName}</output>
          <p className="expert-note">可在下载计划中核对实际文件名。</p>
        </div>}
        <div className="filename-policy">
          <label className="expert-control">名称主体长度
            <select value={value.filenameStemLimit ?? ''} onChange={event => {
              const limit = event.currentTarget.value
              set('filenameStemLimit', limit ? Number(limit) : null)
            }}>
              <option value="">自动</option>
              {nameLimits.map(limit => <option value={limit} key={limit}>最多 {limit} 字节</option>)}
            </select>
          </label>
          <Toggle checked={value.asciiFilenames === true} onChange={next => set('asciiFilenames', next)}>兼容文件名（ASCII）</Toggle>
        </div>
        {value.filenameStemLimit != null && <p className="expert-note">按 UTF-8 字节缩短主体，片段、轨道和字幕等后缀另计。</p>}
        {value.asciiFilenames && <p className="expert-note">引擎会替换非 ASCII 字符。请在下载计划中核对实际文件名。</p>}
        {!coverOnly && <>
          <Choice label="封面副本" defaultLabel="遵循下载选项" choices={thumbnailSelections} value={value.thumbnailSelection}
            onChange={next => onChange({ ...value, thumbnailSelection: next, thumbnailChoice: undefined, thumbnailFormat: next ? value.thumbnailFormat : null })} />
          {value.thumbnailSelection && <Choice label="封面格式" defaultLabel="原格式" choices={thumbnailFormats}
            value={value.thumbnailFormat} onChange={next => set('thumbnailFormat', next)} />}
        </>}
      </section>

      {onVideoPassword && <section className="expert-group" aria-label="来源访问">
        <h4>来源访问</h4>
        <button className="secondary-button" type="button" onClick={onVideoPassword}>管理作品密码</button>
      </section>}
      <section className="expert-group" aria-label="文件信息">
        <h4>文件信息</h4>
        <Choice label="文件修改时间" defaultLabel="保存时的时间" choices={fileTimeChoices}
          value={value.fileTime ?? null} onChange={next => set('fileTime', next)} />
        {value.fileTime === 'published' && <p className="expert-note">应用到任务文件夹和成品。来源只提供日期时使用本地中午，缺少发布日期时采用保存时间。</p>}
        {value.fileTime === 'server' && <p className="expert-note">使用下载器能读取的服务器文件时间（Last-Modified）。</p>}
        {capabilities.media && <>
          <Toggle checked={active.embedMetadata} onChange={next => set('embedMetadata', next)}>写入标题、作者等元数据</Toggle>
          {tagFields.length > 0 && <Toggle checked={active.tagByCollection === true}
            onChange={next => onChange({ ...value, tagByCollection: next, embedMetadata: next || value.embedMetadata })}>
            按合集组织标签
          </Toggle>}
          {active.tagByCollection && <p className="expert-note">用合集名称作专辑名，用原序号作曲目编号。可用下方填写的值覆盖。</p>}
          {active.embedMetadata && (tagFields.length > 0 ? <details className="expert-sponsor media-tag-editor">
            <summary>自定义媒体标签{active.mediaTags && ' · 已填写'}</summary>
            <p className="expert-note">手动填写的值会应用到本次所选条目。</p>
            {tagFields.map(({ id, label }) => <label key={id} className="expert-control">{label}
              <input type="text" value={value.mediaTags?.[id] ?? ''} placeholder={id === 'date' ? '例如 2024' :
                active.tagByCollection && id === 'album' ? '使用合集名称' : active.tagByCollection && id === 'track' ? '使用原序号' : '沿用来源'}
                inputMode={id === 'date' || id === 'track' ? 'numeric' : 'text'} maxLength={id === 'date' ? 4 : id === 'track' ? 5 : maxMediaTagLength * 2}
                onChange={event => set('mediaTags', { ...value.mediaTags, [id]: event.currentTarget.value })} />
            </label>)}
            {tagError && <p className="dialog-error" role="alert">{tagError}</p>}
          </details> : <p className="expert-note">选定具体导出格式后可自定义媒体标签。</p>)}
          {capabilities.cover && <Toggle checked={active.embedCover} onChange={next => set('embedCover', next)}>嵌入封面</Toggle>}
          {capabilities.subtitles && hasSubtitles &&
            <Toggle checked={active.embedSubtitles} onChange={next => set('embedSubtitles', next)}>嵌入字幕轨</Toggle>}
          {embeddingHint && <p className="expert-note">{embeddingHint}</p>}
          {capabilities.infoAttachment &&
            <Toggle checked={active.embedInfoJson} onChange={next => set('embedInfoJson', next)}>在 MKV 中附加信息 JSON</Toggle>}
        </>}
        {!coverOnly && <>
          <Toggle checked={active.writeInfoJson || active.writeComments || active.embedInfoJson}
            disabled={active.writeComments || active.embedInfoJson} onChange={next => set('writeInfoJson', next)}>
            另存信息 JSON
          </Toggle>
          <Toggle checked={active.writeComments} onChange={next => set('writeComments', next)}>在 JSON 中保存评论</Toggle>
          <Toggle checked={active.writeDescription} onChange={next => set('writeDescription', next)}>另存简介</Toggle>
          <Toggle checked={active.writeLink} onChange={next => set('writeLink', next)}>保存原链接快捷方式</Toggle>
          {active.writeLink && <div className="source-link-formats" role="group" aria-label="快捷方式格式">
            <p className="expert-note">默认随当前系统。可勾选一种或多种格式。</p>
            {sourceLinkFormats.map(({ id, label }) => <Toggle key={id} checked={active.linkFormats?.includes(id) ?? false}
              onChange={checked => set('linkFormats', sourceLinkFormats.map(format => format.id).filter(format =>
                format === id ? checked : active.linkFormats?.includes(format)))}>{label}</Toggle>)}
          </div>}
        </>}
      </section>

      {capabilities.media && <section className="expert-group" aria-label="章节与片段">
        <h4>章节与片段</h4>
        {capabilities.video && !capabilities.clipping && <Expression label="按标题下载章节" value={value.chapterFilter}
          placeholder="引言|实战" onChange={next => set('chapterFilter', next)} />}
        {capabilities.video && capabilities.editingChapters && <Expression label="按标题移除章节" value={value.removeChapters}
          placeholder="^片头$" onChange={next => set('removeChapters', next)} />}
        <Toggle checked={active.embedChapters || active.sponsorMark.length > 0}
          disabled={active.sponsorMark.length > 0} onChange={next => set('embedChapters', next)}>
          嵌入章节标记
        </Toggle>
        {capabilities.editingChapters &&
          <Toggle checked={active.splitChapters} onChange={next => set('splitChapters', next)}>拆分为章节文件</Toggle>}
        <details className="expert-sponsor">
          <summary>SponsorBlock</summary>
          <p className="expert-note">在有社区数据的视频中标记或移除片段。</p>
          {sponsorCategories.map(category => {
            const action = active.sponsorMark.includes(category.id) ? 'mark' : active.sponsorRemove.includes(category.id) ? 'remove' : 'off'
            return <label className="expert-sponsor-row" key={category.id}>
              {category.label}
              <select value={action} onChange={event => setSponsor(category.id, event.currentTarget.value as Action)}>
                <option value="off">关闭</option>
                <option value="mark">标记</option>
                {category.removable && capabilities.editingChapters && <option value="remove">移除</option>}
              </select>
            </label>
          })}
        </details>
      </section>}

      {capabilities.media && !capabilities.clipping && <section className="expert-group" aria-label="直播">
        <h4>直播</h4>
        <Toggle checked={active.liveFromStart} onChange={next => set('liveFromStart', next)}>尝试从直播开头录制</Toggle>
        <Toggle checked={active.waitForVideo !== null} onChange={next => set('waitForVideo', next ? 30 : null)}>等待计划直播开播</Toggle>
        {active.waitForVideo !== null && <label className="expert-control expert-interval">
          每隔多少秒检查
          <input type="number" min={5} max={3600} step={1} value={active.waitForVideo || ''}
            onChange={event => set('waitForVideo', event.currentTarget.valueAsNumber || 0)} />
        </label>}
      </section>}
    </fieldset>
  </details>
}
