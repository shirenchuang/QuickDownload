#!/usr/bin/env python3
"""Check release source, create installer checksums, and publish verified previews."""

import argparse
import hashlib
import json
import re
import subprocess
import tempfile
import tomllib
from pathlib import Path


ROOT = Path(__file__).resolve().parents[1]
VERSION = r'(?:0|[1-9][0-9]*)(?:\.(?:0|[1-9][0-9]*)){2}'
REPOSITORY = 'shirenchuang/QuickDownload'
MANIFESTS = ('SHA256SUMS.txt', 'SOURCE-COMMIT.txt')


def git(*args):
    return subprocess.run(
        ['git', *args], cwd=ROOT, text=True, capture_output=True, check=True,
    ).stdout.strip()


def github(path):
    return json.loads(subprocess.check_output(
        ['gh', 'api', f'repos/{REPOSITORY}/{path}'], text=True,
    ))


def release_source(tag, base):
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
    return commit, version


def source(tag, base):
    commit, version = release_source(tag, base)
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


def installer_names(version):
    if not re.fullmatch(VERSION, version):
        raise ValueError('Use a numeric release version.')
    return (
        f'QuickDownload-{version}-macOS-arm64.dmg',
        f'QuickDownload-{version}-macOS-x64.dmg',
        f'QuickDownload_{version}_x64-setup.exe',
    )


def package_files(directory, names):
    entries = {path.name: path for path in directory.iterdir()}
    missing = set(names) - entries.keys()
    unexpected = entries.keys() - set(names)
    if missing or unexpected:
        raise ValueError(f'Unexpected installer set. Missing {sorted(missing)}. Extra {sorted(unexpected)}.')
    for path in entries.values():
        if path.is_symlink() or not path.is_file() or not path.stat().st_size:
            raise ValueError(f'{path.name} must be a nonempty regular file.')
    return entries


def digest(path):
    with path.open('rb') as file:
        return hashlib.file_digest(file, 'sha256').hexdigest()


def checksum_text(hashes):
    return ''.join(f'{value}  {name}\n' for name, value in hashes.items())


def checksums(version, directory):
    names = installer_names(version)
    files = package_files(directory, names)
    hashes = {name: digest(files[name]) for name in names}
    (directory / 'SHA256SUMS.txt').write_text(checksum_text(hashes), encoding='utf-8')


def preview_checksums(version, directory):
    commit = git('rev-parse', 'HEAD')
    verify_version(commit, version)
    checksums(version, directory)
    (directory / 'SOURCE-COMMIT.txt').write_text(f'{commit}\n', encoding='ascii')


def public_preview(tag, directory):
    commit, version = release_source(tag, 'origin/main')
    names = installer_names(version)
    files = package_files(directory, names + MANIFESTS)
    hashes = {name: digest(files[name]) for name in names}
    if files['SHA256SUMS.txt'].read_text(encoding='utf-8') != checksum_text(hashes):
        raise ValueError('Local installers do not match SHA256SUMS.txt.')
    if files['SOURCE-COMMIT.txt'].read_text(encoding='ascii') != f'{commit}\n':
        raise ValueError('SOURCE-COMMIT.txt does not match the release tag.')
    hashes.update({name: digest(files[name]) for name in MANIFESTS})

    ref = github(f'git/ref/tags/{tag}')['object']
    if ref['type'] != 'commit' or ref['sha'] != commit:
        raise ValueError(f'The published tag {tag} does not match {commit}.')

    def verify_release(require_manifests=True):
        release = github(f'releases/tags/{tag}')
        if release['draft'] or not release['prerelease'] or release['target_commitish'] != commit:
            raise ValueError(f'{tag} must be a published preview of {commit}.')
        assets = {}
        for asset in release['assets']:
            name = asset['name']
            if name not in hashes:
                continue
            if (asset['state'] != 'uploaded'
                    or asset.get('digest') != f'sha256:{hashes[name]}'
                    or asset['size'] != files[name].stat().st_size):
                raise ValueError(f'{name} differs from the verified local file.')
            assets[name] = asset['browser_download_url']
        if require_manifests and any(name not in assets for name in MANIFESTS):
            raise ValueError('GitHub has not confirmed both checksum and source manifests.')
        return assets

    def upload_missing(group, present):
        missing = [str(files[name].resolve()) for name in group if name not in present]
        if missing:
            subprocess.run(['gh', 'release', 'upload', tag, *missing, '--repo', REPOSITORY], check=True)

    upload_missing(MANIFESTS, verify_release(require_manifests=False))
    present = verify_release()
    upload_missing(names, present)
    published = verify_release()
    for name in names:
        url = f'https://github.com/{REPOSITORY}/releases/download/{tag}/{name}'
        if published.get(name) != url:
            raise ValueError(f'GitHub has not published {name}.')
        with files[name].open('rb') as file:
            prefix = file.read(4096)
        start = subprocess.check_output([
            'curl', '-q', '--fail', '--silent', '--show-error', '--location',
            '--proto', '=https', '--proto-redir', '=https', '--max-time', '45',
            '--range', f'0-{len(prefix) - 1}', '--max-filesize', str(len(prefix)), url,
        ])
        if start != prefix:
            raise ValueError(f'Public download for {name} returned unexpected bytes.')
        print(url)


def public_preview_run(tag, run_id):
    if not re.fullmatch(r'[1-9][0-9]{0,19}', run_id):
        raise ValueError('Use the numeric Desktop installers run ID.')
    commit, version = release_source(tag, 'origin/main')
    run = github(f'actions/runs/{run_id}')
    if (str(run['id']) != run_id
            or run['path'] != '.github/workflows/desktop-build.yml'
            or run['status'] != 'completed'
            or run['conclusion'] != 'success'
            or run['head_sha'] != commit):
        raise ValueError('Use a successful Desktop installers run for the tagged source commit.')

    artifacts = dict(zip(
        ('QuickDownload-macos-arm64', 'QuickDownload-macos-x64', 'QuickDownload-windows-x64'),
        ((name,) for name in installer_names(version)),
        strict=True,
    ))
    artifacts['QuickDownload-preview-checksums'] = MANIFESTS
    with tempfile.TemporaryDirectory(prefix='quickdownload-preview-') as scratch:
        download_root = Path(scratch)
        download = ['gh', 'run', 'download', run_id, '--repo', REPOSITORY, '--dir', scratch]
        for name in artifacts:
            download.extend(('--name', name))
        subprocess.run(download, check=True)
        verified = download_root / 'installers'
        verified.mkdir()
        for artifact, names in artifacts.items():
            directory = download_root / artifact
            files = package_files(directory, names)
            for name in names:
                files[name].rename(verified / name)
        public_preview(tag, verified)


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
    publish = commands.add_parser('public-preview')
    publish.add_argument('tag')
    publish.add_argument('directory', type=Path)
    publish_run = commands.add_parser('public-preview-run')
    publish_run.add_argument('tag')
    publish_run.add_argument('run_id')
    args = parser.parse_args()
    try:
        if args.command == 'source':
            source(args.tag, args.base)
        elif args.command == 'checksums':
            checksums(args.version, args.directory)
        elif args.command == 'preview':
            preview_checksums(args.version, args.directory)
        elif args.command == 'public-preview':
            public_preview(args.tag, args.directory)
        else:
            public_preview_run(args.tag, args.run_id)
    except (KeyError, OSError, StopIteration, ValueError) as error:
        parser.exit(1, f'{error}\n')
    except subprocess.CalledProcessError:
        parser.exit(1, 'Unable to read or update the release. Review the command output before retrying.\n')


if __name__ == '__main__':
    main()
