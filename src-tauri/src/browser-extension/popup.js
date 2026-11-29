import { handoff, maxSources, sourceUrl } from './links.js';
import { mediaCandidates, readMediaSnapshot } from './media.js';
import { douyinWorkId, readDouyinWork } from './douyin.js';
import { creatorCsv, creatorPage, creatorProfile, creatorSessionKey, filterCreatorWorks, mergeCreatorWorks, readCreatorWorks } from './creator-works.js';

const source = document.querySelector('#source');
const send = document.querySelector('#send');
const status = document.querySelector('#status');
const media = document.querySelector('#media');
const mediaStatus = document.querySelector('#media-status');
const mediaList = document.querySelector('#media-list');
const rescan = document.querySelector('#rescan');
const downloadStatus = document.querySelector('#download-status');
const douyinPlayer = document.querySelector('#douyin-player');
const messages = new Map([
  ['empty', '所选文字里没有 HTTP 或 HTTPS 链接。可用工具栏按钮发送当前网页。'],
  ['limit', '链接太长或数量太多。可分批发送，或粘贴到 QuickDownload。'],
  ['failed', '浏览器无法打开 QuickDownload。请确认桌面版已安装，再重试。'],
]);

async function showPage() {
  const notice = messages.get(new URLSearchParams(location.search).get('status'));
  if (notice) {
    status.textContent = notice;
    return;
  }

  const [tab] = await chrome.tabs.query({ active: true, currentWindow: true });
  const url = sourceUrl(tab?.url);
  if (!url) {
    status.textContent = '请切换到一个网页，再用此按钮发送链接。';
    return;
  }
  const request = handoff([url]);
  if (!request.url) {
    status.textContent = messages.get(request.status);
    return;
  }
  const page = new URL(url);
  const { host, pathname } = page;
  source.textContent = host + (pathname === '/' ? '' : pathname);
  source.title = source.textContent;
  source.hidden = false;
  const site = creatorPage(url);
  if (site) {
    status.hidden = true;
    if (site === 'bilibili') {
      send.textContent = '用桌面版解析投稿列表';
      send.href = request.url;
      send.hidden = false;
    }
    await showCreator(tab.id, page, site);
    return;
  }
  send.href = request.url;
  send.hidden = false;
  status.textContent = '在桌面版查看收到的链接，再解析或加入队列。';
  media.hidden = false;
  rescan.addEventListener('click', () => scanMedia(tab.id, url));
  await scanMedia(tab.id, url);
}

