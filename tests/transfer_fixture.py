"""Serve paced, throttled, retry, and incomplete HLS transfers."""
from argparse import ArgumentParser
from functools import partial
from html import escape
from http.server import ThreadingHTTPServer
from json import dumps
from pathlib import Path
from shutil import copyfile
from socket import SO_SNDBUF, SOL_SOCKET
from struct import pack
from subprocess import run as run_process
from tempfile import TemporaryDirectory
from threading import Lock
from time import monotonic, sleep
from urllib.parse import parse_qs, urlencode, urlsplit

from media_fixture import MediaRequestHandler, media_files


def batch_merge_files(root: Path, port: int, ffmpeg: str = "ffmpeg") -> None:
    feed = ['<?xml version="1.0" encoding="UTF-8"?>', '<rss version="2.0"><channel>',
            '<title>QuickDownload batch merge fixture</title>',
            '<description>Two generated videos for testing playlist merge order.</description>',
            f'<link>http://127.0.0.1:{port}/batch-merge.xml</link>']
    for color, size, duration in (("blue", "320x180", "1.8"), ("red", "160x90", "1.2")):
        filename = f"batch-{color}.mp4"
        run_process(
            (ffmpeg, "-hide_banner", "-loglevel", "error", "-y",
             "-f", "lavfi", "-i", f"color={color}:size={size}:rate=25",
             "-f", "lavfi", "-i", "sine=frequency=440:sample_rate=44100",
             "-t", duration, "-c:v", "libx264", "-pix_fmt", "yuv420p", "-c:a", "aac",
             "-movflags", "+faststart", filename),
            cwd=root,
            check=True,
        )
        feed.append(
            f'<item><title>{color.title()} clip</title>'
            f'<enclosure url="http://127.0.0.1:{port}/{filename}" '
            f'length="{(root / filename).stat().st_size}" type="video/mp4"/></item>'
        )
    feed.append('</channel></rss>')
    (root / "batch-merge.xml").write_text("\n".join(feed), encoding="utf-8")


