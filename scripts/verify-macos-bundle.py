"""Check the packaged app and the native architecture and deployment target of its tools."""

import argparse
import hashlib
import json
import plistlib
import re
import subprocess
from pathlib import Path

TARGET_ARCH = {'macos-arm64': 'arm64', 'macos-x64': 'x86_64'}
MACHO_MAGIC = {bytes.fromhex(value) for value in (
    'feedface', 'cefaedfe', 'feedfacf', 'cffaedfe', 'cafebabe', 'bebafeca', 'cafebabf', 'bfbafeca',
)}


def inspect(*arguments):
    result = subprocess.run(arguments, capture_output=True, text=True, check=False, timeout=30)
    if result.returncode:
        raise ValueError(result.stderr.strip() or f'{arguments[0]} exited with {result.returncode}')
    return result.stdout.strip()


def version(value):
    parts = tuple(map(int, value.split('.')))
    return (parts + (0, 0, 0))[:3]


def binary_minimum(path, architecture, app_minimum, *, executable=False):
    archs = inspect('xcrun', 'lipo', '-archs', str(path)).split()
    if (executable and archs != [architecture]) or architecture not in archs:
        raise ValueError(f'{path} has architecture {", ".join(archs)}. Expected {architecture}.')
    header = inspect('xcrun', 'vtool', '-arch', architecture, '-show-build', str(path))
    minimum = re.search(r'^\s*(?:minos|version)\s+(\d+(?:\.\d+){0,2})$', header, re.MULTILINE)
    if minimum is None:
        raise ValueError(f'Could not read the macOS deployment target of {path}')
    value = minimum.group(1)
    if version(value) > version(app_minimum):
        raise ValueError(f'{path} needs macOS {value}, newer than the app minimum {app_minimum}')
    return value


def tool_binaries(tools, assets):
    required = [tools / name for name in ('deno', 'ffmpeg', 'ffprobe', 'yt-dlp-runtime/yt-dlp', 'whisper-runtime/whisper-cli')]
    if (aria2 := next((asset for asset in assets if 'aria2_version' in asset), None)) is not None:
        runtime = tools / 'aria2-runtime'
        source = runtime / aria2['file']
        if hashlib.sha256(source.read_bytes()).hexdigest() != aria2['sha256']:
            raise ValueError(f'Unexpected aria2 source in the bundle: {source}')
        for name in ('COPYING', 'wslay-COPYING', 'BUILD.txt'):
            if not (runtime / name).is_file():
                raise ValueError(f'Missing aria2 source or build notice: {runtime / name}')
        required.append(runtime / 'aria2c')
    for path in required:
        if not path.is_file():
            raise ValueError(f'Missing bundle tool: {path}')
        yield path
    internal = tools / 'yt-dlp-runtime' / '_internal'
    if not internal.is_dir():
        raise ValueError(f'Missing yt-dlp runtime libraries: {internal}')
    for path in sorted(internal.rglob('*')):
        if path.is_file():
            with path.open('rb') as stream:
                if stream.read(4) in MACHO_MAGIC:
                    yield path


def verify(app, target, release):
    architecture = TARGET_ARCH[target]
    contents = app / 'Contents'
    with (contents / 'Info.plist').open('rb') as stream:
        info = plistlib.load(stream)
    if info['CFBundleShortVersionString'] != release or info['CFBundleIdentifier'] != 'com.quickdownload.desktop':
        raise ValueError('Unexpected app version or bundle identifier')
    executable = contents / 'MacOS' / info['CFBundleExecutable']
    app_minimum = info['LSMinimumSystemVersion']
    executable_minimum = binary_minimum(executable, architecture, app_minimum, executable=True)
    resources = contents / 'Resources' / 'tools'
    manifest = json.loads((resources / 'tool-versions.json').read_text(encoding='utf-8'))
    if manifest['target'] != target:
        raise ValueError(f'Unexpected tool target in bundle: {manifest["target"]}')
    for asset in manifest['assets']:
        if 'install' in asset:
            path = resources / asset['install']
            if hashlib.sha256(path.read_bytes()).hexdigest() != asset['sha256']:
                raise ValueError(f'Unexpected resource in the bundle: {path}')
    tool_minimums = {
        path.relative_to(resources).as_posix(): binary_minimum(path, architecture, app_minimum)
        for path in tool_binaries(resources, manifest['assets'])
    }
    if not any(name.startswith('yt-dlp-runtime/_internal/') for name in tool_minimums):
        raise ValueError('The bundled yt-dlp runtime contains no Mach-O libraries')
    inspect('codesign', '--verify', '--deep', '--strict', str(app))
    return {
        'app': str(app),
        'target': target,
        'version': release,
        'minimumMacOS': app_minimum,
        'executableMinimumMacOS': executable_minimum,
        'toolMachOFilesChecked': len(tool_minimums),
        'highestToolMinimumMacOS': max(tool_minimums.values(), key=version),
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('app', type=Path)
    parser.add_argument('--target', choices=TARGET_ARCH, required=True)
    parser.add_argument('--version', required=True)
    args = parser.parse_args()
    try:
        report = verify(args.app, args.target, args.version)
    except (ValueError, OSError, KeyError, subprocess.SubprocessError, plistlib.InvalidFileException) as error:
        parser.exit(1, f'Mac bundle verification failed: {error}\n')
    print(json.dumps(report, indent=2, ensure_ascii=False))


if __name__ == '__main__':
    main()
