"""Runs install.sh against a fake local release served over file://."""
import hashlib
import io
import os
import platform
import subprocess
import sys
import tarfile
import tempfile
import unittest
import zipfile
from pathlib import Path

SCRIPT = Path(__file__).resolve().parent / 'install.sh'
PS_SCRIPT = Path(__file__).resolve().parent / 'install.ps1'
RELEASE_SCRIPTS = Path(__file__).resolve().parents[1] / 'release'
VERSION = '9.9.9'


def host_target():
    system, machine = platform.system(), platform.machine().lower()
    arch = 'aarch64' if machine in ('arm64', 'aarch64') else 'x86_64'
    if system == 'Darwin':
        return f'{arch}-apple-darwin'
    if system == 'Linux':
        return f'{arch}-unknown-linux-musl'
    raise unittest.SkipTest('install.sh test runs on macOS and Linux')


def fake_desktop(directory, corrupt=False, target=None):
    """Adds the target's desktop package and SHA256SUMS-desktop; returns the installed path."""
    target = target or host_target()
    if target.endswith('apple-darwin'):
        package = directory / f'Svelo-{VERSION}-{target}.dmg'
        stage = directory / 'stage'
        (stage / 'Svelo.app/Contents').mkdir(parents=True)
        (stage / 'Svelo.app/Contents/marker').write_text(VERSION)
        subprocess.run(['hdiutil', 'create', '-quiet', '-volname', 'Svelo', '-srcfolder', str(stage),
                        '-fs', 'HFS+', '-format', 'UDZO', '-ov', str(package)], check=True)
        installed = 'apps/Svelo.app/Contents/marker'
    elif target.endswith('-linux-musl'):
        package = directory / f'Svelo-{VERSION}-{target.removesuffix("-musl")}-gnu.AppImage'
        package.write_text(VERSION)
        installed = 'bin/svelo-desktop'
    elif target.endswith('-windows-msvc'):
        stem = f'Svelo-{VERSION}-{target}-portable'
        package = directory / f'{stem}.zip'
        with zipfile.ZipFile(package, 'w') as bundle:
            bundle.writestr(f'{stem}/svelo-desktop.exe', VERSION)
        installed = 'bin/svelo-desktop.exe'
    digest = '0' * 64 if corrupt else hashlib.sha256(package.read_bytes()).hexdigest()
    (directory / 'SHA256SUMS-desktop').write_text(f'{digest}  {package.name}\n')
    return installed


def fake_release(directory, corrupt=False, target=None):
    target = target or host_target()
    stem = f'svelo-{VERSION}-{target}'
    binary = b'#!/bin/sh\necho "svelo ' + VERSION.encode() + b'"\n'
    if target.endswith('-windows-msvc'):
        archive = directory / f'{stem}.zip'
        with zipfile.ZipFile(archive, 'w') as bundle:
            bundle.writestr(f'{stem}/svelo.exe', binary)
    else:
        archive = directory / f'{stem}.tar.gz'
        with tarfile.open(archive, 'w:gz') as bundle:
            info = tarfile.TarInfo(f'{stem}/svelo')
            info.size, info.mode = len(binary), 0o755
            bundle.addfile(info, io.BytesIO(binary))
    digest = hashlib.sha256(archive.read_bytes()).hexdigest()
    if corrupt:
        digest = '0' * 64
    (directory / 'SHA256SUMS').write_text(f'{digest}  {archive.name}\n')


class InstallScriptTest(unittest.TestCase):
    def run_install(self, corrupt=False, desktop=None, target=None, **extra):
        root = Path(tempfile.mkdtemp())
        release, bindir = root / 'release', root / 'bin'
        release.mkdir()
        fake_release(release, corrupt, target)
        self.desktop = root / fake_desktop(release, desktop == 'corrupt', target) if desktop else None
        env = dict(os.environ, SVELO_VERSION=VERSION,
                   SVELO_DOWNLOAD_URL=release.as_uri(),
                   SVELO_INSTALL_DIR=str(bindir),
                   SVELO_APP_DIR=str(root / 'apps'), **extra)
        result = subprocess.run(['sh', str(SCRIPT)], env=env, capture_output=True, text=True)
        return result, bindir / 'svelo'

    def test_installs_verified_binary(self):
        result, binary = self.run_install()
        self.assertEqual(result.returncode, 0, result.stderr)
        out = subprocess.run([str(binary)], capture_output=True, text=True).stdout
        self.assertIn(VERSION, out)

    def test_rejects_checksum_mismatch(self):
        result, binary = self.run_install(corrupt=True)
        self.assertNotEqual(result.returncode, 0)
        self.assertIn('checksum', result.stderr.lower())
        self.assertFalse(binary.exists())

    def test_release_without_desktop_still_installs_cli(self):
        result, binary = self.run_install()
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn('No desktop app', result.stdout)

    def test_installs_verified_desktop_app(self):
        result, _ = self.run_install(desktop='ok')
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(self.desktop.read_text(), VERSION)

    def test_rejects_desktop_checksum_mismatch(self):
        result, _ = self.run_install(desktop='corrupt')
        self.assertNotEqual(result.returncode, 0)
        self.assertIn('checksum mismatch', result.stderr)
        self.assertFalse(self.desktop.exists())

    def test_installs_the_aarch64_linux_appimage(self):
        # A fake uname on PATH makes install.sh see Linux on ARM64 on any Unix host.
        fake = Path(tempfile.mkdtemp())
        (fake / 'uname').write_text('#!/bin/sh\ncase "$1" in -m) echo aarch64 ;; *) echo Linux ;; esac\n')
        (fake / 'uname').chmod(0o755)
        result, _ = self.run_install(desktop='ok', target='aarch64-unknown-linux-musl',
                                     PATH=f'{fake}{os.pathsep}{os.environ["PATH"]}')
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(self.desktop.read_text(), VERSION)

    def test_installs_the_windows_portable_zip(self):
        fake = Path(tempfile.mkdtemp())
        (fake / 'uname').write_text('#!/bin/sh\ncase "$1" in -m) echo x86_64 ;; *) echo MINGW64_NT-10.0 ;; esac\n')
        (fake / 'uname').chmod(0o755)
        result, _ = self.run_install(desktop='ok', target='x86_64-pc-windows-msvc',
                                     PATH=f'{fake}{os.pathsep}{os.environ["PATH"]}')
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(self.desktop.read_text(), VERSION)

    def test_install_scripts_match_desktop_package_names(self):
        sys.path.insert(0, str(RELEASE_SCRIPTS))
        try:
            import package_desktop as desktop
        finally:
            sys.path.remove(str(RELEASE_SCRIPTS))
        win_zip_suffix = next(s for s in desktop.KINDS['x86_64-pc-windows-msvc'] if s.endswith('.zip'))
        self.assertIn(f'"Svelo-$version-$target{win_zip_suffix}"', PS_SCRIPT.read_text())
        self.assertIn(f'"Svelo-$version-$target{win_zip_suffix}"', SCRIPT.read_text())
        self.assertIn(desktop.SUMS, PS_SCRIPT.read_text())
        self.assertIn(desktop.SUMS, SCRIPT.read_text())

    def test_desktop_opt_out(self):
        result, binary = self.run_install(desktop='ok', SVELO_DESKTOP='0')
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertTrue(binary.exists())
        self.assertFalse(self.desktop.exists())


if __name__ == '__main__':
    unittest.main()
