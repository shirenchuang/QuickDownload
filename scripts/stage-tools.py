"""Stage the pinned download and transcription tools for Tauri."""

import argparse
import hashlib
import json
import os
import platform
import shlex
import shutil
import stat
import subprocess
import sys
import tarfile
import tempfile
import time
import urllib.error
import urllib.request
import zipfile
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path, PurePosixPath

SCRIPTS = Path(__file__).resolve().parent
BUNDLE = SCRIPTS.parent / 'src-tauri' / 'bundled'
YT_DLP_RUNTIME = 'yt-dlp-runtime'
WHISPER_RUNTIME = 'whisper-runtime'
ARIA2_RUNTIME = 'aria2-runtime'
BUFFER_SIZE = 1024 * 1024


def host_target():
    machine = platform.machine().lower()
    if sys.platform == 'darwin' and machine in ('arm64', 'aarch64'):
        return 'macos-arm64'
    if sys.platform == 'darwin' and machine == 'x86_64':
        return 'macos-x64'
    if sys.platform == 'win32' and machine in ('amd64', 'x86_64'):
        return 'windows-x64'
    raise ValueError('The supported packaging targets are macOS arm64, macOS x64, and Windows x64.')


def sha256(path):
    digest = hashlib.sha256()
    with path.open('rb') as stream:
        for block in iter(lambda: stream.read(BUFFER_SIZE), b''):
            digest.update(block)
    return digest.hexdigest()


def download(asset, archives):
    cached = archives / asset['file']
    if cached.is_file() and sha256(cached) == asset['sha256']:
        print(f"Verified {asset['file']} from cache", flush=True)
        return cached

    print(f"Downloading {asset['file']}", flush=True)
    request = urllib.request.Request(asset['url'], headers={'User-Agent': 'QuickDownload build tools'})
    for attempt in range(3):
        try:
            with tempfile.NamedTemporaryFile(dir=archives, delete=False) as output:
                temporary = Path(output.name)
            try:
                with urllib.request.urlopen(request, timeout=60) as response, temporary.open('wb') as output:
                    shutil.copyfileobj(response, output, BUFFER_SIZE)
                if sha256(temporary) != asset['sha256']:
                    raise ValueError(f"SHA-256 mismatch for {asset['url']}")
                temporary.replace(cached)
            finally:
                temporary.unlink(missing_ok=True)
            return cached
        except (urllib.error.URLError, OSError):
            if attempt == 2:
                raise
            time.sleep(2 ** attempt)
    raise RuntimeError('The download retry loop exited without a result')


def unpack_source(path, working, root):
    working.mkdir()
    with tarfile.open(path, 'r:*') as archive:
        members = archive.getmembers()
        for member in members:
            relative = PurePosixPath(member.name)
            if (not relative.parts or relative.parts[0] != root or '..' in relative.parts
                    or '\\' in member.name or not (member.isfile() or member.isdir())):
                raise ValueError(f'Invalid source path in {path.name}: {member.name}')
        archive.extractall(working, members=members)
    return working / root


def install_native_binary(cache, destination, probe_arg, build):
    if cache is not None and cache.is_file():
        try:
            with zipfile.ZipFile(cache) as archive:
                checksum = archive.getinfo('sha256')
                binary = archive.getinfo(destination.name)
                if checksum.file_size != 64 or any(
                    entry.compress_type != zipfile.ZIP_STORED or entry.flag_bits & 1
                    for entry in (checksum, binary)
                ):
                    raise ValueError('Invalid native cache archive')
                expected = archive.read(checksum)
                with archive.open(binary) as source, destination.open('wb') as output:
                    shutil.copyfileobj(source, output, BUFFER_SIZE)
            if sha256(destination).encode('ascii') != expected:
                raise ValueError('Cached binary has a different SHA-256 digest')
            destination.chmod(0o755)
            subprocess.run([str(destination), probe_arg], check=True, capture_output=True, timeout=30)
            print(f'Reused verified native {destination.name}', flush=True)
            return
        except (KeyError, ValueError, OSError, zipfile.BadZipFile, subprocess.SubprocessError) as error:
            destination.unlink(missing_ok=True)
            print(f'Rebuilding {destination.name} after cache validation failed: {error}', flush=True)

    shutil.copy2(build(), destination)
    if cache is None:
        return
    try:
        cache.parent.mkdir(parents=True, exist_ok=True)
        with tempfile.TemporaryDirectory(prefix='write-native-', dir=cache.parent) as directory:
            staged = Path(directory) / cache.name
            with zipfile.ZipFile(staged, 'w') as archive:
                archive.write(destination, destination.name)
                archive.writestr('sha256', sha256(destination))
            staged.replace(cache)
    except OSError as error:
        print(f'Unable to save {destination.name} to the build cache: {error}', flush=True)


