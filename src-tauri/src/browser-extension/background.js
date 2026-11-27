import { handoff, selectedUrls } from './links.js';
import { creatorSessionKey } from './creator-works.js';

const pages = ['http://*/*', 'https://*/*'];
const menus = [
  { id: 'page', title: '发送当前网页到 QuickDownload', contexts: ['page', 'frame'] },
  { id: 'link', title: '发送链接到 QuickDownload', contexts: ['link'], targetUrlPatterns: pages },
  { id: 'media', title: '发送媒体地址到 QuickDownload', contexts: ['audio', 'video'], targetUrlPatterns: pages },
  { id: 'selection', title: '发送所选链接到 QuickDownload', contexts: ['selection'] },
];

chrome.runtime.onInstalled.addListener(() => {
  chrome.contextMenus.removeAll(() => {
    for (const menu of menus) chrome.contextMenus.create({ ...menu, documentUrlPatterns: pages });
  });
});

chrome.contextMenus.onClicked.addListener((info, tab) => {
  let sources;
  switch (info.menuItemId) {
    case 'page': sources = [info.frameUrl || info.pageUrl]; break;
    case 'link': sources = [info.linkUrl]; break;
    case 'media': sources = [info.srcUrl]; break;
    case 'selection': sources = selectedUrls(info.selectionText ?? ''); break;
    default: return;
  }
  const request = handoff(sources);
  if (request.url && tab?.id !== undefined) {
    void chrome.tabs.update(tab.id, { url: request.url }).catch(() => showStatus('failed'));
  } else {
    void showStatus(request.status ?? 'failed');
  }
});

chrome.tabs.onRemoved.addListener(tabId => {
  void chrome.storage.session?.remove(creatorSessionKey(tabId)).catch(() => {});
});

function showStatus(status) {
  return chrome.tabs.create({ url: `popup.html?status=${status}` }).catch(() => {});
}
