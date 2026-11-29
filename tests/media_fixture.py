"""Serve deterministic video, split HLS streams, cover, and subtitles for the smoke test."""
from argparse import ArgumentParser
from functools import partial
from http.server import SimpleHTTPRequestHandler, ThreadingHTTPServer
from io import BytesIO
import json
from os import utime
from pathlib import Path
import re
from shutil import copyfile
from subprocess import run
from tempfile import TemporaryDirectory
from time import monotonic
from xml.etree import ElementTree


def encode_fixture(root: Path, program, *args: str) -> None:
    run((program, "-hide_banner", "-loglevel", "error", "-y", *args), cwd=root, check=True)


def smooth_audio_channel_fixture(root: Path, ffmpeg) -> None:
    ffmpeg("-i", "fixture.mp4", "-f", "lavfi", "-i", "anullsrc=r=44100:cl=5.1",
           "-t", "2", "-map", "0:v:0", "-map", "0:a:0", "-map", "1:a:0",
           "-c:v", "copy", "-c:a", "aac", "-ac:a:0", "2",
           "-f", "smoothstreaming", "channel-tracks")
    streams = root / "channel-tracks"
    manifest = ElementTree.parse(streams / "Manifest")
    parent = manifest.getroot()
    for stream in list(parent):
        kind = stream.attrib["Type"]
        for quality in stream.findall("QualityLevel"):
            # FFmpeg omits the first time from the manifest but adds it to the fragment name.
            folder = streams / f'QualityLevels({quality.attrib["Bitrate"]})'
            fragment, = folder.glob("Fragments(*)")
            fragment.rename(folder / f"Fragments({kind}=0)")
            if kind == "audio":
                stream.remove(quality)
                attributes = {**stream.attrib, "QualityLevels": "1"}
                attributes["Language"] = {"2": "en", "6": "fr"}[quality.attrib["Channels"]]
                track = ElementTree.SubElement(parent, "StreamIndex", attributes)
                track.append(quality)
                track.extend(stream.findall("c"))
        if kind == "audio":
            parent.remove(stream)
    manifest.write(streams / "audio-channels.xml", encoding="utf-8", xml_declaration=True)


