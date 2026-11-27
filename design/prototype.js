'use strict';

const $ = selector => document.querySelector(selector);
const icon = (name, extra = '') => `<svg aria-hidden="true" class="icon ${extra}"><use href="#i-${name}"/></svg>`;
const escapeHtml = value => String(value).replace(/[&<>"']/g, character => ({
  '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;', "'": '&#39;',
})[character]);

const sample = {
  title: '多洛米蒂徒步｜沿着山脊走一天',
  source: 'YouTube', author: '山野放映室', duration: '18:42', image: 'dolomites',
};

const tasks = [
  { id: 1, title: '从零搭建我的桌面创作工作区', image: 'desk', source: '哔哩哔哩', spec: '1080p · MP4', status: 'downloading', progress: 64, size: 148, speed: 8.4 },
  { id: 2, title: '周末海岸线｜航拍素材', image: 'coast', source: 'YouTube', spec: '4K · MP4', status: 'merging', progress: 100, size: 284, speed: 0 },
  { id: 3, title: '东京深夜｜15 分钟街拍', image: 'tokyo', source: 'YouTube', spec: '1080p · MP4', status: 'waiting', progress: 0, size: 118, speed: 0 },
  { id: 4, title: '咖啡馆环境声｜录音素材', image: 'cafe', source: '哔哩哔哩', spec: 'MP3 · 192 kbps', status: 'failed', progress: 0, size: 22, speed: 0 },
  { id: 5, title: '周末海岸线｜预告片', image: 'coast', source: 'YouTube', spec: '720p · MP4', status: 'done', progress: 100, size: 34, speed: 0, destination: '下载 / QuickDownload', extension: 'mp4' },
];

const modes = {
  video: ['视频', 'video'],
  audio: ['音频', 'audio'],
  subs: ['字幕', 'subs'],
  pack: ['素材包', 'pack'],
};

const statusInfo = {
  downloading: ['下载中', 'green', null],
  merging: ['合并中', 'green', 'bars'],
  waiting: ['等待中', 'neutral', 'clock'],
  paused: ['已暂停', 'neutral', 'pause'],
  failed: ['下载失败', 'amber', 'alert'],
  done: ['已完成', 'green', 'check'],
};

const isActive = task => ['downloading', 'merging'].includes(task.status);
const visibleStatus = task => queuePaused && task.status === 'downloading' ? 'paused' : task.status;
const filters = {
  all: ['全部', task => task.status !== 'done'],
  active: ['进行中', task => ['downloading', 'merging'].includes(visibleStatus(task))],
  waiting: ['等待中', task => ['waiting', 'paused'].includes(visibleStatus(task))],
  attention: ['需处理', task => task.status === 'failed'],
};

let nextId = 6;
let prepared = [sample];
let selected = new Set([0]);
let mode = 'video';
let filter = 'all';
let queuePaused = false;
let schedulerStarted = false;
let destination = '下载 / QuickDownload';
let concurrency = 2;
let toastTimer;

const options = {
  quality: '1080p', container: 'MP4', audioFormat: 'MP3', bitrate: '192 kbps',
  language: '简体中文', subtitleFormat: 'SRT', subtitles: false, cover: true,
  packVideo: true, packSubtitles: true, packCover: true, packDescription: true,
  start: '', end: '', clipOpen: false,
};

function platform(source) {
  let mark = '';
  if (source === 'YouTube') {
    mark = '<svg class="platform-icon" aria-hidden="true" viewBox="0 0 16 16"><rect x="1" y="3" width="14" height="10" rx="3" fill="#c74040"/><path d="m6.5 5.5 4 2.5-4 2.5z" fill="white"/></svg>';
  } else if (source === '哔哩哔哩') {
    mark = '<svg class="platform-icon" aria-hidden="true" viewBox="0 0 16 16" fill="none" stroke="#1685ab" stroke-width="1.2" stroke-linecap="round"><rect x="2" y="5" width="12" height="8" rx="2"/><path d="M6 5 4.5 2.7M10 5l1.5-2.3M5.2 8.6l1.7-.6m2.2 0 1.7.6"/></svg>';
  }
  return `<span class="platform">${mark}${escapeHtml(source)}</span>`;
}

