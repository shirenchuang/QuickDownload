import os
import re
from pathlib import Path

from yt_dlp.postprocessor.modify_chapters import ModifyChaptersPP as _ModifyChaptersPP
from yt_dlp.utils import prepend_extension


_CLOCK = r'(?:\d+:)?\d{2}:\d{2}[,.]\d{1,3}'
_CUE = re.compile(rf'^({_CLOCK})\s*-->\s*({_CLOCK})(.*)$')
_LRC = re.compile(r'\[(\d+:\d{2}\.\d{1,3})\]')


def _seconds(clock):
    total = 0.0
    for field in clock.replace(',', '.').split(':'):
        total = total * 60 + float(field)
    return total


def _clock(seconds, extension):
    millis = max(0, round(seconds * 1000))
    if extension in ('ass', 'lrc'):
        millis = ((millis + 5) // 10) * 10
    minutes, fraction = divmod(millis, 60_000)
    secs, millis = divmod(fraction, 1000)
    hours, mins = divmod(minutes, 60)
    if extension == 'ass':
        return f'{hours}:{mins:02}:{secs:02}.{millis // 10:02}'
    if extension == 'lrc':
        return f'{minutes:02}:{secs:02}.{millis // 10:02}'
    separator = ',' if extension == 'srt' else '.'
    return f'{hours:02}:{mins:02}:{secs:02}{separator}{millis:03}'


def _retime(source, suffix, cuts):
    def shifted(time):
        return time - sum(max(0, min(time, end) - start) for start, end in cuts)

    def cue_time(start, end):
        return _clock(shifted(_seconds(start)), suffix), _clock(shifted(_seconds(end)), suffix)

    if suffix == 'lrc':
        result, has_lyrics = [], False
        for line in source.splitlines():
            stamps = list(_LRC.finditer(line))
            if not stamps or stamps[0].start() != 0:
                result.append(line)
                continue
            kept = []
            text_start = 0
            for stamp in stamps:
                if stamp.start() != text_start:
                    break
                text_start = stamp.end()
                time = _seconds(stamp[1])
                if not any(start <= time < end for start, end in cuts):
                    kept.append(f'[{_clock(shifted(time), suffix)}]')
            if kept:
                has_lyrics = True
                result.append(''.join(kept) + line[text_start:])
        return '\n'.join(result) + '\n', has_lyrics

    if suffix == 'ass':
        result, events, timing, has_dialogue = [], False, None, False
        for line in source.splitlines():
            if line.startswith('['):
                events, timing = line.strip().lower() == '[events]', None
            header, _, contents = line.partition(':')
            if events and header.lower() == 'format':
                fields = [field.strip().lower() for field in contents.split(',')]
                if 'start' in fields and 'end' in fields:
                    timing = len(fields), fields.index('start'), fields.index('end')
            elif events and timing and header.lower() in ('dialogue', 'comment'):
                length, start, end = timing
                entries = contents.split(',', length - 1)
                if len(entries) == length:
                    entries[start], entries[end] = cue_time(entries[start], entries[end])
                    if entries[start] == entries[end]:
                        continue
                    has_dialogue |= header.lower() == 'dialogue'
                    line = f'{header}:' + ','.join(entries)
            result.append(line)
        return '\n'.join(result) + '\n', has_dialogue

    result, count = [], 0
    for block in re.split(r'\n[ \t]*\n', source.strip()):
        lines = block.splitlines()
        timed = [(index, _CUE.match(line)) for index, line in enumerate(lines[:2])]
        index, match = next(((index, match) for index, match in timed if match), (None, None))
        if match is None:
            if suffix == 'vtt':
                result.append('\n'.join(line for line in lines if not line.startswith('X-TIMESTAMP-MAP=')))
            continue
        start, end = cue_time(match[1], match[2])
        if start == end:
            continue
        count += 1
        identifier = [str(count)] if suffix == 'srt' else lines[:index]
        result.append('\n'.join(identifier + [f'{start} --> {end}{match[3]}'] + lines[index + 1:]))
    return '\n\n'.join(result) + '\n', count > 0


class QuickDownloadRemoveSegmentsPP(_ModifyChaptersPP):
    def __init__(self, downloader, ranges):
        # ModifyChaptersPP expects a hashable pair for each range. The CLI
        # currently builds lists and skips registering the processor for ranges alone.
        pairs = [tuple(map(float, interval.split('-'))) for interval in ranges.split(',')]
        super().__init__(downloader, remove_ranges=pairs, force_keyframes=True)

    def run(self, info):
        self._empty_captions = set()
        Path(os.environ['QD_SEGMENT_REMOVE_CHECKPOINT']).touch()
        files, info = super().run(info)
        subtitles = info.get('requested_subtitles') or {}
        for language, subtitle in list(subtitles.items()):
            path = subtitle.get('filepath')
            if path in self._empty_captions:
                subtitles.pop(language)
                files.append(path)
        return files, info

    def remove_chapters(self, filename, ranges_to_cut, concat_opts, force_keyframes=False):
        source = Path(filename)
        suffix = source.suffix.lstrip('.').lower()
        if force_keyframes or suffix not in ('srt', 'vtt', 'ass', 'lrc'):
            return super().remove_chapters(filename, ranges_to_cut, concat_opts, force_keyframes)
        cuts = [(entry['start_time'], entry['end_time']) for entry in ranges_to_cut]
        text, has_cues = _retime(source.read_text(encoding='utf-8-sig'), suffix, cuts)
        output = prepend_extension(filename, 'temp')
        Path(output).write_text(text, encoding='utf-8', newline='\n')
        if not has_cues:
            self._empty_captions.add(filename)
        return output