def smoke_media_files(root: Path, port: int, ffmpeg_program="ffmpeg") -> None:
    """Generate the MP4, split HLS, cover and subtitles used in the core smoke tests."""
    ffmpeg = partial(encode_fixture, root, ffmpeg_program)
    ffmpeg(
        "-f", "lavfi", "-i", "testsrc2=size=640x360:rate=25",
        "-f", "lavfi", "-i", "sine=frequency=440:sample_rate=44100",
        "-t", "12", "-c:v", "libx264", "-preset", "fast", "-pix_fmt", "yuv420p",
        "-c:a", "aac", "-movflags", "+faststart", "fixture.mp4",
    )
    smooth_audio_channel_fixture(root, ffmpeg)
    for codec, size in (("vp9", "1280:720"), ("vp8", "1920:1080")):
        audio = ("-an",) if codec == "vp9" else ("-c:a", "libopus")
        ffmpeg("-i", "fixture.mp4", "-t", "1", "-vf", f"scale={size},fps=5",
               "-c:v", "libvpx-vp9" if codec == "vp9" else "libvpx",
               "-deadline", "realtime", "-cpu-used", "7", *audio, f"quality-{codec}.webm")
    ffmpeg("-i", "fixture.mp4", "-t", "1", "-vn", "-c:a", "libopus", "quality-audio.webm")
    variants = ''.join(
        f'<AdaptationSet mimeType="video/{container}">'
        f'<Representation id="quality-{id_}" bandwidth="{bandwidth}" width="{width}" height="{height}" '
        f'codecs="{codecs}"><BaseURL>{file}</BaseURL></Representation></AdaptationSet>'
        for id_, container, bandwidth, width, height, codecs, file in (
            ("mp4", "mp4", 700000, 640, 360, "avc1.64001e,mp4a.40.2", "fixture.mp4"),
            ("vp9", "webm", 900000, 1280, 720, "vp09.00.30.08", "quality-vp9.webm"),
            ("vp8", "webm", 1200000, 1920, 1080, "vp8,opus", "quality-vp8.webm"),
        )
    )
    (root / "quality-choices.mpd").write_text(
        '<MPD xmlns="urn:mpeg:dash:schema:mpd:2011" type="static" '
        'profiles="urn:mpeg:dash:profile:isoff-on-demand:2011" minBufferTime="PT1S" '
        f'mediaPresentationDuration="PT12S"><Period>{variants}'
        '<AdaptationSet mimeType="audio/webm"><Representation id="quality-audio" '
        'bandwidth="100000" codecs="opus"><BaseURL>quality-audio.webm</BaseURL>'
        '</Representation></AdaptationSet></Period></MPD>\n', encoding="utf-8",
    )
    geometry = {}
    for name, width, height in (("lower", 540, 960), ("wide", 1280, 720),
                                ("portrait", 1080, 1920), ("over", 1440, 2560),
                                ("over-wide", 1620, 2400), ("square", 360, 360)):
        file = f"geometry-{name}.mp4"
        ffmpeg("-i", "fixture.mp4", "-t", "1", "-vf", f"scale={width}:{height},fps=5",
               "-an", "-c:v", "libx264", "-preset", "ultrafast", "-movflags", "+faststart", file)
        geometry[name] = (f'<AdaptationSet mimeType="video/mp4">'
                          f'<Representation id="geometry-{name}" bandwidth="800000" width="{width}" height="{height}" '
                          f'codecs="avc1.64001f"><BaseURL>{file}</BaseURL></Representation></AdaptationSet>')
    ffmpeg("-i", "fixture.mp4", "-t", "1", "-vn", "-c:a", "copy", "geometry-audio.m4a")
    ffmpeg("-i", "fixture.mp4", "-t", "1", "-vn", "-c:a", "aac", "-f", "adts", "audio-adts.aac")
    for name, tracks in (("choices", ("lower", "wide", "portrait", "over")),
                         ("over", ("over", "over-wide")), ("portrait", ("portrait",)), ("square", ("square",))):
        variants = "".join(geometry[track] for track in tracks)
        (root / f"geometry-{name}.mpd").write_text(
            '<MPD xmlns="urn:mpeg:dash:schema:mpd:2011" type="static" '
            'profiles="urn:mpeg:dash:profile:isoff-on-demand:2011" minBufferTime="PT1S" '
            f'mediaPresentationDuration="PT1S"><Period>{variants}'
            '<AdaptationSet mimeType="audio/mp4"><Representation id="geometry-audio" '
            'bandwidth="100000" codecs="mp4a.40.2"><BaseURL>geometry-audio.m4a</BaseURL>'
            '</Representation></AdaptationSet></Period></MPD>\n', encoding="utf-8",
        )
    probe_manifest = (root / "geometry-choices.mpd").read_text(encoding="utf-8")
    (root / "geometry-probe.mpd").write_text(
        probe_manifest.replace(">geometry-over.mp4<", ">geometry-unavailable.mp4<"), encoding="utf-8",
    )
    for stream, disable in (("video", "-an"), ("audio", "-vn")):
        ffmpeg("-i", "fixture.mp4", disable, "-c", "copy",
               "-f", "hls", "-hls_playlist_type", "vod", "-hls_time", "2", f"{stream}.m3u8")
    ffmpeg("-i", "fixture.mp4", "-t", "1", "-vf", "scale=1280:720", "-c:v", "libx264",
           "-preset", "ultrafast", "-c:a", "copy", "-f", "hls", "-hls_playlist_type", "vod", "audible-720.m3u8")
    (root / "silent-fallback.m3u8").write_text(
        '#EXTM3U\n#EXT-X-VERSION:3\n'
        '#EXT-X-STREAM-INF:BANDWIDTH=1000000,RESOLUTION=640x360,CODECS="avc1.64001f"\n'
        'video.m3u8\n'
        '#EXT-X-STREAM-INF:BANDWIDTH=2000000,RESOLUTION=1280x720,CODECS="avc1.64001f,mp4a.40.2"\n'
        'audible-720.m3u8\n', encoding="utf-8",
    )
    ffmpeg("-i", "fixture.mp4", "-frames:v", "1", "cover.jpg")
    ffmpeg("-i", "fixture.mp4", "-vf", "scale=320:180", "-frames:v", "1", "cover-sm.png")
    (root / "master.m3u8").write_text(
        '#EXTM3U\n#EXT-X-VERSION:3\n'
        '#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID="audio",NAME="Main",DEFAULT=YES,AUTOSELECT=YES,URI="audio.m3u8"\n'
        '#EXT-X-MEDIA:TYPE=SUBTITLES,GROUP-ID="subs",NAME="English",LANGUAGE="en",DEFAULT=YES,AUTOSELECT=YES,URI="subs.m3u8"\n'
        '#EXT-X-STREAM-INF:BANDWIDTH=1200000,RESOLUTION=640x360,CODECS="avc1.64001f,mp4a.40.2",AUDIO="audio",SUBTITLES="subs"\n'
        'video.m3u8\n', encoding="utf-8",
    )
    (root / "subs.m3u8").write_text(
        "#EXTM3U\n#EXT-X-TARGETDURATION:12\n#EXT-X-VERSION:3\n#EXT-X-MEDIA-SEQUENCE:0\n"
        "#EXTINF:12.000,\nfixture.vtt\n#EXT-X-ENDLIST\n", encoding="utf-8",
    )
    (root / "fixture.vtt").write_text(
        "WEBVTT\n\n00:00:00.000 --> 00:00:02.000\nQuickDownload test subtitle.\n", encoding="utf-8",
    )
    (root / "fixture-fr.vtt").write_text(
        "WEBVTT\n\n00:00:00.000 --> 00:00:02.000\nSous-titres de test.\n", encoding="utf-8",
    )
    (root / "page.html").write_text(
        '<!doctype html><title>QuickDownload local fixture</title>'
        '<meta property="og:title" content="QuickDownload local fixture">'
        '<meta property="og:description" content="Local test video with two streams.">'
        f'<meta property="og:image" content="http://127.0.0.1:{port}/cover.jpg">'
        '<video controls poster="/cover.jpg"><source src="/fixture.mp4" type="video/mp4">'
        '<track kind="subtitles" label="English" src="/fixture.vtt" srclang="en" default>'
        '<track kind="subtitles" label="French" src="/fixture-fr.vtt" srclang="fr"></video>',
        encoding="utf-8",
    )
    (root / "partial-subtitles.html").write_text(
        (root / "page.html").read_text(encoding="utf-8").replace(
            '<track kind="subtitles" label="French" src="/fixture-fr.vtt" srclang="fr">', ''
        ),
        encoding="utf-8",
    )
    selection_title = "QuickDownload selection fixture [Q&A] '访谈' + 正片"
    selection_metadata = {
        "@context": "https://schema.org",
        "@type": "VideoObject",
        "name": selection_title,
        "description": "会话附注。[A&B] '课程' + 原始访谈\n这是完整说明。",
        "author": {"@type": "Organization", "name": 'Studio A & B "原声"'},
        "contentUrl": f"http://127.0.0.1:{port}/fixture.mp4?selection=1",
        "duration": "PT12S",
        "interactionStatistic": [
            {"@type": "InteractionCounter", "interactionType": f"https://schema.org/{action}", "userInteractionCount": count}
            for action, count in [("WatchAction", 1200), ("LikeAction", 25), ("CommentAction", 7)]
        ],
    }
    (root / "page-selection.html").write_text(
        f'<!doctype html><title>{selection_title}</title>'
        f'<script type="application/ld+json">{json.dumps(selection_metadata)}</script>',
        encoding="utf-8",
    )
    (root / "caption-preview.html").write_text(
        '<!doctype html><title>Preview captions without media</title>'
        '<video><source src="/caption-preview-media.mp4" type="video/mp4">'
        '<track kind="subtitles" src="/fixture.vtt" srclang="en">'
        '<track kind="subtitles" src="/fixture-fr.vtt" srclang="fr"></video>',
        encoding="utf-8",
    )
    copyfile(root / "fixture.mp4", root / "playlist-first.mp4")
    copyfile(root / "fixture.mp4", root / "playlist-second.mp4")
    (root / "shortcut-playlist.xml").write_text(
        '<?xml version="1.0" encoding="UTF-8"?><rss version="2.0"><channel>'
        '<title>Shortcut playlist</title>'
        '<item><title>First</title>'
        f'<enclosure url="http://127.0.0.1:{port}/playlist-first.mp4?a=1&amp;b=%2b" type="video/mp4"/>'
        '</item><item><title>Second</title>'
        f'<enclosure url="http://127.0.0.1:{port}/playlist-second.mp4?a=1&amp;amp;literal=%25" type="video/mp4"/>'
        '</item></channel></rss>',
        encoding="utf-8",
    )
    episodes = ['<?xml version="1.0" encoding="UTF-8"?>',
                '<rss version="2.0" xmlns:itunes="http://www.itunes.com/dtds/podcast-1.0.dtd">',
                '<channel><title>QuickDownload subscription fixture</title>']
    for index in range(1, 126):
        title = {121: "访谈 较早", 122: "访谈 预告", 123: "访谈 短片",
                 124: "访谈 未注明日期", 125: "访谈 正片"}.get(index, f"旧档案 {index}")
        date = ("Sun, 21 May 2023 08:00:00 GMT" if index <= 121
                else "Mon, 20 May 2024 08:00:00 GMT")
        duration = 3 if index == 123 else 12
        episodes.append(f"<item><title>{title}</title>")
        if index != 124:
            episodes.append(f"<pubDate>{date}</pubDate>")
        if index == 125:
            episodes.append("<itunes:explicit>true</itunes:explicit>")
        if index == 124:
            episodes.append("<description>这段是预告</description>")
        if index in (122, 125):
            episodes.append("<description>幕后资料 [A&amp;B] '课程' + 完整说明</description>")
        episodes.extend((f"<itunes:duration>{duration}</itunes:duration>",
                         f'<enclosure url="http://127.0.0.1:{port}/fixture.mp4?episode={index}" type="video/mp4"/>',
                         "</item>"))
    episodes.append("</channel></rss>")
    (root / "subscription.xml").write_text("\n".join(episodes), encoding="utf-8")