function taskAction(task, label, glyph, action) {
  return `<button type="button" class="icon-button" aria-label="${label} ${escapeHtml(task.title)}" title="${label}" data-action="${action}" data-id="${task.id}">${icon(glyph)}</button>`;
}

function taskCard(task) {
  const status = visibleStatus(task);
  const [defaultLabel, color, glyph] = statusInfo[status];
  const label = status === 'merging' ? (task.processingLabel || defaultLabel) : defaultLabel;
  let action = '';

  if (status === 'downloading') action = taskAction(task, '暂停', 'pause', 'pause');
  if (task.status === 'paused') action = taskAction(task, '继续', 'play', 'resume');
  if (task.status === 'waiting') action = taskAction(task, '移出队列', 'x', 'remove');
  if (task.status === 'failed') action = taskAction(task, '查看错误', 'retry', 'detail');
  if (task.status === 'done') action = taskAction(task, '查看文件', 'folder', 'detail');

  let progress = '';
  if (status === 'downloading') {
    const completed = Math.floor(task.progress * task.size / 100);
    const remaining = Math.max(1, Math.ceil((task.size - completed) / task.speed));
    progress = `<div class="progress-group"><div class="rail" role="progressbar" aria-label="下载进度" aria-valuenow="${task.progress}"><span style="width: ${task.progress}%"></span></div><span class="progress-data">${task.progress}%　${task.speed.toFixed(1)} MB/s　剩 ${remaining}s</span></div>`;
  }

  return `<article class="task-card ${progress ? 'transferring' : ''}" data-status="${status}">
    <img class="task-picture" src="assets/${task.image}.webp" alt="">
    <div class="task-main"><h2 class="task-title" title="${escapeHtml(task.title)}">${escapeHtml(task.title)}</h2><div class="task-meta">${platform(task.source)}<span aria-hidden="true">·</span><span class="outspec">${escapeHtml(task.spec)}</span></div></div>
    <div class="task-actions"><span class="task-badge" data-color="${color}">${glyph ? icon(glyph) : ''}${label}</span>${action}</div>
    ${progress}
  </article>`;
}

function renderQueue() {
  const focused = document.activeElement;
  const focusKey = focused?.dataset.id && `[data-id="${focused.dataset.id}"][data-action="${focused.dataset.action}"]`;
  const filterKey = focused?.dataset.filter;
  $('#filters').innerHTML = Object.entries(filters).map(([key, [label, matches]]) => (
    `<button class="filter" type="button" data-filter="${key}" aria-pressed="${filter === key}">${label} <span class="count">${tasks.filter(matches).length}</span></button>`
  )).join('');

  const visible = tasks.filter(filters[filter][1]);
  $('#task-list').innerHTML = visible.length ? visible.map(taskCard).join('') : '<p class="empty-list">这个筛选下没有任务</p>';
  const history = tasks.filter(task => task.status === 'done').reverse();
  $('#history-list').innerHTML = history.length ? history.map(taskCard).join('') : '<p class="empty-list">已完成的任务会显示在这里</p>';

  const all = $('#pause-all');
  all.disabled = !queuePaused && !tasks.some(task => ['downloading', 'waiting'].includes(task.status));
  all.innerHTML = queuePaused ? `${icon('play')}继续队列` : `${icon('pause')}暂停队列`;
  const speed = queuePaused ? 0 : tasks.filter(task => task.status === 'downloading').reduce((total, task) => total + task.speed, 0);
  $('#status-activity').innerHTML = `${icon('bars')} 总下载速度 <strong>${speed.toFixed(1)} MB/s</strong>`;

  if (focusKey) $(focusKey)?.focus({ preventScroll: true });
  if (filterKey) $(`[data-filter="${filterKey}"]`)?.focus({ preventScroll: true });
}

function selectField(label, key, values) {
  return `<label>${label}<select data-option="${key}">${values.map(value => (
    `<option ${options[key] === value ? 'selected' : ''}>${escapeHtml(value)}</option>`
  )).join('')}</select>${icon('chevron', 'tiny')}</label>`;
}

