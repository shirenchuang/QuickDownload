#!/usr/bin/env python3
"""Check the tagged release source and assemble an installer checksum list."""

import argparse
import hashlib
import json
import re
import subprocess
import tomllib
from pathlib import Path


ROOT = Path(__file__).resolve().parents[1]
VERSION = r'(?:0|[1-9][0-9]*)(?:\.(?:0|[1-9][0-9]*)){2}'


def git(*args):
    return subprocess.run(
        ['git', *args], cwd=ROOT, text=True, capture_output=True, check=True,
    ).stdout.strip()


def source(tag, base):
    if not re.fullmatch(f'v{VERSION}', tag):
        raise ValueError('Use a release tag in the form v0.191.0.')
    try:
        commit = git('rev-parse', '--verify', f'refs/tags/{tag}^{{commit}}')
    except subprocess.CalledProcessError:
        raise ValueError(f'Release tag {tag} was not found.') from None
    try:
        git('merge-base', '--is-ancestor', commit, base)
    except subprocess.CalledProcessError:
        raise ValueError(f'{tag} is outside the selected main branch history.') from None

    version = tag[1:]
    verify_version(commit, version)
    print(f'commit={commit}\nversion={version}')


def verify_version(commit, version):
    def read(path):
        return git('show', f'{commit}:{path}')

    lock = json.loads(read('package-lock.json'))
    cargo = tomllib.loads(read('src-tauri/Cargo.toml'))
    cargo_lock = tomllib.loads(read('src-tauri/Cargo.lock'))
    versions = {
        'package.json': json.loads(read('package.json'))['version'],
        'package-lock.json': lock['version'],
        'package-lock.json root package': lock['packages']['']['version'],
        'src-tauri/Cargo.toml': cargo['package']['version'],
        'src-tauri/Cargo.lock': next(
            package['version'] for package in cargo_lock['package']
            if package['name'] == cargo['package']['name']
        ),
        'src-tauri/tauri.conf.json': json.loads(read('src-tauri/tauri.conf.json'))['version'],
    }
    mismatches = [f'{file} has {value}' for file, value in versions.items() if value != version]
    if mismatches:
        raise ValueError(f'v{version} version mismatch: ' + ', '.join(mismatches))


def checksums(version, directory):
    if not re.fullmatch(VERSION, version):
        raise ValueError('Use a numeric release version.')
    names = (
        f'QuickDownload-{version}-macOS-arm64.dmg',
        f'QuickDownload-{version}-macOS-x64.dmg',
        f'QuickDownload_{version}_x64-setup.exe',
    )
    entries = {path.name: path for path in directory.iterdir()}
    missing = set(names) - entries.keys()
    unexpected = entries.keys() - set(names)
    if missing or unexpected:
        raise ValueError(f'Unexpected installer set. Missing {sorted(missing)}. Extra {sorted(unexpected)}.')
    hashes = []
    for name in names:
        installer = entries[name]
        if installer.is_symlink() or not installer.is_file() or not installer.stat().st_size:
            raise ValueError(f'{name} must be a nonempty installer file.')
        with installer.open('rb') as file:
            hashes.append(f'{hashlib.file_digest(file, "sha256").hexdigest()}  {name}\n')
    (directory / 'SHA256SUMS.txt').write_text(''.join(hashes), encoding='utf-8')


def preview_checksums(version, directory):
    commit = git('rev-parse', 'HEAD')
    verify_version(commit, version)
    checksums(version, directory)
    (directory / 'SOURCE-COMMIT.txt').write_text(f'{commit}\n', encoding='ascii')


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    commands = parser.add_subparsers(dest='command', required=True)
    inspect = commands.add_parser('source')
    inspect.add_argument('tag')
    inspect.add_argument('base')
    manifest = commands.add_parser('checksums')
    manifest.add_argument('version')
    manifest.add_argument('directory', type=Path)
    preview = commands.add_parser('preview')
    preview.add_argument('version')
    preview.add_argument('directory', type=Path)
    args = parser.parse_args()
    try:
        if args.command == 'source':
            source(args.tag, args.base)
        elif args.command == 'checksums':
            checksums(args.version, args.directory)
        else:
            preview_checksums(args.version, args.directory)
    except (KeyError, OSError, StopIteration, ValueError) as error:
        parser.exit(1, f'{error}\n')
    except subprocess.CalledProcessError:
        parser.exit(1, 'Unable to read the release configuration from the tagged commit.\n')


if __name__ == '__main__':
    main()
