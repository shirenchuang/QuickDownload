from yt_dlp.postprocessor.common import PostProcessor


class QuickDownloadVideoQualityPP(PostProcessor):
    def run(self, info):
        # A reported side also bounds the short side when the other is missing.
        for track in info.get("formats") or [info]:
            track.pop("__quickdownload_short_edge", None)
            if track.get("vcodec") == "none" or track.get("ext") == "mhtml":
                continue
            sides = [track.get("width"), track.get("height")]
            valid = [side for side in sides if type(side) in (int, float) and side > 0]
            if valid:
                track["__quickdownload_short_edge"] = min(valid)
        return [], info