def native_cache_file(cache, target, asset):
    image = os.environ.get('ImageVersion')
    if cache is None or not image:
        return None
    context = json.dumps([target, image, asset['sha256'], sha256(Path(__file__))])
    digest = hashlib.sha256(context.encode('utf-8')).hexdigest()
    return cache / f'{digest}.zip'


def compile_whisper(source, working, target, executable):
    build = working / 'build'
    configure = ['cmake', '-S', str(source), '-B', str(build), '-DCMAKE_BUILD_TYPE=Release',
                 '-DBUILD_SHARED_LIBS=OFF', '-DGGML_NATIVE=OFF', '-DGGML_OPENMP=OFF',
                 '-DWHISPER_BUILD_EXAMPLES=ON', '-DWHISPER_BUILD_TESTS=OFF']
    if target == 'windows-x64':
        configure += ['-DCMAKE_POLICY_DEFAULT_CMP0091=NEW', '-DCMAKE_MSVC_RUNTIME_LIBRARY=MultiThreaded']
        if not os.environ.get('CMAKE_GENERATOR'):
            configure += ['-A', 'x64']
    else:
        arm = target == 'macos-arm64'
        configure += [f'-DCMAKE_OSX_ARCHITECTURES={"arm64" if arm else "x86_64"}',
                      '-DCMAKE_OSX_DEPLOYMENT_TARGET=12.0', f'-DGGML_METAL={"ON" if arm else "OFF"}',
                      f'-DGGML_METAL_EMBED_LIBRARY={"ON" if arm else "OFF"}']
    if target.endswith('x64'):
        configure.extend(f'-DGGML_{flag}=OFF' for flag in ('AVX', 'AVX2', 'FMA', 'F16C', 'BMI2'))
    subprocess.run(configure, check=True, timeout=180)
    subprocess.run(['cmake', '--build', str(build), '--config', 'Release', '--target', 'whisper-cli',
                    '--parallel', '4'], check=True, timeout=900)
    binary = build / 'bin' / executable
    if not binary.is_file():
        binary = build / 'bin' / 'Release' / executable
    return binary


def build_whisper(path, destination, target, version, cache):
    working = destination.parent / 'whisper-build'
    source = unpack_source(path, working, f'whisper.cpp-{version}')
    executable = 'whisper-cli.exe' if target == 'windows-x64' else 'whisper-cli'
    runtime = destination / WHISPER_RUNTIME
    runtime.mkdir()
    install_native_binary(cache, runtime / executable, '--help',
                          lambda: compile_whisper(source, working, target, executable))
    shutil.copyfile(source / 'LICENSE', runtime / 'LICENSE.txt')


def build_aria2(path, destination, target, version, cache):
    source = unpack_source(path, destination.parent / 'aria2-build', f'aria2-{version}')
    arch = 'arm64' if target == 'macos-arm64' else 'x86_64'
    settings = {'CC': f'clang -arch {arch}', 'CXX': f'clang++ -arch {arch}',
                'CFLAGS': '-O2', 'CXXFLAGS': '-O2', 'MACOSX_DEPLOYMENT_TARGET': '12.0'}
    configure = ['./configure', '--disable-nls', '--without-gnutls', '--without-openssl',
                 '--without-libssh2', '--without-libcares', '--without-sqlite3',
                 '--without-libxml2', '--without-libexpat']
    if host_target() != target:
        configure.extend(['--host', f'{arch}-apple-darwin'])
    def compile_binary():
        env = {**os.environ, **settings}
        subprocess.run(configure, cwd=source, env=env, check=True, timeout=180)
        subprocess.run(['make', '-j', '8'], cwd=source, env=env, check=True, timeout=600)
        return source / 'src' / 'aria2c'

    runtime = destination / ARIA2_RUNTIME
    runtime.mkdir()
    install_native_binary(cache, runtime / 'aria2c', '--version', compile_binary)
    shutil.copyfile(source / 'COPYING', runtime / 'COPYING')
    shutil.copyfile(source / 'deps' / 'wslay' / 'COPYING', runtime / 'wslay-COPYING')
    shutil.copyfile(path, runtime / f'aria2-{version}.tar.xz')
    build_notes = [
        f'aria2 {version} for macOS {arch}. The adjacent archive contains the unmodified source.',
        'With the Xcode command line tools installed, extract the source and run:',
        f'tar -xf aria2-{version}.tar.xz',
        f'cd aria2-{version}',
        *(f'export {name}={shlex.quote(value)}' for name, value in settings.items()),
        ' '.join(shlex.quote(flag) for flag in configure),
        'make -j 8',
    ]
    (runtime / 'BUILD.txt').write_text('\n'.join(build_notes) + '\n', encoding='utf-8')


