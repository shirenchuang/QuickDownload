"""Check native tool caching and installation without downloading build tools."""

import os
import runpy
import shutil
import subprocess
import tempfile
import time
import unittest
import zipfile
from pathlib import Path
from unittest.mock import Mock, call, patch


ROOT = Path(__file__).resolve().parent.parent
STAGER = runpy.run_path(str(ROOT / 'scripts/stage-tools.py'))


class NativeToolCacheTests(unittest.TestCase):
    def test_cold_warm_and_invalid_binary(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            cache = root / 'cache' / 'native.zip'
            binary = root / 'whisper-cli'
            built = root / 'built'
            built.write_bytes(b'fresh binary')
            builder = Mock(return_value=built)
            install = STAGER['install_native_binary']

            with patch.object(subprocess, 'run') as probe:
                install(cache, binary, '--help', builder)
                builder.assert_called_once()
                probe.assert_not_called()
                self.assertTrue(cache.is_file())
                binary.unlink()

                install(cache, binary, '--help', builder)
                builder.assert_called_once()
                probe.assert_called_once_with(
                    [str(binary), '--help'], check=True, capture_output=True, timeout=30,
                )
                self.assertEqual(binary.read_bytes(), b'fresh binary')
                binary.unlink()

                with zipfile.ZipFile(cache, 'w') as archive:
                    archive.writestr(binary.name, b'altered binary')
                    archive.writestr('sha256', b'f' * 64)
                probe.reset_mock()
                install(cache, binary, '--help', builder)
                self.assertEqual(builder.call_count, 2)
                probe.assert_not_called()
                self.assertEqual(binary.read_bytes(), b'fresh binary')
                binary.unlink()

                probe.side_effect = subprocess.CalledProcessError(1, [str(binary), '--help'])
                install(cache, binary, '--help', builder)
                self.assertEqual(builder.call_count, 3)
                self.assertEqual(binary.read_bytes(), b'fresh binary')

    def test_key_changes_with_platform_runner_image_and_archive(self):
        filename = STAGER['native_cache_file']
        root = Path('compiled')
        asset = {'sha256': '0' * 64}
        with patch.dict(os.environ, {'ImageVersion': 'first-image'}):
            first = filename(root, 'macos-arm64', asset)
            self.assertNotEqual(first, filename(root, 'macos-x64', asset))
            self.assertNotEqual(first, filename(root, 'macos-arm64', {'sha256': '1' * 64}))
        with patch.dict(os.environ, {'ImageVersion': 'second-image'}):
            self.assertNotEqual(first, filename(root, 'macos-arm64', asset))
        with patch.dict(os.environ, {'ImageVersion': ''}):
            self.assertIsNone(filename(root, 'macos-arm64', asset))


class StagedToolTests(unittest.TestCase):
    def setUp(self):
        workspace = tempfile.TemporaryDirectory()
        self.addCleanup(workspace.cleanup)
        self.root = Path(workspace.name)
        self.output = self.root / 'bundled'
        self.staged = self.root / 'work' / 'staged'
        for contents, label in ((self.output, 'old'), (self.staged, 'new')):
            runtime = contents / 'yt-dlp-runtime'
            runtime.mkdir(parents=True)
            (runtime / 'yt-dlp.exe').write_text(label, encoding='ascii')
            (contents / 'tool-versions.json').write_text(label, encoding='ascii')
        self.install = STAGER['install_staged']
        self.replace = Path.replace

    @staticmethod
    def windows_error(code):
        error = PermissionError('file is unavailable')
        error.winerror = code
        return error

    def backups(self):
        return list(self.root.glob('.quickdownload-tools-backup-*'))

    def test_retries_access_sharing_and_lock_errors(self):
        errors = iter((5, 32, 33))

        def replace(source, destination):
            if source == self.staged / 'yt-dlp-runtime':
                code = next(errors, None)
                if code is not None:
                    raise self.windows_error(code)
            return self.replace(source, destination)

        with patch.object(Path, 'replace', replace), patch.object(time, 'sleep') as sleep:
            self.install(self.staged, self.output, set())
        self.assertEqual(sleep.call_args_list, [call(0.25), call(0.5), call(1)])
        self.assertEqual((self.output / 'yt-dlp-runtime' / 'yt-dlp.exe').read_text(), 'new')
        self.assertEqual((self.output / 'tool-versions.json').read_text(), 'new')
        self.assertEqual(self.backups(), [])

    def test_exhausted_retries_restore_original_runtime_and_manifest(self):
        legacy = self.output / 'yt-dlp.exe'
        legacy.write_text('old single file', encoding='ascii')

        def replace(source, destination):
            if source == self.staged / 'yt-dlp-runtime':
                raise self.windows_error(5)
            return self.replace(source, destination)

        with patch.object(Path, 'replace', replace), patch.object(time, 'sleep') as sleep:
            with self.assertRaises(PermissionError):
                self.install(self.staged, self.output, {legacy.name})
        self.assertEqual(sleep.call_args_list, [call(0.25), call(0.5), call(1), call(2), call(4)])
        self.assertEqual((self.output / 'yt-dlp-runtime' / 'yt-dlp.exe').read_text(), 'old')
        self.assertEqual((self.output / 'tool-versions.json').read_text(), 'old')
        self.assertEqual(legacy.read_text(), 'old single file')
        self.assertEqual(self.backups(), [])

    def test_incomplete_rollback_preserves_unrestored_originals_after_cleanup(self):
        def replace(source, destination):
            if source == self.staged / 'yt-dlp-runtime':
                raise FileNotFoundError('staged runtime is unavailable')
            if destination == self.output / 'yt-dlp-runtime':
                raise self.windows_error(32)
            return self.replace(source, destination)

        with patch.object(Path, 'replace', replace), patch.object(time, 'sleep') as sleep:
            with self.assertRaises(OSError) as failure:
                self.install(self.staged, self.output, set())
        # Only the Windows sharing error in the rollback should be retried.
        self.assertEqual(sleep.call_args_list, [call(0.25), call(0.5), call(1), call(2), call(4)])
        shutil.rmtree(self.staged.parent)
        [backup] = self.backups()
        self.assertIn(str(backup), str(failure.exception))
        self.assertEqual((backup / 'yt-dlp-runtime' / 'yt-dlp.exe').read_text(), 'old')
        self.assertEqual((self.output / 'tool-versions.json').read_text(), 'old')


if __name__ == '__main__':
    unittest.main()