function checkbox(label, key) {
  return `<label class="checkline"><input type="checkbox" data-option="${key}" ${options[key] ? 'checked' : ''}>${label}</label>`;
}

function videoFields() {
  return selectField('画质', 'quality', ['4K', '1440p', '1080p', '720p', '480p']) +
    selectField('格式', 'container', ['MP4', 'MKV', 'WebM']);
}

function optionFields() {
  if (mode === 'audio') {
    const bitrate = ['FLAC', 'WAV'].includes(options.audioFormat) ? '' : selectField('音质', 'bitrate', ['192 kbps', '128 kbps', '320 kbps']);
    return `<div class="fields">${selectField('格式', 'audioFormat', ['MP3', 'M4A', 'Opus', 'FLAC', 'WAV'])}${bitrate}</div>`;
  }
  if (mode === 'subs') {
    return `<div class="fields">${selectField('字幕语言', 'language', ['简体中文', 'English', '原始语言'])}${selectField('格式', 'subtitleFormat', ['SRT', 'VTT', 'TXT'])}</div>`;
  }
  if (mode === 'pack') {
    return `<div class="options-list">
      ${checkbox('视频', 'packVideo')}${checkbox('字幕', 'packSubtitles')}${checkbox('封面', 'packCover')}${checkbox('简介', 'packDescription')}
    </div>${options.packVideo ? `<div class="fields">${videoFields()}</div>` : ''}`;
  }
  return `<div class="fields">${videoFields()}</div>
    <div class="options-list">${checkbox('同时保存字幕', 'subtitles')}${checkbox('同时保存封面', 'cover')}</div>
    <details class="advanced" ${options.clipOpen ? 'open' : ''}><summary>截取片段</summary><div class="fields">
      <label>开始时间<input data-option="start" placeholder="00:00" value="${escapeHtml(options.start)}"></label>
      <label>结束时间<input data-option="end" placeholder="02:30" value="${escapeHtml(options.end)}"></label>
    </div></details>`;
}

function estimateSize() {
  const size = { '4K': 510, '1440p': 281, '1080p': 148, '720p': 84, '480p': 46 };
  if (mode === 'subs') return 0.2;
  if (mode === 'audio') {
    if (['FLAC', 'WAV'].includes(options.audioFormat)) return options.audioFormat === 'WAV' ? 190 : 101;
    return { '192 kbps': 26, '128 kbps': 17, '320 kbps': 43 }[options.bitrate];
  }
  if (mode === 'pack') return (options.packVideo ? size[options.quality] : 0) + 1;
  return size[options.quality];
}

function renderFooter() {
  const count = selected.size;
  const packIsEmpty = mode === 'pack' && !['packVideo', 'packSubtitles', 'packCover', 'packDescription'].some(key => options[key]);
  const estimate = count * estimateSize();
  let sizeLabel = count ? `约 ${estimate >= 1 ? estimate.toFixed(0) + ' MB' : Math.round(estimate * 1000) + ' KB'}` : '—';
  if (packIsEmpty || (mode === 'video' && options.clipOpen && (options.start || options.end))) sizeLabel = '—';
  $('#estimated-size').textContent = sizeLabel;
  $('#enqueue-label').textContent = count > 1 ? `加入队列 · ${count} 项` : '加入队列';
  $('#enqueue').disabled = !count || packIsEmpty;
}

