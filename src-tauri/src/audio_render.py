import json
import math
import os
import time
from pathlib import Path

from yt_dlp.postprocessor.common import PostProcessor
from yt_dlp.postprocessor.embedthumbnail import EmbedThumbnailPP
from yt_dlp.postprocessor.ffmpeg import FFmpegPostProcessor
from yt_dlp.postprocessor.modify_chapters import ModifyChaptersPP
from yt_dlp.utils import PostProcessingError

__all__ = [
    'QuickDownloadRenderAudioPP', 'QuickDownloadNormalizeAfterCutsPP',
    'QuickDownloadAudioClipChaptersPP', 'QuickDownloadPcmClipSeekPP',
]

MEASUREMENTS = {
    'measured_I': 'input_i',
    'measured_TP': 'input_tp',
    'measured_LRA': 'input_lra',
    'measured_thresh': 'input_thresh',
    'offset': 'target_offset',
}


class QuickDownloadRenderAudioPP(FFmpegPostProcessor):
    def run(self, info):
        recipe = json.loads(os.environ['QD_AUDIO_RECIPE'])
        work = Path(os.environ['QD_AUDIO_SCRATCH']).resolve()
        source = Path(info['filepath'])
        suffix = recipe['sourceSuffix']
        if (source.parent.resolve() != work.parent or source.is_symlink()
                or not source.is_file() or not source.stem.endswith(suffix)):
            raise PostProcessingError('无法找到待处理的原始音轨。')
        destination = source.with_name(
            f'{source.stem.removesuffix(suffix)}.{recipe["extension"]}')
        draft = work / f'audio.{recipe["extension"]}'
        try:
            self.render(source, draft, recipe, info)
            os.replace(draft, destination)
        except OSError as error:
            raise PostProcessingError(f'无法保存处理后的音频。{error}') from error
        if info.get('filetime') is not None:
            self.try_utime(str(destination), time.time(), info['filetime'])
        info['filepath'] = str(destination)
        info['ext'] = recipe['extension']
        return [str(source)], info

    def render(self, source, draft, recipe, info):
        protocol = ['-protocol_whitelist', 'file']
        streams = self.get_metadata_object(str(source), protocol).get('streams', [])
        stream = next((stream for stream in streams if stream.get('codec_type') == 'audio'), None)
        if not stream:
            raise PostProcessingError('下载的媒体中没有可导出的音轨。')
        mapping = ['-map', f'0:{stream["index"]}']
        channels = stream.get('channels', 0)
        stereo = recipe['mixToStereo'] and channels > 2
        measure = recipe['stereoMeasure' if stereo else 'measure']
        arguments = [*mapping, '-map_metadata', '0', *recipe['outputArgs']]
        if measure:
            arguments.extend(['-af', self.loudness_filter(source, draft, protocol, mapping, measure)])
            for tag in recipe['gainTags']:
                arguments.extend(['-metadata', f'{tag}=', '-metadata:s:a:0', f'{tag}='])
        if stereo:
            arguments.extend(['-ac', '2'])
        elif recipe['opus'] and 3 <= channels <= 8:
            arguments.extend(['-mapping_family', '1'])
        self.real_run_ffmpeg([(str(source), protocol)], [(str(draft), arguments)])

        # A requested, downloaded cover replaces any artwork in the source.
        if recipe['supportsCover'] and not (recipe['embedCover']
                and any(thumb.get('filepath') for thumb in info.get('thumbnails') or [])):
            cover = next((item for item in streams if item.get('disposition', {}).get('attached_pic')), None)
            if cover:
                self.embed_source_cover(source, draft, recipe['extension'], protocol, cover)

    def loudness_filter(self, source, draft, protocol, mapping, measure):
        # The null muxer writes no file. Give the runner a local timestamp target.
        measurement_file = draft.parent / 'measurement.null'
        measurement_file.touch()
        stderr = self.real_run_ffmpeg(
            [(str(source), protocol)],
            [(str(measurement_file), [*mapping, '-af', measure, '-f', 'null'])])
        try:
            report, _ = json.JSONDecoder().raw_decode('{' + stderr.rsplit('{', 1)[1])
            measurements = {name: float(report[key]) for name, key in MEASUREMENTS.items()}
        except (ValueError, TypeError, KeyError, IndexError) as error:
            raise PostProcessingError('无法读取音轨的响度测量结果。') from error
        if not all(math.isfinite(value) for value in measurements.values()):
            raise PostProcessingError('音轨没有可测量的响度。可关闭统一响度后导出。')
        filter_spec = measure.removesuffix(':print_format=json')
        filter_spec += ''.join(f':{name}={value}' for name, value in measurements.items())
        return f'{filter_spec}:linear=true'

    def embed_source_cover(self, source, draft, extension, protocol, cover):
        codec = cover.get('codec_name')
        image = draft.parent / ('cover.jpg' if codec == 'mjpeg' else 'cover.png')
        self.real_run_ffmpeg(
            [(str(source), protocol)],
            [(str(image), ['-map', f'0:{cover["index"]}', '-frames:v', '1',
                           '-c:v', 'copy' if codec in ('mjpeg', 'png') else 'png',
                           '-f', 'image2', '-update', '1'])])
        EmbedThumbnailPP(self._downloader, already_have_thumbnail=True).run({
            'filepath': str(draft),
            'ext': extension,
            'thumbnails': [{'filepath': str(image)}],
        })


