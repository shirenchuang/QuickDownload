export const maxSources = 100;
const maxSourceLength = 8 * 1024;
// Leave room for the executable path and arguments when Windows opens the protocol.
const maxHandoffLength = 16 * 1024;

export function sourceUrl(value) {
  if (typeof value !== 'string' || !/^https?:\/\//i.test(value) || /[\p{Cc}]/u.test(value)) return null;
  try {
    const url = new URL(value);
    return url.hostname && !url.username && !url.password ? url.href : null;
  } catch {
    return null;
  }
}

export function selectedUrls(text) {
  const trimmed = text.trim().replace(/[。！？；，、）》】]+$/u, '');
  const single = !/\s/u.test(trimmed) && sourceUrl(trimmed);
  if (single) return [single];
  const candidates = trimmed.matchAll(/https?:\/\/[^\s<>"'“”‘’，。！？；、）】》]+/giu);
  const urls = new Set();
  for (const [candidate] of candidates) {
    let value = candidate.replace(/[.,;]+$/u, '');
    // Keep balanced parentheses in addresses such as Wikipedia article titles.
    while (value.endsWith(')') && value.split(')').length > value.split('(').length) value = value.slice(0, -1);
    const url = sourceUrl(value);
    if (url) urls.add(url);
    if (urls.size > maxSources) break;
  }
  return [...urls];
}

export function handoff(urls, titles) {
  const sources = [...new Set(urls.map(sourceUrl).filter(Boolean))];
  if (!sources.length) return { status: 'empty' };
  if (sources.length > maxSources || sources.some(url => url.length > maxSourceLength)) return { status: 'limit' };
  function address(withTitles) {
    const params = new URLSearchParams();
    for (const source of sources) {
      params.append('url', source);
      const title = withTitles && titles.get(source);
      if (title) params.append('title', title);
    }
    return `quickdownload://add?${params}`;
  }

  const url = address(false);
  if (url.length > maxHandoffLength) return { status: 'limit' };
  if (!titles?.size) return { url };
  const named = address(true);
  return named.length <= maxHandoffLength ? { url: named } : { url, omittedTitles: true };
}
