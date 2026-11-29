"""Exercise verified installer attachment without writing to GitHub."""

import hashlib
import runpy
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

ROOT = Path(__file__).resolve().parent.parent
CHECKS = runpy.run_path(str(ROOT / 'scripts/release-installer-checks.py'))
COMMIT = 'a' * 40
VERSION = '0.192.57'
TAG = f'v{VERSION}'


class PreviewReleaseTests(unittest.TestCase):
    def setUp(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.directory = Path(temporary.name)
        self.names = CHECKS['installer_names'](VERSION)
        self.digests = {}
        for name in self.names:
            payload = f'fixture: {name}'.encode()
            (self.directory / name).write_bytes(payload)
            self.digests[name] = hashlib.sha256(payload).hexdigest()
        (self.directory / 'SHA256SUMS.txt').write_text(CHECKS['checksum_text'](self.digests), encoding='ascii')
        (self.directory / 'SOURCE-COMMIT.txt').write_text(f'{COMMIT}\n', encoding='ascii')
        self.assets = []
        self.uploads = []
        self.publish = CHECKS['public_preview']

    def asset(self, name):
        path = self.directory / name
        repository = CHECKS['REPOSITORY']
        return {
            'name': name,
            'state': 'uploaded',
            'size': path.stat().st_size,
            'digest': 'sha256:' + CHECKS['digest'](path),
            'browser_download_url': f'https://github.com/{repository}/releases/download/{TAG}/{name}',
        }

    def github(self, path):
        if path == f'git/ref/tags/{TAG}':
            return {'object': {'type': 'commit', 'sha': COMMIT}}
        self.assertEqual(path, f'releases/tags/{TAG}')
        return {'draft': False, 'prerelease': True, 'target_commitish': COMMIT, 'assets': self.assets}

    def upload(self, command, *, check):
        self.assertTrue(check)
        self.assertEqual(command[:4], ['gh', 'release', 'upload', TAG])
        self.assertEqual(command[-2:], ['--repo', CHECKS['REPOSITORY']])
        names = tuple(Path(value).name for value in command[4:-2])
        self.uploads.append(names)
        self.assets.extend(self.asset(name) for name in names)

    def fetch(self, command):
        self.assertEqual(command[0], 'curl')
        name = command[-1].rsplit('/', 1)[-1]
        self.assertEqual(command[-1], self.asset(name)['browser_download_url'])
        return (self.directory / name).read_bytes()

    def publish_fixture(self):
        with patch.dict(self.publish.__globals__, {
            'release_source': lambda tag, base: (COMMIT, VERSION), 'github': self.github,
        }), patch.object(CHECKS['subprocess'], 'run', side_effect=self.upload), \
                patch.object(CHECKS['subprocess'], 'check_output', side_effect=self.fetch):
            self.publish(TAG, self.directory)

    def test_new_release_attaches_manifests_then_installers_and_can_be_repeated(self):
        self.publish_fixture()
        self.assertEqual(self.uploads, [CHECKS['MANIFESTS'], self.names])
        self.uploads.clear()
        self.publish_fixture()
        self.assertEqual(self.uploads, [])

    def test_partial_release_fills_only_missing_manifest_and_installers(self):
        self.assets.extend(self.asset(name) for name in ('SHA256SUMS.txt', self.names[0]))
        self.publish_fixture()
        self.assertEqual(self.uploads, [('SOURCE-COMMIT.txt',), self.names[1:]])

    def test_rejects_changed_manifest_before_uploading_any_files(self):
        self.assets.append({**self.asset('SHA256SUMS.txt'), 'digest': 'sha256:' + '0' * 64})
        with self.assertRaisesRegex(ValueError, 'SHA256SUMS.txt differs'):
            self.publish_fixture()
        self.assertEqual(self.uploads, [])

    def test_rejects_installer_that_does_not_match_the_local_manifest(self):
        (self.directory / self.names[-1]).write_bytes(b'different binary')
        with self.assertRaisesRegex(ValueError, 'do not match SHA256SUMS.txt'):
            self.publish_fixture()
        self.assertEqual(self.uploads, [])


if __name__ == '__main__':
    unittest.main()
