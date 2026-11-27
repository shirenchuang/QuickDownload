import { sourceUrl } from './links.js';

// Chrome serializes this function to run in the active tab's isolated world.
export function readMediaSnapshot() {
  const media = [];
  let hasBlob = false;
  let hasProtectedMedia = false;
  for (const element of Array.from(document.querySelectorAll('video, audio')).slice(0, 40)) {
    if (element.mediaKeys) {
      hasProtectedMedia = true;
      continue;
    }
    const kind = element.localName;
    const current = element.currentSrc || element.src;
    if (current.startsWith('blob:')) hasBlob = true;
    if (current) {
      media.push({
        url: current, kind, playing: !element.paused && element.readyState >= 2,
        width: element.videoWidth, height: element.videoHeight,
        duration: Number.isFinite(element.duration) ? element.duration : null, current: true,
      });
    }
    for (const track of Array.from(element.querySelectorAll('source[src]')).slice(0, 8)) {
      media.push({ url: track.src, mime: track.type, kind });
    }
  }
  const requests = hasProtectedMedia ? [] : performance.getEntriesByType('resource').slice(-500).reverse()
    .filter(entry => !(entry.responseStatus >= 400))
    .map(entry => ({ url: entry.name, kind: entry.initiatorType }));
  return { media, requests, hasBlob, hasProtectedMedia };
}

const videoFormats = /^(?:mp4|webm|mov|ogv|m4v|mkv)$/i;
const audioFormats = /^(?:mp3|m4a|aac|wav|flac|opus|ogg|oga|weba)$/i;
const fragments = /\.(?:m4s|ts|m2ts|cmfv|cmfa)(?:$|\/)/i;

function kindOf(url, entry, fromPlayer) {
  const path = url.pathname;
  const ext = path.match(/\.([a-z0-9]+)$/i)?.[1]?.toLowerCase();
  const mime = (entry.mime || url.searchParams.get('mime_type') || '').split(';')[0].toLowerCase().replace('_', '/');
  const subtype = mime.split('/')[1];
  const format = [ext, subtype].find(value => videoFormats.test(value) || audioFormats.test(value))?.toUpperCase();
  const partial = [...url.searchParams].some(([name, value]) =>
    /^(?:byterange|bytestart|byteend)$/i.test(name) || /^range$/i.test(name) && /^(?:bytes=)?\d+-\d*$/i.test(value));
  if (partial || fragments.test(path) || /(?:^|\/)(?:init|segment|chunk|frag)(?:[-_.]?\d+)?\.mp4$/i.test(path)) return null;
  if (ext === 'm3u8' || /(?:mpegurl|vnd\.apple\.mpegurl)$/i.test(mime)) return { kind: 'stream', format: 'HLS' };
  if (ext === 'mpd' || mime === 'application/dash+xml') return { kind: 'stream', format: 'DASH' };
  if (audioFormats.test(ext) || mime.startsWith('audio/')) return { kind: 'audio', format };
  if (videoFormats.test(ext) || mime.startsWith('video/')) return { kind: entry.kind === 'audio' ? 'audio' : 'video', format };
  // An extensionless URL assigned to a real player is also a useful candidate.
  if ((!ext || fromPlayer) && (entry.kind === 'video' || entry.kind === 'audio')) return { kind: entry.kind };
  return null;
}

export function mediaCandidates({ media, requests }) {
  const candidates = new Map();
  const players = [...media].sort((a, b) => Number(Boolean(b.playing)) - Number(Boolean(a.playing)) ||
    Number(Boolean(b.current)) - Number(Boolean(a.current)));
  function add(entry, fromPlayer) {
    const url = sourceUrl(entry.url);
    if (!url || url.length > 8192 || candidates.has(url)) return;
    const type = kindOf(new URL(url), entry, fromPlayer);
    if (type) candidates.set(url, {
      ...type, url, playing: Boolean(entry.playing), width: entry.width, height: entry.height, duration: entry.duration,
    });
  }
  for (const entry of players) add(entry, true);
  for (const entry of requests) {
    if (candidates.size >= 24) break;
    add(entry, false);
  }
  return [...candidates.values()].slice(0, 24);
}
