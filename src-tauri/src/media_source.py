import os
import stat
from pathlib import Path

from yt_dlp.postprocessor.common import PostProcessor
from yt_dlp.utils import PostProcessingError

__all__ = ['QuickDownloadKeepMediaSourcePP']


class QuickDownloadKeepMediaSourcePP(PostProcessor):
    CONVERSIONS = {'ExtractAudio', 'VideoRemuxer', 'VideoConvertor', 'QuickDownloadRenderAudio'}

    def __init__(self, downloader):
        super().__init__(downloader)
        self.root = Path(os.environ['QD_MEDIA_SOURCE_ROOT']).resolve(strict=True)
        self.transfer = Path(os.environ['QD_MEDIA_SOURCE_INPUT']).resolve(strict=True)
        if self.transfer != self.root and self.transfer.parent != self.root:
            raise PostProcessingError('转换前媒体的暂存位置已变更。')
        self.folder = self.root / os.environ['QD_MEDIA_SOURCE_FOLDER']
        self.inputs = []
        self.previous_keepvideo = None
        downloader.add_postprocessor_hook(self.before_conversion)

    def before_conversion(self, event):
        if event['status'] != 'started':
            return
        info = event['info_dict']
        source = info.get('filepath')
        keep = bool(source and event['postprocessor'] in self.CONVERSIONS)
        params = self._downloader.params
        if self.previous_keepvideo is not None:
            params['keepvideo'] = self.previous_keepvideo
            self.previous_keepvideo = None
        if keep:
            self.previous_keepvideo = bool(params.get('keepvideo'))
            params['keepvideo'] = True
            self.inputs.append(Path(source))
        elif event['postprocessor'] == 'MoveFiles':
            # Native conversions have now queued their inputs for the engine's final move.
            self.save_sources(info)

    def save_sources(self, info):
        inputs, self.inputs = self.inputs, []
        if not inputs:
            return
        pending = info['__files_to_move']
        final = Path(info['filepath'])
        kept = {}
        for source in inputs:
            # yt-dlp calls the old file ".orig" when conversion reuses the extension.
            original = source.with_name(f'{source.stem}.orig{source.suffix}')
            for candidate in (original, source):
                if str(candidate) in pending and candidate != final:
                    kept.setdefault(candidate, source)
        if not kept:
            return
        try:
            for candidate in kept:
                if candidate.parent.resolve(strict=True) not in (self.root, self.transfer):
                    raise PostProcessingError('转换前媒体的暂存位置已变更。')
                metadata = candidate.lstat()
                if not stat.S_ISREG(metadata.st_mode) or metadata.st_size == 0:
                    raise PostProcessingError('找不到有效的转换前媒体。')
            candidate, source = next(iter(kept.items()))
            suffix = os.environ.get('QD_MEDIA_SOURCE_SUFFIX', '')
            name = f'{source.stem.removesuffix(suffix)}{source.suffix}'
            self.folder.mkdir(exist_ok=True)
            if self.folder.is_symlink() or self.folder.resolve(strict=True) != self.folder:
                raise PostProcessingError('转换前媒体的成品目录已变更。')
            os.replace(candidate, self.folder / name)
            pending.pop(str(candidate))
            del kept[candidate]
            for intermediate in kept:
                intermediate.unlink()
                pending.pop(str(intermediate))
        except OSError as error:
            raise PostProcessingError('无法保存转换前媒体，请检查磁盘空间和保存位置。') from error
