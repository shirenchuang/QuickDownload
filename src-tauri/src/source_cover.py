import os
import re
from hashlib import sha256

from yt_dlp.postprocessor.common import PostProcessor
from yt_dlp.utils import DownloadError


class QuickDownloadSourceCoverPP(PostProcessor):
    @staticmethod
    def signature(thumb):
        asset = re.split(r"[?#]", thumb.get("url") or "", maxsplit=1)[0]
        dimensions = [thumb.get(key) for key in ("width", "height")]
        key = "\n".join([asset] + [
            str(size) if type(size) is int and 1 <= size <= 32768 else "" for size in dimensions
        ])
        return sha256(key.encode()).hexdigest()

    def run(self, info):
        selected = os.environ["QD_SOURCE_COVER_ID"]
        matches = [thumb for thumb in info.get("thumbnails", []) if thumb.get("id") == selected]
        if len(matches) != 1 or self.signature(matches[0]) != os.environ["QD_SOURCE_COVER_SIGNATURE"]:
            message = os.environ["QD_SOURCE_COVER_UNAVAILABLE"]
            self._downloader.report_error(message)
            raise DownloadError(message)
        cover = matches[0]
        info["thumbnails"] = [cover]
        info["thumbnail"] = cover["url"]
        return [], info