function renderInspector() {
  if (!prepared.length) {
    $('#inspector-content').innerHTML = `<div class="inspector-empty">${icon('link')}<p>解析链接后，在这里选择下载内容。</p></div>`;
    renderFooter();
    return;
  }

  let preview;
  if (prepared.length > 1) {
    const items = prepared.map((item, index) => `<label class="checkline"><input type="checkbox" data-entry="${index}" ${selected.has(index) ? 'checked' : ''}><span>${escapeHtml(item.title)}</span></label>`).join('');
    preview = `<div class="batch-preview">
      <div class="section-title"><h2 class="preview-title">${prepared.length} 个待选条目</h2><button class="secondary-button" type="button" id="toggle-all-entries">${selected.size === prepared.length ? '取消全选' : '全选'}</button></div>
      <div class="batch-items">${items}</div>
    </div>`;
  } else {
    const item = prepared[0];
    preview = `<div class="media-cover"><img src="assets/${item.image}.webp" alt="">${item.duration ? `<span class="duration">${item.duration}</span>` : ''}</div>
      <h2 class="preview-title">${escapeHtml(item.title)}</h2>
      <div class="preview-source">${platform(item.source)}${item.author ? `<span aria-hidden="true">·</span>${escapeHtml(item.author)}` : ''}</div>`;
  }
  const tabButtons = Object.entries(modes).map(([key, [label, glyph]]) => (
    `<button class="mode-tab" type="button" data-mode="${key}" aria-pressed="${mode === key}">${icon(glyph)}${label}</button>`
  )).join('');
  $('#inspector-content').innerHTML = `${preview}<div class="inspector-fields">
    <div class="mode-tabs" aria-label="下载内容">${tabButtons}</div>${optionFields()}</div>`;
  $('#inspector-content details')?.addEventListener('toggle', event => {
    options.clipOpen = event.currentTarget.open;
    renderFooter();
  });
  renderFooter();
}

function showView(view) {
  for (const name of ['queue', 'history', 'settings']) {
    $(`#${name}-view`).hidden = name !== view;
    const button = $(`[data-view="${name}"]`);
    if (name === view) button.setAttribute('aria-current', 'page');
    else button.removeAttribute('aria-current');
  }
  if (view === 'settings') {
    $('#save-path').value = destination;
    $('#concurrency').value = concurrency;
  }
  $('.main').scrollTop = 0;
}

function report(message) {
  const toast = $('#toast');
  clearTimeout(toastTimer);
  toast.hidden = false;
  toast.textContent = message;
  toastTimer = setTimeout(() => { toast.hidden = true; }, 2800);
}

function parseUrl(value) {
  try {
    const url = new URL(value.trim());
    return ['http:', 'https:'].includes(url.protocol) && !url.username && !url.password ? url : null;
  } catch {
    return null;
  }
}

function demoPreview(url, index = 0) {
  const hostname = url.hostname.replace(/^www\./, '');
  if (/^(?:[a-z0-9-]+\.)?(?:youtube\.com|youtu\.be)$/.test(hostname)) {
    if (index % 2) return { title: '东京深夜｜15 分钟街拍', source: 'YouTube', author: '城市散步', duration: '15:07', image: 'tokyo' };
    return sample;
  }
  if (/^(?:[a-z0-9-]+\.)?(?:bilibili\.com|b23\.tv)$/.test(hostname)) {
    return { title: '从零搭建我的桌面创作工作区', source: '哔哩哔哩', author: '桌面研究所', duration: '12:24', image: 'desk' };
  }
  return { title: `链接示例 · ${hostname}`, source: hostname, image: 'coast' };
}

function prepare(items) {
  prepared = items;
  selected = new Set(items.map((_, index) => index));
  renderInspector();
  showView('queue');
  if (matchMedia('(max-width: 730px)').matches) $('.inspector').scrollIntoView({ block: 'start' });
  report(items.length > 1 ? `示例已解析 · ${items.length} 个条目` : '已显示解析示例');
}

function clearPreview() {
  if (!prepared.length) return;
  prepared = [];
  selected.clear();
  renderInspector();
}

function timeInSeconds(value) {
  if (!/^\d{1,3}(?::[0-5]\d){1,2}$/.test(value)) return NaN;
  return value.split(':').reduce((seconds, part) => seconds * 60 + Number(part), 0);
}