async function showCreator(tabId, page, site) {
  const collectionLimit = 1000;
  const profile = creatorProfile(page, site);
  const session = chrome.storage.session;
  const key = creatorSessionKey(tabId);
  const empty = () => ({ profile, works: [], selected: [], limited: false });
  const creator = document.querySelector('#creator');
  const creatorStatus = document.querySelector('#creator-status');
  const storageStatus = document.querySelector('#creator-storage-status');
  const list = document.querySelector('#creator-list');
  const works = document.querySelector('#creator-works');
  const search = document.querySelector('#creator-search');
  const filterStatus = document.querySelector('#creator-filter-status');
  const refresh = document.querySelector('#refresh-works');
  const select = document.querySelector('#select-works');
  const clear = document.querySelector('#clear-works');
  const reset = document.querySelector('#reset-works');
  const selectedCount = document.querySelector('#selected-works');
  const sendWorks = document.querySelector('#send-works');
  const saveWorks = document.querySelector('#save-works');
  const saveHint = document.querySelector('#save-works-hint');
  const tab = site === 'bilibili' ? '投稿' : '作品';
  let collected = empty();
  let rows = [];
  let visibleInputs = [];
  creator.hidden = false;
  if (site === 'bilibili' && /^\/\d+\/?$/.test(page.pathname)) {
    const videos = document.querySelector('#space-videos');
    videos.href = new URL(page.pathname.replace(/\/$/, '') + '/video', page.origin).href;
    videos.hidden = false;
  }

  function updateSelectionStatus() {
    const filtering = Boolean(search.value.trim());
    const visibleSelected = visibleInputs.filter(input => input.checked).length;
    const totalSelected = collected.selected.length;
    const hiddenSelected = totalSelected - visibleSelected;
    selectedCount.textContent = [
      `已勾选 ${totalSelected} 项`,
      hiddenSelected > 0 && `其中 ${hiddenSelected} 项在搜索结果外`,
      totalSelected > maxSources && `直发限 ${maxSources} 项`,
    ].filter(Boolean).join(' · ');
    select.textContent = filtering ? '勾选当前结果' : '全选';
    clear.textContent = filtering ? '取消当前勾选' : '清空勾选';
    select.disabled = visibleSelected === visibleInputs.length;
    clear.disabled = visibleSelected === 0;
  }

  function applySearch() {
    const query = search.value.trim();
    const matches = new Set(filterCreatorWorks(collected.works, query).map(work => work.url));
    visibleInputs = [];
    for (const { item, input } of rows) {
      item.hidden = !matches.has(input.value);
      if (!item.hidden) visibleInputs.push(input);
    }
    list.hidden = !visibleInputs.length;
    list.scrollTop = 0;
    filterStatus.hidden = !query;
    filterStatus.textContent = visibleInputs.length ? `匹配 ${visibleInputs.length} / ${rows.length} 项` : '没有匹配的作品。';
    updateSelectionStatus();
  }

  function updateSelection() {
    const selected = rows.flatMap(({ input }) => input.checked ? [input.value] : []);
    collected.selected = selected;
    const selectedUrls = new Set(selected);
    const selectedWorks = collected.works.filter(work => selectedUrls.has(work.url));
    const titles = new Map(selectedWorks.filter(work => work.title).map(work => [work.url, work.title]));
    const request = handoff(selected, titles);
    const needsFile = request.status === 'limit';
    updateSelectionStatus();
    sendWorks.hidden = !request.url;
    if (request.url) sendWorks.href = request.url;
    else sendWorks.removeAttribute('href');
    if (saveWorks.hasAttribute('href')) URL.revokeObjectURL(saveWorks.href);
    saveWorks.hidden = !selected.length;
    saveWorks.toggleAttribute('data-primary', needsFile);
    if (selected.length) saveWorks.href = URL.createObjectURL(new Blob([creatorCsv(selectedWorks)], { type: 'text/csv;charset=utf-8' }));
    else saveWorks.removeAttribute('href');
    saveHint.textContent = (request.omittedTitles ? '标题较长。保存清单可保留全部标题。' : '') +
      '在桌面版打开「链接收件箱 → 导入链接清单」，即可分批解析。';
    saveHint.hidden = !needsFile && !request.omittedTitles;
  }

  function storageUnavailable() {
    storageStatus.textContent = '当前浏览器无法保存收集进度。请在关闭扩展前发送所选作品。';
  }

  async function save() {
    try {
      await session.set({ [key]: collected });
      storageStatus.textContent = '';
    } catch {
      storageUnavailable();
    }
  }

  function render() {
    const selected = new Set(collected.selected);
    rows = collected.works.map(({ title, id, url }) => {
      const item = document.createElement('li');
      const label = document.createElement('label');
      const input = document.createElement('input');
      input.type = 'checkbox';
      input.value = url;
      input.checked = selected.has(url);
      const name = document.createElement('span');
      name.textContent = title || `视频 ${id}`;
      name.title = name.textContent;
      label.append(input, name);
      item.append(label);
      return { item, input };
    });
    list.replaceChildren(...rows.map(({ item }) => item));
    applySearch();
    updateSelection();
    works.hidden = !rows.length;
  }

  function showProgress() {
    const count = collected.works.length;
    creatorStatus.textContent = count === 0
      ? `请打开「${tab}」，等网页显示视频后点击「读取当前页」。`
      : collected.limited || count === collectionLimit
        ? `已收集 ${count} 项，达到此标签页的收集上限。发送后可清空，继续收集后续作品。`
        : `已收集 ${count} 项。可在「${tab}」翻页或滚动，再打开扩展继续收集。`;
  }

  async function scan() {
    refresh.disabled = true;
    works.disabled = true;
    creatorStatus.textContent = '正在读取已加载的作品…';
    try {
      const [{ result }] = await chrome.scripting.executeScript({
        target: { tabId }, func: readCreatorWorks, args: [site, page.href, collectionLimit],
      });
      if (!result) throw new Error('Page changed');
      collected = { ...collected, ...mergeCreatorWorks(collected, result, collectionLimit) };
      render();
      showProgress();
      if (collected.works.length) await save();
    } catch {
      creatorStatus.textContent = collected.works.length
        ? `本次未能读取页面，已收集的 ${collected.works.length} 项仍可发送。`
        : '无法读取作品。请在博主主页重新打开扩展。';
    } finally {
      refresh.disabled = false;
      works.disabled = false;
    }
  }

  search.addEventListener('input', applySearch);
  select.addEventListener('click', () => {
    visibleInputs.forEach(input => { input.checked = true; });
    updateSelection();
    void save();
  });
  clear.addEventListener('click', () => {
    visibleInputs.forEach(input => { input.checked = false; });
    updateSelection();
    void save();
  });
  reset.addEventListener('click', () => {
    collected = empty();
    search.value = '';
    render();
    showProgress();
    refresh.focus();
    void save();
  });
  list.addEventListener('change', () => {
    updateSelection();
    void save();
  });
  saveWorks.addEventListener('click', () => { saveHint.hidden = false; });
  refresh.disabled = true;
  try {
    const saved = (await session.get(key))[key];
    if (saved?.profile === profile) {
      collected = saved;
      render();
    }
  } catch {
    storageUnavailable();
  }
  refresh.addEventListener('click', scan);
  await scan();
}