class TransferHandler(MediaRequestHandler):
    routes = {"inherited", "capped", "unlimited", "recovery", "disabled", "backoff", "socket-timeout",
              "paced", "paced-cut", "throttled", "bundle", "site-limit", "site-limit-always", "site-peer",
              "chunked", "chunked-unranged", "queue-interrupt", "parallel", "attachment-repair"}
    rate_routes = {"inherited", "capped", "unlimited", "parallel"}
    hls_routes = {"hls-skip", "hls-abort", "hls-resume-fragments"}
    runs = {}
    lock = Lock()

    def response(self, mime_type, text):
        body = text.encode()
        self.send_response(200)
        self.send_header("Content-Type", mime_type)
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    @staticmethod
    def record_attempt(counters):
        counters.setdefault("attemptTimes", []).append(monotonic())
        counters["attempts"] = len(counters["attemptTimes"])
        return counters["attempts"]

    def record_event(self, run, route, event):
        with self.lock:
            counters = self.runs.setdefault(run, {}).setdefault(route, {})
            counters.setdefault(event, []).append(monotonic())

    def do_GET(self):
        target = urlsplit(self.path)
        query = parse_qs(target.query)
        run = query.get("run", [""])[0]
        if target.path == "/transfer-stats":
            with self.lock:
                payload = dumps(self.runs.get(run, {}))
            self.response("application/json", payload)
            return
        if target.path in ("/probe-throttle.html", "/subscription-throttle.xml"):
            with self.lock:
                counters = self.runs.setdefault(run, {}).setdefault(target.path, {})
                attempt = self.record_attempt(counters)
            if attempt == (1 if target.path.endswith(".html") else 2):
                self.send_error(429, "Test site reached its rate limit")
                return
            self.path = "/page.html" if target.path.endswith(".html") else "/subscription.xml"
            super().do_GET()
            return
        if target.path == "/hls-throttle.m3u8":
            with self.lock:
                counters = self.runs.setdefault(run, {}).setdefault(target.path, {})
                attempt = self.record_attempt(counters)
            if attempt == 1:
                self.send_error(429, "Test site reached its rate limit")
                return
            self.path = f"/hls-discontinuity-master.m3u8?{target.query}"
            self.do_GET()
            return
        if target.path == "/hls-discontinuity-master.m3u8":
            track_params = {"run": run}
            if query.get("shift") == ["1"]:
                track_params["shift"] = "1"
            track_query = urlencode(track_params)
            self.response(
                "application/vnd.apple.mpegurl",
                '#EXTM3U\n#EXT-X-VERSION:3\n'
                f'#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID="audio",NAME="Main",DEFAULT=YES,AUTOSELECT=YES,URI="/hls-discontinuity-audio.m3u8?{track_query}"\n'
                '#EXT-X-STREAM-INF:BANDWIDTH=1200000,RESOLUTION=640x360,CODECS="avc1.64001f,mp4a.40.2",AUDIO="audio"\n'
                f'/hls-discontinuity-video.m3u8?{track_query}\n',
            )
            return
        discontinuity_track = {
            "/hls-discontinuity.m3u8": "live-stream",
            "/hls-discontinuity-audio.m3u8": "discontinuity-audio",
            "/hls-discontinuity-video.m3u8": "discontinuity-video",
        }.get(target.path)
        if discontinuity_track:
            segment_query = urlencode({"run": run, "case": "hls-discontinuity"})
            source = (Path(self.directory) / "live-vod.m3u8").read_text().splitlines()
            manifest = []
            segment = 0
            boundary = 3 if discontinuity_track == "discontinuity-audio" and query.get("shift") == ["1"] else 2
            for line in source:
                if line.startswith("#EXTINF"):
                    if segment == 0 and query.get("sequence") == ["1"]:
                        manifest.append("#EXT-X-DISCONTINUITY-SEQUENCE:1")
                    if segment == 0 and query.get("fallback") == ["1"]:
                        # Immediately reset to clear media. The native downloader still
                        # sees the unsupported method and delegates to FFmpeg.
                        manifest.extend(('#EXT-X-KEY:METHOD=SAMPLE-AES,URI="/unused-key"', '#EXT-X-KEY:METHOD=NONE'))
                    if segment == boundary:
                        manifest.append("#EXT-X-DISCONTINUITY")
                if line and not line.startswith("#"):
                    line = f"/{discontinuity_track}{segment}.ts?{segment_query}"
                    segment += 1
                manifest.append(line)
            self.response("application/vnd.apple.mpegurl", "\n".join(manifest) + "\n")
            return
        if target.path == "/hls-backend-master.m3u8":
            track_query = urlencode({"run": run})
            self.response(
                "application/vnd.apple.mpegurl",
                '#EXTM3U\n#EXT-X-VERSION:3\n'
                f'#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID="audio",NAME="Main",DEFAULT=YES,AUTOSELECT=YES,URI="/hls-backend-audio.m3u8?{track_query}"\n'
                '#EXT-X-STREAM-INF:BANDWIDTH=1200000,RESOLUTION=640x360,CODECS="avc1.64001f,mp4a.40.2",AUDIO="audio"\n'
                f'/hls-backend-video.m3u8?{track_query}\n',
            )
            return
        backend_playlist = {
            "/hls-backend.m3u8": "live-vod.m3u8",
            "/hls-backend-audio.m3u8": "audio.m3u8",
            "/hls-backend-video.m3u8": "video.m3u8",
        }.get(target.path)
        if backend_playlist:
            segment_params = {"run": run, "case": "hls-backend"}
            if target.path == "/hls-backend.m3u8" and query.get("reject") == ["native"]:
                segment_params["reject"] = "native"
            segment_query = urlencode(segment_params)
            lines = (Path(self.directory) / backend_playlist).read_text().splitlines()
            manifest = "\n".join(
                line if line.startswith("#") else f"/{line}?{segment_query}" for line in lines
            )
            self.response("application/vnd.apple.mpegurl", manifest + "\n")
            return
        if target.path == "/paced.m3u8":
            self.record_event(run, "paced", "manifestTimes")
            segment_query = urlencode({"run": run, "case": "paced"})
            lines = (Path(self.directory) / "live-vod.m3u8").read_text().splitlines()
            manifest = "\n".join(
                line if line.startswith("#") else f"/{line}?{segment_query}" for line in lines
            )
            self.response("application/vnd.apple.mpegurl", manifest + "\n")
            return
        if target.path == "/fixture.vtt" and query.get("case") == ["paced"]:
            self.record_event(run, "paced", "subtitleTimes")
        if target.path.startswith("/transfer-") and target.path.endswith(".m3u8"):
            route = target.path.removeprefix("/transfer-").removesuffix(".m3u8")
            if route not in self.hls_routes:
                self.send_error(404)
                return
            segment_query = urlencode({"run": run, "case": route})
            lines = (Path(self.directory) / "live-vod.m3u8").read_text().splitlines()
            manifest = "\n".join(
                line if line.startswith("#") else f"/{line}?{segment_query}" for line in lines
            )
            self.response("application/vnd.apple.mpegurl", manifest + "\n")
            return
        if target.path.startswith("/transfer-") and target.path.endswith(".html"):
            route = target.path.removeprefix("/transfer-").removesuffix(".html")
            if route not in self.routes:
                self.send_error(404)
                return
            if route in ("paced", "paced-cut", "throttled", "site-peer"):
                self.record_event(run, route, "pageTimes")
            media_query = escape(urlencode({"run": run, "case": route}), quote=True)
            filename = "rate-fixture.mp4" if route in self.rate_routes else "fixture.mp4"
            if route == "attachment-repair":
                self.response(
                    "text/html; charset=utf-8",
                    "<!doctype html><title>Attachment repair fixture</title>"
                    '<meta property="og:description" content="Attachment repair description.">'
                    f'<meta property="og:image" content="http://127.0.0.1:{self.server.server_port}/cover.jpg">'
                    f'<video poster="/cover.jpg"><source src="/{filename}?{media_query}" type="video/mp4">'
                    '<track kind="subtitles" default srclang="en" src="/fixture.vtt"></video>',
                )
                return
            if route == "paced":
                self.response(
                    "text/html; charset=utf-8",
                    "<!doctype html><title>Paced HLS transfer</title>"
                    f'<video><source src="/paced.m3u8?{media_query}" type="application/vnd.apple.mpegurl">'
                    f'<track kind="subtitles" default srclang="en" src="/fixture.vtt?{media_query}"></video>',
                )
                return
            self.response(
                "text/html; charset=utf-8",
                f"<!doctype html><title>Transfer {route}</title>"
                f'<video><source src="/{filename}?{media_query}" type="video/mp4"></video>',
            )
            return
        if target.path in ("/fixture.mp4", "/rate-fixture.mp4"):
            route = query.get("case", [""])[0]
            if route not in self.routes:
                self.send_error(404)
                return
            with self.lock:
                counters = self.runs.setdefault(run, {}).setdefault(route, {})
                attempt = self.record_attempt(counters)
                if route in ("throttled", "chunked", "chunked-unranged", "queue-interrupt", "parallel"):
                    counters.setdefault("ranges", []).append(self.headers.get("Range"))
            if route == "queue-interrupt" and attempt == 1:
                path = Path(self.directory) / "fixture.mp4"
                self.send_response(200)
                self.send_header("Content-Type", "video/mp4")
                self.send_header("Content-Length", str(path.stat().st_size))
                self.end_headers()
                with path.open("rb") as media:
                    self.wfile.write(media.read(96 * 1024))
                self.close_connection = True
                return
            if route == "queue-interrupt" and attempt == 2:
                self.send_error(503, "Transfer recovery pending")
                return
            if route == "chunked-unranged" and "Range" in self.headers:
                del self.headers["Range"]
            failures = 2 if route == "backoff" else int(route in ("recovery", "disabled"))
            if route == "site-limit-always" or (route == "site-limit" and attempt == 1):
                self.send_error(429, "Test site reached its rate limit")
                return
            if route == "site-limit":
                sleep(0.7)
            if attempt <= failures:
                self.send_error(503, "Transient fixture failure")
                return
            if route == "socket-timeout":
                sleep(2.5)
                try:
                    self.send_error(503, "Stalled fixture")
                except (BrokenPipeError, ConnectionResetError):
                    pass
                return
            self.transfer = counters
            self.throttle = route == "throttled" and attempt == 1
            # Let the sender feel the reader's rate instead of buffering the response.
            self.connection.setsockopt(SOL_SOCKET, SO_SNDBUF, 4096)
        if target.path.endswith(".ts") and query.get("case") == ["hls-backend"]:
            # Unlike yt-dlp's native fragment reader, FFmpeg's HTTP client asks for ICY metadata.
            using_ffmpeg = self.headers.get("Icy-Metadata") == "1"
            reader = "ffmpegSegmentTimes" if using_ffmpeg else "nativeSegmentTimes"
            self.record_event(run, "hls-backend", reader)
            if target.path.startswith("/audio"):
                self.record_event(run, "hls-backend", "audioSegmentTimes")
            if target.path.startswith("/video"):
                self.record_event(run, "hls-backend", "videoSegmentTimes")
            if not using_ffmpeg and target.path == "/live-stream2.ts" and query.get("reject") == ["native"]:
                self.send_error(404, "Native fragment fixture rejection")
                return
        if target.path.endswith(".ts") and query.get("case") == ["hls-discontinuity"]:
            downloader = "ffmpeg" if self.headers.get("Icy-Metadata") == "1" else "native"
            self.record_event(run, "hls-discontinuity", f"{downloader}:{target.path}")
        if target.path.startswith("/live-stream") and target.path.endswith(".ts"):
            route = query.get("case", [""])[0]
            if route == "paced":
                self.record_event(run, route, "segmentTimes")
            if route in self.hls_routes:
                index = target.path.removeprefix("/live-stream").removesuffix(".ts")
                with self.lock:
                    counters = self.runs.setdefault(run, {}).setdefault(route, {}).setdefault(index, {})
                    attempt = self.record_attempt(counters)
                missing_attempts = {"hls-skip": 2, "hls-resume-fragments": 1}.get(route)
                if index == "2" and (missing_attempts is None or attempt <= missing_attempts):
                    self.send_error(404, "Missing fixture fragment")
                    return
        super().do_GET()

    def copyfile(self, source, outputfile):
        if getattr(self, "throttle", False):
            try:
                while block := source.read(1024):
                    outputfile.write(block)
                    sleep(0.15)
            except (BrokenPipeError, ConnectionResetError):
                pass
            return
        started = monotonic()
        super().copyfile(source, outputfile)
        if hasattr(self, "transfer"):
            with self.lock:
                self.transfer["seconds"] = monotonic() - started