function enqueue() {
  const start = options.start.trim();
  const end = options.end.trim();
  const hasClip = mode === 'video' && options.clipOpen && (start || end);
  if (hasClip && !(timeInSeconds(start) < timeInSeconds(end))) {
    report('请输入有效的起止时间，例如 00:10 到 02:30');
    return;
  }

  const audioSpec = ['FLAC', 'WAV'].includes(options.audioFormat) ? options.audioFormat : `${options.audioFormat} · ${options.bitrate}`;
  const details = {
    video: [`${options.quality} · ${options.container}`, options.container, '合并中'],
    audio: [audioSpec, options.audioFormat, '处理音频'],
    subs: [`${options.subtitleFormat} · ${options.language}`, options.subtitleFormat, '处理字幕'],
    pack: ['素材包', '', '整理素材'],
  };
  const [spec, extension, processingLabel] = details[mode];
  for (const index of selected) {
    tasks.push({
      ...prepared[index], id: nextId++, spec: hasClip ? `${spec} · ${start}–${end}` : spec,
      status: 'waiting', progress: 0, size: estimateSize(), speed: 0,
      extension: extension.toLowerCase(), destination, processingLabel,
    });
  }
  filter = 'all';
  schedulerStarted = true;
  showView('queue');
  renderQueue();
  report(`${selected.size} 个示例任务已加入队列`);
}

function openTaskDetail(task) {
  const dialog = $('#task-dialog');
  const name = escapeHtml(task.title);
  if (task.status === 'failed') {
    $('#task-dialog-title').textContent = '下载失败';
    $('#task-dialog-body').innerHTML = `<p class="detail-name">${name}</p><p class="detail-text">连接超时。检查网络后，可以重新尝试这个任务。</p>`;
    $('#task-dialog-actions').innerHTML = `<button class="primary-button" type="button" data-action="retry" data-id="${task.id}">${icon('retry')}重试下载</button>`;
  } else {
    $('#task-dialog-title').textContent = '文件位置';
    $('#task-dialog-body').innerHTML = `<p class="detail-name">${name}${task.extension ? '.' + escapeHtml(task.extension) : ''}</p>
      <p class="detail-text">${escapeHtml(task.destination || destination)} · 示例文件</p>`;
    $('#task-dialog-actions').innerHTML = '<button class="secondary-button" type="button" data-dismiss>关闭</button>';
  }
  dialog.showModal();
}

$('.navigation').addEventListener('click', event => {
  const button = event.target.closest('[data-view]');
  if (button) showView(button.dataset.view);
});
$('#new-task').addEventListener('click', () => {
  showView('queue');
  $('#link-error').hidden = true;
  $('#media-link').value = '';
  clearPreview();
  $('#media-link').focus();
});
$('#folder-shortcut').addEventListener('click', () => showView('settings'));
$('#settings-form').addEventListener('submit', event => {
  event.preventDefault();
  const path = $('#save-path').value.trim();
  if (!path) { report('请填写保存位置'); return; }
  destination = path;
  concurrency = Number($('#concurrency').value);
  $('#sidebar-path').textContent = destination;
  report('示例设置已保存');
});

$('#link-form').addEventListener('submit', event => {
  event.preventDefault();
  const url = parseUrl($('#media-link').value);
  const error = $('#link-error');
  error.hidden = !!url;
  if (!url) {
    error.textContent = '请粘贴以 https:// 或 http:// 开头的链接';
    return;
  }
  if (url.searchParams.has('list')) {
    prepare([demoPreview(url), demoPreview(url, 1), { ...sample, title: '登山装备整理｜一日徒步' }]);
  } else {
    prepare([demoPreview(url)]);
  }
});
$('#media-link').addEventListener('input', () => {
  $('#link-error').hidden = true;
  clearPreview();
});

const batchDialog = $('#batch-dialog');
$('#batch-open').addEventListener('click', () => {
  $('#batch-error').hidden = true;
  batchDialog.showModal();
});
$('#fill-example').addEventListener('click', () => {
  $('#batch-links').value = 'https://www.youtube.com/watch?v=EXAMPLE2026\nhttps://www.bilibili.com/video/BV1Example/\nhttps://www.youtube.com/watch?v=STREETDEMO1';
  $('#batch-error').hidden = true;
});
$('#batch-form').addEventListener('submit', event => {
  event.preventDefault();
  const lines = [...new Set($('#batch-links').value.split(/\r?\n/).map(line => line.trim()).filter(Boolean))];
  const urls = lines.map(parseUrl);
  const invalidIndex = urls.indexOf(null);
  if (!urls.length || invalidIndex >= 0) {
    const error = $('#batch-error');
    error.textContent = urls.length ? `第 ${invalidIndex + 1} 条链接的格式有误` : '请至少粘贴一条链接';
    error.hidden = false;
    return;
  }
  batchDialog.close();
  let youtubeCount = 0;
  prepare(urls.map(url => demoPreview(url, /(?:youtube\.com|youtu\.be)$/.test(url.hostname) ? youtubeCount++ : 0)));
});

