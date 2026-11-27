import hashlib
import json
import os
import stat
from pathlib import Path
from tempfile import NamedTemporaryFile

from yt_dlp.postprocessor.common import PostProcessor as _PostProcessor
from yt_dlp.utils import PostProcessingError


def _file_size(path):
    try:
        metadata = path.lstat()
    except FileNotFoundError:
        return None
    if not stat.S_ISREG(metadata.st_mode) or metadata.st_size <= 0:
        raise PostProcessingError('原始轨道的文件位置已变更或文件为空。')
    return metadata.st_size


def _leaf(value):
    if (not isinstance(value, str) or not value or value.startswith('.')
            or any(char in value for char in '/\\:') or Path(value).name != value):
        raise PostProcessingError('原始轨道的文件名无效。')
    return value


class QuickDownloadSourceTracksPP(_PostProcessor):
    def __init__(self, downloader):
        super().__init__(downloader)
        self._root = Path(os.environ['QD_SOURCE_TRACKS_ROOT']).resolve(strict=True)
        self._input = Path(os.environ['QD_SOURCE_TRACKS_INPUT']).resolve(strict=True)
        if self._input != self._root and self._input.parent != self._root:
            raise PostProcessingError('原始轨道的暂存位置已变更。')
        self._folder = _leaf(os.environ['QD_SOURCE_TRACKS_FOLDER'])
        downloader.add_postprocessor_hook(self._before_merge)

    def _journal(self, info):
        # A resumed download may report an already remuxed extension.
        stem = Path(info['filepath']).stem
        key = hashlib.sha256(stem.encode('utf-8')).hexdigest()
        return self._root / f'.quickdownload-source-tracks-{key}.json'

    def _before_merge(self, event):
        if event['postprocessor'] != 'Merger' or event['status'] != 'started':
            return
        info = event['info_dict']
        paths = info.get('__files_to_merge') or []
        formats = info.get('requested_formats') or []
        if len(paths) < 2 or paths != [track.get('filepath') for track in formats]:
            raise PostProcessingError('无法核对合并使用的原始轨道。')
        try:
            entries = []
            for source, track in zip(paths, formats):
                path = Path(source)
                if path.parent.resolve(strict=True) != self._input:
                    raise PostProcessingError('原始轨道的暂存位置已变更。')
                size = _file_size(path)
                if size is None:
                    raise PostProcessingError('找不到合并使用的原始轨道。')
                kind = 'audio' if track.get('vcodec') == 'none' else 'video'
                entries.append((_leaf(path.name), kind, size))
            journal = self._journal(info)
            pending = None
            try:
                with NamedTemporaryFile(mode='w', encoding='utf-8', dir=self._root,
                                        prefix='.quickdownload-source-tracks-', suffix='.tmp',
                                        delete=False) as handle:
                    pending = Path(handle.name)
                    json.dump(entries, handle, ensure_ascii=False)
                    handle.flush()
                    os.fsync(handle.fileno())
                os.replace(pending, journal)
            finally:
                if pending is not None:
                    pending.unlink(missing_ok=True)
        except OSError as error:
            raise PostProcessingError('无法记录合并使用的原始轨道。') from error
        # The default merger would delete the streams before the next processor runs.
        self._downloader.params['keepvideo'] = True

    def _directory(self, parent, name):
        directory = parent / name
        directory.mkdir(exist_ok=True)
        if directory.is_symlink() or directory.resolve(strict=True) != directory:
            raise PostProcessingError('原始轨道的成品位置已变更。')
        return directory

    def run(self, info):
        self._downloader.params['keepvideo'] = False
        journal = self._journal(info)
        try:
            if _file_size(journal) is None:
                return [], info
            entries = json.loads(journal.read_text(encoding='utf-8'))
            folder = self._directory(self._root, self._folder)
            inputs = info['__files_to_move']
            for name, kind, size in entries:
                if kind not in ('audio', 'video'):
                    raise PostProcessingError('原始轨道的类型无效。')
                source = self._input / _leaf(name)
                destination = self._directory(folder, kind) / name
                existing = _file_size(destination)
                remaining = _file_size(source)
                if remaining is None and existing == size:
                    continue
                if remaining != size or existing is not None:
                    raise PostProcessingError('无法核对原始轨道，请检查保存文件夹后重试。')
                source.rename(destination)
            for path in info.get('__files_to_merge') or []:
                inputs.pop(path, None)
            journal.unlink()
        except (OSError, ValueError, TypeError) as error:
            raise PostProcessingError('无法保存原始轨道，请检查磁盘空间和保存位置。') from error
        return [], info
