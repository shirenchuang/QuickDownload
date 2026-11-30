from yt_dlp.postprocessor.common import PostProcessor


def is_storyboard(track):
    return track.get("ext") == "mhtml" or track.get("protocol") == "mhtml"


def dimensions(track):
    if track.get("vcodec") == "none" or is_storyboard(track):
        return None
    width, height = track.get("width"), track.get("height")
    if all(type(side) is int and 0 < side <= 0xFFFFFFFF for side in (width, height)):
        return width, height
    return None


class QuickDownloadVideoQualityPP(PostProcessor):
    def run(self, info):
        tracks = info.get("formats") or [info]
        # A reported side also bounds the short side when the other is missing.
        for track in tracks:
            track.pop("__quickdownload_short_edge", None)
            if track.get("vcodec") == "none" or track.get("ext") == "mhtml":
                continue
            sides = [track.get("width"), track.get("height")]
            valid = [side for side in sides if type(side) in (int, float) and side > 0]
            if valid:
                track["__quickdownload_short_edge"] = min(valid)
        info.pop("__quickdownload_orientation", None)
        info.pop("__quickdownload_source_resolution", None)
        best_confirmed = max(
            (min(size) for track in [*tracks, info] if (size := dimensions(track))),
            default=None,
        )
        if best_confirmed is not None:
            info["__quickdownload_source_resolution"] = best_confirmed
        size = dimensions(info) or next(
            (size for track in reversed(tracks) if (size := dimensions(track))), None
        )
        if size:
            width, height = size
            if width == height:
                direction = "square"
            else:
                direction = "portrait" if width < height else "landscape"
            info["__quickdownload_orientation"] = direction
        else:
            media = [track for track in tracks if not is_storyboard(track)]
            if media and all(track.get("vcodec") == "none" for track in media):
                info["__quickdownload_orientation"] = "audioOnly"
        return [], info
