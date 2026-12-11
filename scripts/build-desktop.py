#!/usr/bin/env python3
"""Build and boot the native desktop CLI, then stage its standalone download."""
import os
from pathlib import Path
import platform
import shutil
import subprocess
import sys
import tarfile
import tempfile
import time
import urllib.error
import urllib.request
import zipfile

os_name, arch, target = sys.argv[1:]
expected = {('macos', 'x86_64'): 'x86_64-apple-darwin', ('macos', 'aarch64'): 'aarch64-apple-darwin', ('windows', 'x86_64'): 'x86_64-pc-windows-msvc', ('windows', 'aarch64'): 'aarch64-pc-windows-msvc'}
assert expected[os_name, arch] == target
assert platform.system() == {'macos': 'Darwin', 'windows': 'Windows'}[os_name]
runner_arch = os.environ.get('RUNNER_ARCH')
if runner_arch and runner_arch != {'x86_64': 'X64', 'aarch64': 'ARM64'}[arch]:
    raise RuntimeError(f'Wrong runner architecture: {runner_arch}')
if os_name == 'macos':
    assert platform.machine() == {'x86_64': 'x86_64', 'aarch64': 'arm64'}[arch]
subprocess.run(['rustup', 'toolchain', 'install', f'stable-{target}', '--profile', 'minimal'], check=True)
subprocess.run(['cargo', f'+stable-{target}', 'build', '--locked', '--release', '-p', 'gateway', '--target', target], check=True)
windows = os_name == 'windows'
source = Path('target', target, 'release', 'wenexus.exe' if windows else 'wenexus').resolve()
name = f'wenexus-{arch}-{os_name}'
out = Path('out', f'{os_name}-{arch}')
out.mkdir(parents=True, exist_ok=True)
binary = out / (name + ('.exe' if windows else ''))
shutil.copy2(source, binary)
if windows:
    with binary.open('rb') as f:
        assert f.read(2) == b'MZ'
        f.seek(60)
        f.seek(int.from_bytes(f.read(4), 'little'))
        assert f.read(4) == b'PE\0\0'
        assert int.from_bytes(f.read(2), 'little') == {'x86_64': 0x8664, 'aarch64': 0xaa64}[arch]
else:
    actual = subprocess.check_output(['lipo', '-archs', binary], text=True).strip()
    assert actual == {'x86_64': 'x86_64', 'aarch64': 'arm64'}[arch], actual

opener = urllib.request.build_opener(urllib.request.ProxyHandler({}))
with tempfile.TemporaryDirectory() as tmp:
    url = 'http://127.0.0.1:18097'
    log = Path(tmp, 'smoke.log')
    env = dict(os.environ, LISTEN='127.0.0.1:18097', PUBLIC_BASE_URL=url,
               DATABASE_URL='sqlite://data/gateway.db?mode=rwc', MEDIA_DIR='data/media',
               GATEWAY_MASTER_KEY='a' * 64, GATEWAY_ADMIN_TOKEN='smoketest-token-1234')
    env.pop('GATEWAY_MASTER_KEYS', None)
    with log.open('wb') as stream:
        child = subprocess.Popen([binary.resolve()], cwd=tmp, env=env, stdout=stream, stderr=stream)
        try:
            deadline = time.monotonic() + 30
            while child.poll() is None and time.monotonic() < deadline:
                try:
                    with opener.open(url + '/healthz', timeout=1) as r:
                        if r.read() == b'ok' and child.poll() is None:
                            print(f'smoke ok: {name} ({target})')
                            break
                except (OSError, urllib.error.URLError):
                    pass
                time.sleep(0.5)
            else:
                raise RuntimeError(log.read_text(errors='replace'))
        finally:
            if child.poll() is None:
                child.terminate()
                try:
                    child.wait(timeout=5)
                except subprocess.TimeoutExpired:
                    child.kill()
                    child.wait()
if windows:
    with zipfile.ZipFile(out / (name + '.zip'), 'w', zipfile.ZIP_DEFLATED) as z:
        z.write(binary, binary.name)
else:
    with tarfile.open(out / (name + '.tar.gz'), 'w:gz') as t:
        t.add(binary, arcname=binary.name)