def fragmented_vod_fixture(root: Path, ffmpeg_program="ffmpeg") -> None:
    encode_fixture(
        root, ffmpeg_program, "-i", "fixture.mp4", "-c:v", "libx264", "-preset", "ultrafast",
        "-g", "50", "-sc_threshold", "0", "-c:a", "copy", "-f", "hls", "-hls_time", "2",
        "-hls_list_size", "0", "-hls_segment_filename", "live-stream%d.ts", "live-vod.m3u8",
    )


def media_files(root: Path, port: int) -> None:
    smoke_media_files(root, port)
    ffmpeg = partial(encode_fixture, root, "ffmpeg")
    ffmpeg("-i", "fixture.mp4", "-map", "0", "-c", "copy", "original.mkv")
    ffmpeg("-i", "fixture.mp4", "-map", "0:a", "-c:a", "pcm_s16le", "original.wav")
    ffmpeg(
        "-i", "fixture.mp4", "-f", "lavfi", "-i", "sine=frequency=880:sample_rate=44100:duration=12",
        "-map", "0:v:0", "-map", "0:a:0", "-map", "1:a:0", "-c", "copy", "-c:a:1", "aac",
        "-metadata:s:a:0", "language=eng", "-metadata:s:a:1", "language=fra", "dual-audio.mkv",
    )
    ffmpeg("-i", "fixture.mp4", "-t", "2", "-c:v", "mpeg4", "-q:v", "4",
           "-c:a", "libmp3lame", "-movflags", "+faststart", "editing-source.mp4")
    copyfile(root / "editing-source.mp4", root / "archived-media.mp4")
    utime(root / "archived-media.mp4", (978307200, 978307200))
    ffmpeg("-i", "fixture.mp4", "-t", "1", "-vf", "scale=1280:720", "-c:v", "libx264",
           "-preset", "ultrafast", "-c:a", "copy", "-movflags", "+faststart", "plan-720.mp4")
    ffmpeg("-i", "fixture.mp4", "-t", "1", "-c", "copy",
           "-bsf:v", "h264_metadata=colour_primaries=9:transfer_characteristics=16:matrix_coefficients=9",
           "-movflags", "+write_colr", "hdr-tagged.mp4")
    (root / "plan-choices.smil").write_text(
        f'<smil><head><meta base="http://127.0.0.1:{port}/"/></head><body><switch>'
        f'<video src="fixture.mp4" width="640" height="360" system-bitrate="400000" '
        f'size="{(root / "fixture.mp4").stat().st_size}"/>'
        f'<video src="plan-720.mp4" width="1280" height="720" system-bitrate="800000" '
        f'size="{(root / "plan-720.mp4").stat().st_size}"/>'
        '</switch></body></smil>', encoding="utf-8",
    )
    ffmpeg("-i", "dual-audio.mkv", "-map", "0:a:1", "-c", "copy",
           "-f", "hls", "-hls_playlist_type", "vod", "-hls_time", "2", "audio-fr.m3u8")
    fragmented_vod_fixture(root)
    ffmpeg("-i", "fixture.mp4", "-map", "0:v:0", "-map", "0:a:0", "-c", "copy",
           "-f", "dash", "-seg_duration", "2", "-use_template", "1", "-use_timeline", "1",
           "-init_seg_name", "source-dash-$RepresentationID$-init.m4s",
           "-media_seg_name", "source-dash-$RepresentationID$-$Number%05d$.m4s", "source-dash.mpd")
    (root / "master-multi-audio.m3u8").write_text(
        '#EXTM3U\n#EXT-X-VERSION:3\n'
        '#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID="audio",NAME="English",LANGUAGE="en",DEFAULT=YES,AUTOSELECT=YES,URI="audio.m3u8"\n'
        '#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID="audio",NAME="French",LANGUAGE="fr",DEFAULT=NO,AUTOSELECT=YES,URI="audio-fr.m3u8"\n'
        '#EXT-X-STREAM-INF:BANDWIDTH=1200000,RESOLUTION=640x360,CODECS="avc1.64001f,mp4a.40.2",AUDIO="audio"\n'
        'video.m3u8\n', encoding="utf-8",
    )
    (root / "segment-removal.m3u8").write_text(
        (root / "master.m3u8").read_text(encoding="utf-8").replace('URI="subs.m3u8"', 'URI="segment-subs.m3u8"'),
        encoding="utf-8",
    )
    (root / "segment-subs.m3u8").write_text(
        "#EXTM3U\n#EXT-X-VERSION:3\n#EXT-X-TARGETDURATION:12\n"
        "#EXTINF:12.000,\nsegment-subs.vtt\n#EXT-X-ENDLIST\n", encoding="utf-8",
    )
    (root / "segment-subs.vtt").write_text(
        "WEBVTT\n\n00:00:00.250 --> 00:00:01.250\nKeep opening.\n\n"
        "00:00:03.250 --> 00:00:04.000\nRemove this cue.\n\n"
        "00:00:10.250 --> 00:00:11.000\nKeep ending.\n", encoding="utf-8",
    )
    ffmpeg("-i", "dual-audio.mkv", "-map", "0:v:0", "-map", "0:a:1", "-c", "copy",
           "-movflags", "+faststart", "muxed-fr.mp4")
    variants = ''.join(
        f'<AdaptationSet mimeType="video/mp4" lang="{language}">'
        f'<Representation id="muxed-{name}" bandwidth="800000" width="640" height="360" '
        'codecs="avc1.64001e,mp4a.40.2">'
        f'<BaseURL>{filename}</BaseURL></Representation></AdaptationSet>'
        for language, name, filename in (("en", "en", "fixture.mp4"), ("fr-CA", "fr", "muxed-fr.mp4"))
    )
    (root / "muxed-languages.mpd").write_text(
        '<MPD xmlns="urn:mpeg:dash:schema:mpd:2011" type="static" '
        'profiles="urn:mpeg:dash:profile:isoff-on-demand:2011" minBufferTime="PT1S" '
        f'mediaPresentationDuration="PT12S"><Period>{variants}</Period></MPD>\n', encoding="utf-8",
    )
    ffmpeg("-i", "fixture.mp4", "-t", "2", "-vf", "scale=1280:720", "-c:v", "libvpx-vp9",
           "-deadline", "realtime", "-cpu-used", "7", "-c:a", "libopus", "codec-vp9.webm")
    codec_variants = ''.join(
        f'<AdaptationSet mimeType="video/{container}" lang="{language}">'
        f'<Representation id="codec-{codec}" bandwidth="{bandwidth}" width="{width}" height="{height}" '
        f'codecs="{codecs}"><BaseURL>{filename}</BaseURL></Representation></AdaptationSet>'
        for codec, container, language, bandwidth, width, height, codecs, filename in (
            ("h264", "mp4", "fr", 800000, 640, 360, "avc1.64001e,mp4a.40.2", "muxed-fr.mp4"),
            ("vp9", "webm", "en", 1600000, 1280, 720, "vp09.00.30.08,opus", "codec-vp9.webm"),
        )
    )
    (root / "video-codecs.mpd").write_text(
        '<MPD xmlns="urn:mpeg:dash:schema:mpd:2011" type="static" '
        'profiles="urn:mpeg:dash:profile:isoff-on-demand:2011" minBufferTime="PT1S" '
        f'mediaPresentationDuration="PT12S"><Period>{codec_variants}</Period></MPD>\n', encoding="utf-8",
    )
    ffmpeg("-f", "lavfi", "-i", "testsrc2=size=320x180:rate=24:duration=2",
           "-f", "lavfi", "-i", "sine=frequency=440:duration=2", "-c:v", "libx264",
           "-pix_fmt", "yuv420p", "-vf", "setparams=color_primaries=bt709:color_trc=bt709:colorspace=bt709",
           "-c:a", "aac", "picture-sdr.mp4")
    ffmpeg("-f", "lavfi", "-i", "testsrc2=size=320x180:rate=60:duration=2",
           "-f", "lavfi", "-i", "sine=frequency=880:duration=2", "-c:v", "libvpx-vp9",
           "-profile:v", "2", "-deadline", "realtime", "-cpu-used", "8", "-vf",
           "format=yuv420p10le,setparams=color_primaries=bt2020:color_trc=smpte2084:colorspace=bt2020nc",
           "-c:a", "libopus", "picture-hdr.webm")
    (root / "video-picture.mpd").write_text(
        '<MPD xmlns="urn:mpeg:dash:schema:mpd:2011" type="static" '
        'profiles="urn:mpeg:dash:profile:isoff-on-demand:2011" minBufferTime="PT1S" mediaPresentationDuration="PT2S">'
        '<Period><AdaptationSet mimeType="video/mp4" lang="fr">'
        '<Representation id="picture-sdr" bandwidth="500000" width="320" height="180" frameRate="24" codecs="avc1.64001e,mp4a.40.2">'
        '<BaseURL>picture-sdr.mp4</BaseURL></Representation></AdaptationSet>'
        '<AdaptationSet mimeType="video/webm" lang="en">'
        '<Representation id="picture-hdr" bandwidth="900000" width="320" height="180" frameRate="60" codecs="vp9.2,opus">'
        '<BaseURL>picture-hdr.webm</BaseURL></Representation></AdaptationSet></Period></MPD>\n', encoding="utf-8",
    )
    (root / "fixture-native.ass").write_text(
        "[Script Info]\nScriptType: v4.00+\nPlayResX: 640\nPlayResY: 360\n"
        "\n[V4+ Styles]\nFormat: Name, Fontname, Fontsize, PrimaryColour, SecondaryColour, OutlineColour, "
        "BackColour, Bold, Italic, Underline, StrikeOut, ScaleX, ScaleY, Spacing, Angle, BorderStyle, "
        "Outline, Shadow, Alignment, MarginL, MarginR, MarginV, Encoding\n"
        "Style: Default,Arial,28,&H00FFFFFF,&H000000FF,&H00000000,&H00000000,0,0,0,0,100,100,0,0,1,2,0,2,12,12,12,1\n"
        "\n[Events]\nFormat: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text\n"
        "Dialogue: 0,0:00:01.50,0:00:06.00,Default,,0,0,0,,{\\i1}Styled cue, with commas.\n"
        "Dialogue: 0,0:00:07.00,0:00:10.00,Default,,0,0,0,,Outside the clip.\n", encoding="utf-8",
    )
    (root / "page-native.html").write_text(
        '<!doctype html><title>Native subtitle fixture</title>'
        '<video controls><source src="/fixture.mp4" type="video/mp4">'
        '<track kind="subtitles" label="English ASS" src="/fixture-native.ass" srclang="en" default>'
        '<track kind="subtitles" label="French WebVTT" src="/fixture-fr.vtt" srclang="fr"></video>',
        encoding="utf-8",
    )
    (root / "fixture-native.srt").write_text(
        "1\n00:00:01,000 --> 00:00:02,000\nEnglish SRT variant.\n", encoding="utf-8",
    )
    (root / "fixture-de.srt").write_text(
        "1\n00:00:01,000 --> 00:00:02,000\nNur als SRT.\n", encoding="utf-8",
    )
    (root / "page-subtitle-formats.html").write_text(
        '<!doctype html><title>Subtitle format variants</title>'
        '<video controls><source src="/fixture.mp4" type="video/mp4">'
        '<track kind="subtitles" label="English" src="/fixture-native.ass" srclang="en" default>'
        '<track kind="subtitles" label="English" src="/fixture-native.srt" srclang="en">'
        '<track kind="subtitles" label="English" src="/fixture.vtt" srclang="en">'
        '<track kind="subtitles" label="French" src="/fixture-fr.vtt" srclang="fr">'
        '<track kind="subtitles" label="German" src="/fixture-de.srt" srclang="de"></video>',
        encoding="utf-8",
    )
    (root / "playlist-125.vtt").write_text(
        "WEBVTT\n\n00:00:00.000 --> 00:00:02.000\nPlaylist item 125.\n", encoding="utf-8",
    )
    playlist = ['<!doctype html><title>QuickDownload local playlist</title>']
    for index in range(1, 126):
        subtitle = "/playlist-125.vtt" if index == 125 else "/fixture.vtt"
        playlist.append(
            f'<video><source src="/fixture.mp4?entry={index}" type="video/mp4">'
            f'<track kind="subtitles" src="{subtitle}" srclang="en" default></video>'
        )
    (root / "playlist.html").write_text("\n".join(playlist), encoding="utf-8")