$('#filters').addEventListener('click', event => {
  const button = event.target.closest('[data-filter]');
  if (!button) return;
  filter = button.dataset.filter;
  renderQueue();
});
$('#pause-all').addEventListener('click', () => {
  queuePaused = !queuePaused;
  if (!queuePaused) schedulerStarted = true;
  renderQueue();
});
$('#inspector-content').addEventListener('click', event => {
  const tab = event.target.closest('[data-mode]');
  if (tab) {
    mode = tab.dataset.mode;
    renderInspector();
    $(`[data-mode="${mode}"]`).focus({ preventScroll: true });
  } else if (event.target.closest('#toggle-all-entries')) {
    selected = selected.size === prepared.length ? new Set() : new Set(prepared.keys());
    renderInspector();
    $('#toggle-all-entries').focus({ preventScroll: true });
  }
});
$('#inspector-content').addEventListener('change', event => {
  const input = event.target;
  if (input.dataset.entry !== undefined) {
    const index = Number(input.dataset.entry);
    if (input.checked) selected.add(index);
    else selected.delete(index);
    $('#toggle-all-entries').textContent = selected.size === prepared.length ? '取消全选' : '全选';
  } else if (input.dataset.option) {
    options[input.dataset.option] = input.type === 'checkbox' ? input.checked : input.value;
    if (['packVideo', 'audioFormat'].includes(input.dataset.option)) {
      renderInspector();
      $(`[data-option="${input.dataset.option}"]`).focus({ preventScroll: true });
    }
  }
  renderFooter();
});
$('#inspector-content').addEventListener('input', event => {
  const key = event.target.dataset.option;
  if (key === 'start' || key === 'end') {
    options[key] = event.target.value;
    renderFooter();
  }
});
$('#enqueue').addEventListener('click', enqueue);

document.addEventListener('click', event => {
  const dismiss = event.target.closest('[data-dismiss]');
  if (dismiss) dismiss.closest('dialog').close();

  const action = event.target.closest('[data-action]');
  if (!action) return;
  const index = tasks.findIndex(task => task.id === Number(action.dataset.id));
  if (index < 0) return;

  const task = tasks[index];
  switch (action.dataset.action) {
    case 'pause':
      task.status = 'paused';
      break;
    case 'resume':
      // Free slots are assigned by the queue so resumes respect the limit.
      task.status = 'waiting';
      schedulerStarted = true;
      break;
    case 'remove':
      tasks.splice(index, 1);
      report('已移出队列');
      break;
    case 'detail':
      openTaskDetail(task);
      return;
    case 'retry':
      task.status = 'waiting';
      schedulerStarted = true;
      $('#task-dialog').close();
      report('任务已重新排队');
      break;
  }
  renderQueue();
});

setInterval(() => {
  const hasWork = tasks.some(task => task.status === 'merging' || (!queuePaused && ['downloading', 'waiting'].includes(task.status)));
  if (!schedulerStarted || !hasWork) return;
  for (const task of tasks) {
    if (task.status === 'downloading' && !queuePaused) {
      task.progress = Math.min(100, task.progress + Math.max(3, Math.round(120 * task.speed / task.size)));
      if (task.progress === 100) task.status = 'merging';
    } else if (task.status === 'merging') {
      task.status = 'done';
      task.destination ||= destination;
      task.extension ??= 'mp4';
    }
  }
  const slots = queuePaused ? 0 : Math.max(0, concurrency - tasks.filter(isActive).length);
  for (const task of tasks.filter(task => task.status === 'waiting').slice(0, slots)) {
    task.status = 'downloading';
    task.speed ||= 7.8;
  }
  renderQueue();
}, 1400);

$('#media-link').value = 'https://www.youtube.com/watch?v=EXAMPLE2026';
renderQueue();
renderInspector();