async function scanMedia(tabId, url) {
  rescan.disabled = true;
  mediaList.replaceChildren();
  douyinPlayer.hidden = true;
  mediaStatus.textContent = '正在扫描当前页…';
  try {
    const id = douyinWorkId(url);
    if (id) {
      const [{ result }] = await chrome.scripting.executeScript({ target: { tabId }, func: readDouyinWork, args: [id] });
      if (result?.candidates?.length) {
        mediaStatus.textContent = result.title ? `已匹配作品 · ${result.title}` : '已匹配当前抖音作品';
        mediaList.replaceChildren(...result.candidates.map(mediaRow));
      } else if (new URL(url).pathname.startsWith('/video/')) {
        mediaStatus.textContent = '详情页暂未提供可确认的作品地址。也可以到对应的精选播放页再扫描。';
        douyinPlayer.href = `https://www.douyin.com/jingxuan?modal_id=${id}`;
        douyinPlayer.hidden = false;
      } else {
        mediaStatus.textContent = '暂未读到这条作品的完整 MP4 地址。请保持此作品打开，刷新播放页后再试。';
      }
      return;
    }
    const [{ result }] = await chrome.scripting.executeScript({ target: { tabId }, func: readMediaSnapshot });
    const candidates = mediaCandidates(result);
    const count = candidates.length;
    if (count) {
      mediaStatus.textContent = `找到 ${count} 个候选资源，可能包括页面预加载的内容。`;
      mediaList.replaceChildren(...candidates.map(mediaRow));
    } else if (result.hasProtectedMedia) {
      mediaStatus.textContent = '检测到受保护的播放器。未找到可直接保存的资源。';
    } else if (result.hasBlob) {
      mediaStatus.textContent = '播放器在使用流媒体缓冲。播放一段后可重新扫描。';
    } else {
      mediaStatus.textContent = '播放视频后点「重新扫描」。';
    }
  } catch {
    mediaStatus.textContent = '无法扫描此页面。切换到视频所在的网页后重新打开扩展。';
  } finally {
    rescan.disabled = false;
  }
}

function mediaRow(candidate) {
  const row = document.createElement('li');
  const info = document.createElement('div');
  const name = document.createElement('strong');
  const kind = candidate.kind === 'video' ? '视频' : candidate.kind === 'audio' ? '音频' : '播放清单';
  name.textContent = [candidate.playing && '正在播放', kind, candidate.format, candidate.codec].filter(Boolean).join(' · ');
  const details = document.createElement('p');
  details.textContent = [candidate.width > 0 && candidate.height > 0 && `${candidate.width}×${candidate.height}`,
    candidate.duration > 0 && formatDuration(candidate.duration), new URL(candidate.url).host].filter(Boolean).join(' · ');
  info.append(name, details);
  const actions = document.createElement('div');
  actions.className = 'media-actions';
  if (candidate.kind !== 'stream') {
    const save = document.createElement('button');
    save.type = 'button';
    save.textContent = '浏览器保存';
    save.addEventListener('click', () => saveFile(candidate, save));
    actions.append(save);
  }
  const request = handoff([candidate.url]);
  if (request.url) {
    const link = document.createElement('a');
    link.textContent = '发到桌面';
    link.href = request.url;
    actions.append(link);
  }
  row.append(info, actions);
  return row;
}

function formatDuration(duration) {
  if (duration < 60) return `${Number(duration.toFixed(1))} 秒`;
  const seconds = Math.round(duration);
  return `${Math.floor(seconds / 60)}:${String(seconds % 60).padStart(2, '0')}`;
}

async function saveFile({ url, filename }, button) {
  button.disabled = true;
  downloadStatus.textContent = '';
  try {
    if (!await chrome.permissions.request({ permissions: ['downloads'] })) {
      downloadStatus.textContent = '已取消浏览器下载授权。';
      return;
    }
    const options = { url, conflictAction: 'uniquify' };
    if (filename) options.filename = filename;
    await chrome.downloads.download(options);
    downloadStatus.textContent = '已交给浏览器，进度可在浏览器的下载列表查看。';
  } catch {
    downloadStatus.textContent = '浏览器未能开始下载。资源可能已过期，播放后重新扫描可刷新地址。';
  } finally {
    button.disabled = false;
  }
}

showPage().catch(() => { status.textContent = '无法读取当前网页。请重新打开扩展。'; });