def unpack_asset(asset, path, destination, target, native_cache):
    if 'install' in asset:
        output = destination / asset['install']
        output.parent.mkdir(parents=True, exist_ok=True)
        shutil.copyfile(path, output)
        return
    if 'whisper_version' in asset:
        build_whisper(path, destination, target, asset['whisper_version'],
                      native_cache_file(native_cache, target, asset))
        return
    if 'aria2_version' in asset:
        build_aria2(path, destination, target, asset['aria2_version'],
                    native_cache_file(native_cache, target, asset))
        return
    with zipfile.ZipFile(path) as archive:
        if 'runtime' in asset:
            unpack_runtime(archive, asset['runtime'], destination / YT_DLP_RUNTIME)
            return
        members = {**asset['extract'], **asset.get('notices', {})}
        for entry, name in members.items():
            target = destination / name
            with archive.open(entry) as source, target.open('wb') as output:
                shutil.copyfileobj(source, output, BUFFER_SIZE)
            if entry in asset['extract']:
                target.chmod(0o755)


def unpack_runtime(archive, info, destination):
    for member in archive.infolist():
        path = PurePosixPath(member.filename)
        mode = member.external_attr >> 16
        if not path.parts or path.is_absolute() or '..' in path.parts or stat.S_ISLNK(mode):
            raise ValueError(f'Unexpected path in yt-dlp runtime: {member.filename}')
        if '\\' in member.filename or ':' in member.filename:
            raise ValueError(f'Unexpected path in yt-dlp runtime: {member.filename}')
        if path == PurePosixPath(info['executable']):
            target = destination / info['name']
        elif path.parts[0] == '_internal':
            target = destination.joinpath(*path.parts)
        else:
            raise ValueError(f'Unexpected entry in yt-dlp runtime: {member.filename}')
        if member.is_dir():
            target.mkdir(parents=True, exist_ok=True)
            continue
        target.parent.mkdir(parents=True, exist_ok=True)
        with archive.open(member) as source, target.open('wb') as output:
            shutil.copyfileobj(source, output, BUFFER_SIZE)
        if mode & stat.S_IXUSR or target.name == info['name']:
            target.chmod(0o755)
    if not (destination / info['name']).is_file() or not (destination / '_internal').is_dir():
        raise ValueError('The yt-dlp runtime archive is incomplete')


def smoke_check(target, location, media_only):
    try:
        native = host_target()
    except ValueError:
        return
    if native != target:
        return
    extension = '.exe' if target == 'windows-x64' else ''
    for name in ('yt-dlp', 'ffmpeg', 'ffprobe', 'deno'):
        option = '-version' if name in ('ffmpeg', 'ffprobe') else '--version'
        executable = location / f'{name}{extension}'
        if name == 'yt-dlp':
            executable = location / YT_DLP_RUNTIME / executable.name
        result = subprocess.run([str(executable), option], check=True,
                                capture_output=True, text=True, timeout=60)
        print(result.stdout.splitlines()[0], flush=True)
    if media_only:
        return
    subprocess.run([str(location / WHISPER_RUNTIME / f'whisper-cli{extension}'), '--help'],
                   check=True, capture_output=True, timeout=30)
    if target.startswith('macos-'):
        subprocess.run([str(location / ARIA2_RUNTIME / 'aria2c'), '--version'],
                       check=True, capture_output=True, timeout=30)


def replace_staged(source, destination):
    for delay in (0.25, 0.5, 1, 2, 4, None):
        try:
            source.replace(destination)
            return
        except OSError as error:
            if delay is None or getattr(error, 'winerror', None) not in (5, 32, 33):
                raise
            print(f'Windows error {error.winerror} moving {source.name}. Retrying in {delay:g}s.',
                  flush=True)
            time.sleep(delay)


