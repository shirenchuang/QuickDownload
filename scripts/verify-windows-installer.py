#!/usr/bin/env python3
"""Verify a QuickDownload NSIS payload against the linked app and staged tools."""

import argparse
import hashlib
import json
import re
import shutil
import struct
import subprocess
import sys
from pathlib import Path
from tempfile import TemporaryDirectory


TAURI_MARKER = b'__TAURI_BUNDLE_TYPE_VAR_UNK'
TAURI_NSIS_MARKER = b'__TAURI_BUNDLE_TYPE_VAR_NSS'
X64_PE = (0x8664, 0x20B)


def sha256(path):
    digest = hashlib.sha256()
    with path.open('rb') as stream:
        for block in iter(lambda: stream.read(1024 * 1024), b''):
            digest.update(block)
    return digest.hexdigest()


def pe_header(path):
    with path.open('rb') as stream:
        if stream.read(2) != b'MZ':
            raise ValueError(f'{path.name} has no DOS header')
        stream.seek(0x3C)
        offset = int.from_bytes(stream.read(4), 'little')
        stream.seek(offset)
        if stream.read(4) != b'PE\0\0':
            raise ValueError(f'{path.name} has no PE header')
        header = stream.read(90)
    if len(header) != 90:
        raise ValueError(f'{path.name} has a truncated PE header')
    machine, = struct.unpack_from('<H', header)
    magic, = struct.unpack_from('<H', header, 20)
    subsystem, = struct.unpack_from('<H', header, 88)
    return machine, magic, subsystem


def matches_app(source, installed):
    if installed == source:
        return True
    # Tauri marks the packaged copy with its NSIS bundle type when patching is enabled.
    return source.count(TAURI_MARKER) == 1 and installed == source.replace(TAURI_MARKER, TAURI_NSIS_MARKER, 1)


def run_7zip(binary, *args):
    result = subprocess.run([binary, *args], capture_output=True, encoding='utf-8', errors='replace')
    if result.returncode:
        raise ValueError((result.stderr or result.stdout).strip() or '7-Zip reported an error')
    return result.stdout


def verify(installer, app, tools, seven_zip, scratch_dir, exact_app=False):
    resources = {
        f'tools/{path.relative_to(tools).as_posix()}': path
        for path in tools.rglob('*') if path.is_file()
    }
    expected = {app.name: app, **resources}
    python_dlls = {name for name in resources if re.fullmatch(
        r'tools/yt-dlp-runtime/_internal/python\d{2,3}\.dll', name,
    )}
    if not python_dlls:
        raise ValueError('The staged yt-dlp runtime is missing its Python DLL')
    x64_files = {
        app.name, 'tools/deno.exe', 'tools/ffmpeg.exe', 'tools/ffprobe.exe', 'tools/whisper-runtime/whisper-cli.exe',
        'tools/yt-dlp-runtime/yt-dlp.exe', *python_dlls,
    }
    missing = x64_files - expected.keys()
    if missing:
        raise ValueError(f'Missing staged executables {sorted(missing)}')

    listing = run_7zip(seven_zip, 'l', '-tNSIS', '-slt', str(installer))
    archived = {line.removeprefix('Path = ').replace('\\', '/') for line in listing.splitlines()
                if line.startswith('Path = ')}
    missing = expected.keys() - archived
    if missing:
        raise ValueError(f'Missing installer payload files {sorted(missing)}')
    run_7zip(seven_zip, 't', '-tNSIS', str(installer))

    with TemporaryDirectory(prefix='verify-quickdownload-', dir=scratch_dir) as scratch:
        run_7zip(seven_zip, 'x', '-tNSIS', '-y', '-spd', f'-o{scratch}', str(installer), *expected)
        extracted = Path(scratch)
        linked = app.read_bytes()
        packaged = (extracted / app.name).read_bytes()
        if linked != packaged and (exact_app or not matches_app(linked, packaged)):
            raise ValueError('Installer app differs from the linked executable')
        for name, source in resources.items():
            if sha256(extracted / name) != sha256(source):
                raise ValueError(f'Checksum mismatch for {name}')
        for name in x64_files:
            if pe_header(extracted / name)[:2] != X64_PE:
                raise ValueError(f'{name} is not an x64 PE32+ executable')
        if pe_header(extracted / app.name)[2] != 2:
            raise ValueError('The app uses the console subsystem instead of the GUI subsystem')

    return {
        'installer': str(installer),
        'size': installer.stat().st_size,
        'sha256': sha256(installer),
        'format': 'NSIS',
        'installer_stub': pe_header(installer),
        'windows_payload': pe_header(app),
        'payload_assets_hash_matched': len(resources),
        'x64_pe_files_checked': sorted(x64_files),
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('installer', type=Path)
    parser.add_argument('--app', required=True, type=Path, help='Linked Windows app executable')
    parser.add_argument('--tools', required=True, type=Path, help='Windows resources used to build the installer')
    parser.add_argument('--seven-zip', default=shutil.which('7zz') or shutil.which('7z'))
    parser.add_argument('--scratch-dir', type=Path, help='Parent of the temporary extraction directory')
    parser.add_argument('--exact-app', action='store_true', help='Require an exact app match to preserve its signature')
    args = parser.parse_args()
    if not args.seven_zip:
        parser.error('7-Zip is required. Set --seven-zip to its executable path.')
    installer = args.installer.resolve()
    try:
        report = verify(installer, args.app.resolve(), args.tools.resolve(), args.seven_zip,
                        args.scratch_dir or installer.parent, args.exact_app)
    except (OSError, ValueError) as error:
        print(error, file=sys.stderr)
        return 1
    print(json.dumps(report, indent=2))
    return 0


if __name__ == '__main__':
    sys.exit(main())