class QuickDownloadNormalizeAfterCutsPP(PostProcessor):
    def run(self, info):
        # yt-dlp adds app-registered processors before native ones. Place the
        # loudness pass after SponsorBlock cuts and before metadata and splitting.
        chain = self._downloader._pps['post_process']
        normalizer = next((pp for pp in chain if isinstance(pp, QuickDownloadRenderAudioPP)), None)
        cutter = next((pp for pp in chain if isinstance(pp, ModifyChaptersPP)), None)
        if not normalizer or not cutter:
            raise PostProcessingError('当前下载引擎无法在移除片段后统一响度。')
        chain.remove(normalizer)
        chain.insert(chain.index(cutter) + 1, normalizer)
        return [], info


class QuickDownloadAudioClipChaptersPP(PostProcessor):
    def run(self, info):
        if '_qd_pcm_range' in info:
            info['section_start'], info['section_end'] = info.pop('_qd_pcm_range')
        start, end = info.get('section_start'), info.get('section_end')
        if start is None or end is None or end <= start:
            raise PostProcessingError('音频片段需要有效的起止时间。')
        for key in ('chapters', 'sponsorblock_chapters'):
            if not info.get(key):
                continue
            chapters = []
            for chapter in info[key]:
                lower = max(start, chapter.get('start_time') or 0)
                upper = min(end, chapter.get('end_time') or end)
                if lower < upper:
                    chapters.append({**chapter, 'start_time': lower - start, 'end_time': upper - start})
            info[key] = chapters
        info['duration'] = end - start
        return [], info


class QuickDownloadPcmClipSeekPP(PostProcessor):
    def run(self, info):
        start, end = info.get('section_start'), info.get('section_end')
        if not start or end is None or info.get('protocol') not in ('http', 'https'):
            return [], info
        if info.get('ext') not in ('wav', 'aif', 'aiff', 'au', 'caf') and not (
                info.get('acodec') or '').startswith('pcm_'):
            return [], info
        # FFmpegFD normally puts section timestamps before -i. For direct PCM
        # that can corrupt samples on non-seekable HTTP responses. Move this
        # range to the output and restore it before writing chapter metadata.
        info['_qd_pcm_range'] = (info.pop('section_start'), info.pop('section_end'))
        options = dict(info.get('downloader_options') or {})
        options['ffmpeg_args_out'] = [*options.get('ffmpeg_args_out', []), '-ss', str(start), '-t', str(end - start)]
        info['downloader_options'] = options
        return [], info
