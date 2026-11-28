"""Check the native tool cache recovery paths without downloading build tools."""

import os
import runpy
import subprocess
import tempfile
import unittest
import zipfile
from pathlib import Path
from unittest.mock import Mock, patch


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


if __name__ == '__main__':
    unittest.main()