def install_staged(staged, output, obsolete):
    names = {artifact.name for artifact in staged.iterdir()} | obsolete
    # Keep originals outside the staging directory so its cleanup cannot delete
    # them if Windows still blocks the rollback.
    backup = Path(tempfile.mkdtemp(prefix='.quickdownload-tools-backup-', dir=output.parent))
    undo = []
    discard_backup = False
    try:
        for name in sorted(names):
            current = output / name
            if current.exists() or current.is_symlink():
                saved = backup / name
                replace_staged(current, saved)
                undo.append((saved, current))
            next_artifact = staged / name
            if next_artifact.exists():
                replace_staged(next_artifact, current)
                undo.append((current, next_artifact))
        discard_backup = True
    except OSError as error:
        rollback_errors = []
        for source, destination in reversed(undo):
            try:
                replace_staged(source, destination)
            except OSError as rollback_error:
                rollback_errors.append(f'{source}: {rollback_error}')
        if rollback_errors:
            details = '\n'.join(rollback_errors)
            raise OSError(f'{error}\nUnable to complete rollback:\n{details}\n'
                          f'Tool staging backup retained at {backup}') from error
        discard_backup = True
        raise
    finally:
        if discard_backup:
            try:
                shutil.rmtree(backup)
            except OSError as error:
                print(f'Unable to remove tool staging backup {backup}: {error}', flush=True)


def stage(target, output, cache, media_only=False, native_cache=None):
    platforms = json.loads((SCRIPTS / 'tools-lock.json').read_text(encoding='utf-8'))
    assets = [*platforms[target], *platforms['common']]
    if media_only:
        assets = [asset for asset in assets if 'whisper_version' not in asset and 'aria2_version' not in asset]
    output = output.resolve()
    output.mkdir(parents=True, exist_ok=True)
    cache.mkdir(parents=True, exist_ok=True)
    manifest_path = output / 'tool-versions.json'
    obsolete = set()
    if manifest_path.is_file():
        previous = json.loads(manifest_path.read_text(encoding='utf-8'))
        if previous['target'] != target:
            raise ValueError(f'{output} contains resources staged for {previous["target"]}. Use a separate output directory.')
        if any('runtime' in asset for asset in assets):
            obsolete = {asset.get('rename') for asset in previous['assets']} & {'yt-dlp', 'yt-dlp.exe'}

    with ThreadPoolExecutor(max_workers=len(assets)) as downloads:
        paths = list(downloads.map(lambda asset: download(asset, cache), assets))

    with tempfile.TemporaryDirectory(prefix='.quickdownload-tools-', dir=output.parent) as working:
        temporary = Path(working) / 'staged'
        temporary.mkdir()
        for asset, archive in zip(assets, paths):
            unpack_asset(asset, archive, temporary, target, native_cache)
        smoke_check(target, temporary, media_only)
        for notice in (SCRIPTS / 'notices').iterdir():
            shutil.copyfile(notice, temporary / notice.name)
        (temporary / manifest_path.name).write_text(
            json.dumps({'target': target, 'assets': assets}, indent=2) + '\n', encoding='utf-8')
        install_staged(temporary, output, obsolete)
    print(f'Staged {target} tools in {output}')


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--target', choices=['macos-arm64', 'macos-x64', 'windows-x64'], help='Defaults to the host architecture')
    parser.add_argument('--output', type=Path, default=BUNDLE)
    parser.add_argument('--media-only', action='store_true', help='Stage only the tools needed by the media smoke test')
    parser.add_argument('--cache', type=Path,
                        default=Path.home() / '.cache' / 'quickdownload' / 'tool-downloads')
    parser.add_argument('--native-cache', type=Path, help='Reuse native builds within a GitHub-hosted runner image')
    args = parser.parse_args()
    if args.media_only and args.output.resolve() == BUNDLE.resolve():
        parser.error('--media-only requires a separate --output directory')
    try:
        stage(args.target or host_target(), args.output, args.cache, media_only=args.media_only,
              native_cache=args.native_cache)
    except (ValueError, OSError, subprocess.SubprocessError, zipfile.BadZipFile, tarfile.TarError) as error:
        parser.exit(1, f'Unable to stage download tools: {error}\n')


if __name__ == '__main__':
    main()
