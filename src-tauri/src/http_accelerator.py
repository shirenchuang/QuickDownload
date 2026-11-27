import os
from pathlib import Path

from yt_dlp.downloader import get_suitable_downloader
from yt_dlp.downloader.external import Aria2cFD
from yt_dlp.postprocessor.common import PostProcessor as _PostProcessor
from yt_dlp.utils import DownloadError, determine_protocol


class QuickDownloadHttpResumePP(_PostProcessor):
    def _abort(self, message):
        self._downloader.report_error(message)
        raise DownloadError(message)

    def run(self, info):
        work = Path(os.environ['QD_HTTP_PARALLEL_WORK'])
        selected = [{**info, **track} for track in info.get('requested_formats') or [info]]
        direct = [track for track in selected if determine_protocol(track) in ('http', 'https')]
        error = os.environ.get('QD_HTTP_PARALLEL_ERROR')
        if error and any(track.get('impersonate') is None for track in direct):
            self._abort(error)
        # A sparse aria2 partial cannot be resumed as a contiguous native HTTP file.
        if any(work.glob('*.part.aria2')):
            if not direct or any(get_suitable_downloader(track, self._downloader.params) != Aria2cFD
                                 for track in direct):
                self._abort('此任务已有多连接下载的暂存数据，请恢复原选轨或调整下载选项后重新下载。')
        return [], info