if __name__ == "__main__":
    parser = ArgumentParser(description=__doc__)
    parser.add_argument("--port", type=int, default=44582)
    port = parser.parse_args().port
    with TemporaryDirectory(prefix="quickdownload-transfer-fixture-") as directory:
        root = Path(directory)
        media_files(root, port)
        batch_merge_files(root, port)
        for segment in sorted(root.glob("live-stream*.ts")):
            index = segment.stem.removeprefix("live-stream")
            run_process(
                ("ffmpeg", "-hide_banner", "-loglevel", "error", "-y", "-copyts", "-i", segment.name,
                 "-map", "0:v:0", "-c", "copy", "-mpegts_copyts", "1", f"discontinuity-video{index}.ts",
                 "-map", "0:a:0", "-c", "copy", "-mpegts_copyts", "1", f"discontinuity-audio{index}.ts"),
                cwd=root,
                check=True,
            )
        rate_fixture = root / "rate-fixture.mp4"
        copyfile(root / "fixture.mp4", rate_fixture)
        # A legal MP4 free box makes the transfer larger than socket read-ahead.
        padding = bytes(4 * 1024 * 1024)
        with rate_fixture.open("ab") as media:
            media.write(pack(">I4s", len(padding) + 8, b"free"))
            media.write(padding)
        with ThreadingHTTPServer(("127.0.0.1", port), partial(TransferHandler, directory=directory)) as server:
            print(f"Serving QuickDownload transfer fixtures at http://127.0.0.1:{port}", flush=True)
            try:
                server.serve_forever()
            except KeyboardInterrupt:
                pass
