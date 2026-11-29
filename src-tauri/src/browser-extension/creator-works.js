export function creatorPage(url) {
  const page = new URL(url);
  if (page.port) return null;
  if (page.hostname === 'space.bilibili.com' && /^\/\d+(?:\/(?:upload\/)?video)?\/?$/.test(page.pathname)) return 'bilibili';
  if (['www.douyin.com', 'douyin.com'].includes(page.hostname) && /^\/user\/[\w-]+\/?$/.test(page.pathname) &&
      !page.searchParams.has('modal_id') && !page.searchParams.has('aweme_id')) return 'douyin';
  return null;
}

export function creatorProfile(page, site) {
  const id = page.pathname.split('/')[site === 'bilibili' ? 1 : 2];
  return `${site}:${id}`;
}

export function creatorSessionKey(tabId) {
  return `creator-works:${tabId}`;
}

export function mergeCreatorWorks(previous, current, limit) {
  const works = new Map(previous.works.map(work => [work.url, work]));
  let limited = previous.limited || current.limited;
  for (const work of current.works) {
    const existing = works.get(work.url);
    if (existing) {
      if (!existing.title && work.title) works.set(work.url, work);
    } else if (works.size < limit) {
      works.set(work.url, work);
    } else {
      limited = true;
    }
  }
  return { works: [...works.values()], limited };
}

export function filterCreatorWorks(works, query) {
  const normalize = value => value.normalize('NFKC').toLowerCase();
  const terms = normalize(query).trim().split(/\s+/).filter(Boolean);
  if (!terms.length) return works;
  return works.filter(work => {
    const text = normalize([work.title, work.id, work.url].filter(Boolean).join(' '));
    return terms.every(term => text.includes(term));
  });
}

export function creatorCsv(works) {
  const quote = value => '"' + value.replaceAll('"', '""') + '"';
  const rows = ['"作品标题（文本）","来源链接"'];
  for (const work of works) {
    const title = work.title ?? '';
    // Keep titles as text when opened in a spreadsheet and escape a literal leading apostrophe.
    const escaped = /^['=+\-@＝＋－＠−]/u.test(title.trimStart()) || /^\p{Cc}/u.test(title)
      ? "'" + title
      : title;
    rows.push(quote(escaped) + ',' + quote(work.url));
  }
  return '\uFEFF' + rows.join('\r\n') + '\r\n';
}

// Chrome serializes this function and runs it in the active tab's isolated world.
export function readCreatorWorks(site, expectedUrl, limit) {
  const expected = new URL(expectedUrl);
  if (location.origin !== expected.origin || location.pathname !== expected.pathname ||
      location.search !== expected.search) return null;
  const works = new Map();
  let limited = false;
  for (const link of document.querySelectorAll('a[href*="/video/"], a[href*="modal_id="]')) {
    if (link.closest('header, nav, footer, aside, [hidden], [aria-hidden="true"]') ||
        !link.getClientRects().length) continue;
    let url;
    try { url = new URL(link.href); } catch { continue; }
    if (!['https:', 'http:'].includes(url.protocol) || url.port || url.username || url.password) continue;
    let id;
    let source;
    if (site === 'bilibili' && ['www.bilibili.com', 'bilibili.com', 'm.bilibili.com'].includes(url.hostname)) {
      id = url.pathname.match(/^\/video\/(BV[\da-zA-Z]{10}|av\d+)\/?$/)?.[1];
      source = `https://www.bilibili.com/video/${id}`;
    } else if (site === 'douyin' && ['www.douyin.com', 'douyin.com'].includes(url.hostname)) {
      id = url.pathname.match(/^\/video\/(\d{1,20})\/?$/)?.[1];
      if (!id && (url.pathname === expected.pathname || /^\/jingxuan\/?$/.test(url.pathname))) {
        const ids = url.searchParams.getAll('modal_id');
        if (ids.length === 1 && /^\d{1,20}$/.test(ids[0])) id = ids[0];
      }
      source = `https://www.douyin.com/video/${id}`;
    }
    if (!id) continue;
    const title = [link.title, link.getAttribute('aria-label'), link.querySelector('img[alt]')?.alt, link.textContent]
      .map(value => value?.trim().replace(/\s+/g, ' '))
      .find(value => value && !/^(?:[\d:.]+|播放|视频)$/.test(value))?.slice(0, 180);
    const existing = works.get(source);
    if (existing) {
      if (!existing.title && title) existing.title = title;
    } else if (works.size < limit) {
      works.set(source, { url: source, id, title });
    } else {
      limited = true;
    }
  }
  return { works: [...works.values()], limited };
}