class MediaRequestHandler(SimpleHTTPRequestHandler):
    remaining = None
    live_start = monotonic()

    def send_header(self, keyword, value):
        if keyword.lower() == "last-modified" and self.path.startswith("/fixture.mp4?recent="):
            return
        super().send_header(keyword, value)

    def send_head(self):
        self.remaining = None
        if self.path == "http://proxy-media.invalid/proxied-fixture.mp4":
            self.path = "/fixture.mp4"
        if self.path == "http://proxy-media.invalid/proxied-plan.mp4":
            self.path = "/playlist-second.mp4"
        if self.path in ("/header-protected.mp4", "/header-free.mp4"):
            referer = self.headers.get("Referer")
            agent = self.headers.get("User-Agent")
            if self.path == "/header-protected.mp4":
                allowed = referer == "https://media.example.test/lesson?id=42" and agent == "QuickDownload fixture/1.0"
            else:
                allowed = referer is None and agent != "QuickDownload fixture/1.0"
            if not allowed:
                self.send_error(403)
                return None
            self.path = "/fixture.mp4"
        if self.path == "/live.m3u8":
            sequence = (int(monotonic() - self.live_start) // 2)
            manifest = ["#EXTM3U", "#EXT-X-VERSION:3", "#EXT-X-TARGETDURATION:2",
                        f"#EXT-X-MEDIA-SEQUENCE:{sequence}"]
            for segment in range(sequence, sequence + 3):
                if segment > 0 and segment % 6 == 0:
                    manifest.append("#EXT-X-DISCONTINUITY")
                manifest.extend(("#EXTINF:2.000,", f"live-stream{segment % 6}.ts"))
            content = ("\n".join(manifest) + "\n").encode()
            self.send_response(200)
            self.send_header("Content-Type", "application/vnd.apple.mpegurl")
            self.send_header("Content-Length", str(len(content)))
            self.send_header("Cache-Control", "no-store")
            self.end_headers()
            return BytesIO(content)
        if self.path == "/playlist.html" and "playlist_fixture=allowed" not in self.headers.get("Cookie", ""):
            self.send_error(403)
            return None
        requested = self.headers.get("Range")
        filename = self.path.split("?", 1)[0]
        if not requested or filename not in ("/fixture.mp4", "/rate-fixture.mp4"):
            return super().send_head()
        path = Path(self.directory) / filename.lstrip("/")
        size = path.stat().st_size
        match = re.fullmatch(r"bytes=(\d+)-(\d*)", requested)
        if not match:
            self.send_error(416)
            return None
        start = int(match[1])
        end = min(int(match[2]) if match[2] else size - 1, size - 1)
        if start > end:
            self.send_error(416)
            return None
        stream = path.open("rb")
        stream.seek(start)
        self.remaining = end - start + 1
        self.send_response(206)
        self.send_header("Content-Type", "video/mp4")
        self.send_header("Accept-Ranges", "bytes")
        self.send_header("Content-Range", f"bytes {start}-{end}/{size}")
        self.send_header("Content-Length", str(self.remaining))
        self.end_headers()
        if start > 0:
            print(f"Reading {path.name} at byte {start}", flush=True)
        return stream

    def copyfile(self, source, outputfile):
        if self.remaining is None:
            return super().copyfile(source, outputfile)
        while self.remaining:
            data = source.read(min(65536, self.remaining))
            if not data:
                break
            outputfile.write(data)
            self.remaining -= len(data)


if __name__ == "__main__":
    arguments = ArgumentParser(description=__doc__)
    arguments.add_argument("--port", type=int, default=44581)
    arguments.add_argument("--speech", type=Path, help="Optional MP3 with synthetic speech")
    options = arguments.parse_args()
    port = options.port
    with TemporaryDirectory(prefix="quickdownload-fixture-") as folder:
        media_files(Path(folder), port)
        if options.speech:
            copyfile(options.speech, Path(folder) / "voice.mp3")
        handler = partial(MediaRequestHandler, directory=folder)
        with ThreadingHTTPServer(("127.0.0.1", port), handler) as server:
            print(f"Serving QuickDownload fixtures at http://127.0.0.1:{port}", flush=True)
            try:
                server.serve_forever()
            except KeyboardInterrupt:
                pass
