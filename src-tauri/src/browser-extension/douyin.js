export function douyinWorkId(address) {
  const url = new URL(address);
  if (url.hostname !== 'www.douyin.com' && url.hostname !== 'douyin.com') return null;
  const detail = url.pathname.match(/^\/video\/(\d{16,20})\/?$/);
  if (detail) return detail[1];
  if (!/^\/jingxuan\/?$/.test(url.pathname)) return null;
  const ids = url.searchParams.getAll('modal_id');
  return ids.length === 1 && /^\d{16,20}$/.test(ids[0]) ? ids[0] : null;
}

// Executed in the active tab. Keep dependencies local so Chrome can serialize the function.
export function readDouyinWork(id) {
  if (location.hostname !== 'www.douyin.com' && location.hostname !== 'douyin.com') return null;
  const currentPath = location.pathname.replace(/\/$/, '');
  const currentIds = new URLSearchParams(location.search).getAll('modal_id');
  if (currentPath !== `/video/${id}` && !(currentPath === '/jingxuan' && currentIds.length === 1 && currentIds[0] === id)) return null;
  const source = document.getElementById('RENDER_DATA')?.textContent?.trim();
  if (!source || source.length > 2_000_000) return null;
  let work;
  try {
    work = JSON.parse(source.startsWith('{') ? source : decodeURIComponent(source))?.app?.videoDetail;
  } catch {
    return null;
  }
  const video = work?.video;
  if (work?.awemeId !== id || work.isAds || work.preventDownload || !(video?.duration > 0)) return null;

  const variants = Array.isArray(video.bitRateList) ? video.bitRateList.slice(0, 40) : [];
  const quality = new Map();
  for (const variant of variants) {
    if (variant?.format !== 'mp4' || !Array.isArray(variant.playAddr)) continue;
    const { width, height } = variant;
    if (!Number.isInteger(width) || !Number.isInteger(height) || width <= 0 || height <= 0) continue;
    const sources = variant.playAddr.slice(0, 4);
    const address = sources.find(source => {
      if (typeof source?.src !== 'string' || source.src.length > 8192) return false;
      try {
        const url = new URL(source.src);
        return url.protocol === 'https:' && !url.username && !url.password && url.hostname.endsWith('.douyinvod.com');
      } catch {
        return false;
      }
    });
    if (!address) continue;
    const hevc = Boolean(variant.isH265);
    const bitrate = Number(variant.bitRate) || 0;
    const key = `${width}×${height}`;
    const existing = quality.get(key);
    if (existing && ((!existing.hevc && hevc) || existing.hevc === hevc && existing.bitrate >= bitrate)) continue;
    quality.set(key, { url: address.src, width, height, hevc, bitrate });
  }

  const candidates = [...quality.values()].sort((a, b) => b.width * b.height - a.width * a.height)
    .map(({ url, width, height, hevc }) => ({
      url, kind: 'video', format: 'MP4', codec: hevc ? 'HEVC' : 'H.264',
      width, height, duration: video.duration / 1000, filename: `抖音-${id}-${Math.min(width, height)}p.mp4`,
    }));
  return { title: typeof work.desc === 'string' ? work.desc.slice(0, 110) : '', candidates };
}
