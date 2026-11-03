#!/usr/bin/env python3
"""Publish an already validated asset set, resuming only draft releases."""
import json
import hashlib
import os
from pathlib import Path
import subprocess
import tempfile
from urllib.error import HTTPError
from urllib.request import Request, urlopen
from rust_release import verify, version


def api(path, method='GET', payload=None):
    request = Request('https://api.github.com/' + path,
        data=None if payload is None else json.dumps(payload).encode(), method=method,
        headers={'Authorization': 'Bearer ' + os.environ['GH_TOKEN'],
                 'Accept': 'application/vnd.github+json',
                 'X-GitHub-Api-Version': '2022-11-28', 'User-Agent': 'signal-replay-release'})
    with urlopen(request, timeout=60) as response:
        return json.load(response)


def main():
    root = Path('release')
    verify(root)
    v = version()
    tag = os.environ['RELEASE_TAG']
    if tag != f'v{v}':
        raise SystemExit('Release tag differs from package version')
    repository = os.environ['GH_REPO']
    # Resolve annotated and lightweight tags to a commit; never move a tag.
    obj = api(f'repos/{repository}/git/ref/tags/{tag}')['object']
    while obj['type'] == 'tag':
        obj = api(f'repos/{repository}/git/tags/{obj["sha"]}')['object']
    if obj['type'] != 'commit' or obj['sha'] != os.environ['GITHUB_SHA']:
        raise SystemExit('Release tag does not point to this workflow commit')
    try:
        release = api(f'repos/{repository}/releases/tags/{tag}')
    except HTTPError as error:
        if error.code != 404:
            raise
        release = api(f'repos/{repository}/releases', 'POST',
                      {'tag_name': tag, 'name': tag, 'draft': True, 'generate_release_notes': True})
    if not release['draft']:
        raise SystemExit('Release is already public; refusing to change immutable release assets')
    existing = {asset['name'] for asset in release['assets']}
    expected = {p.name for p in root.iterdir()}
    if existing - expected:
        raise SystemExit('Draft contains unexpected assets; refusing to publish')
    subprocess.run(['gh', 'release', 'upload', tag, *map(str, sorted(root.iterdir())), '--clobber'], check=True)
    draft = api(f'repos/{repository}/releases/{release["id"]}')
    actual = {asset['name']: asset['size'] for asset in draft['assets']}
    if actual != {p.name: p.stat().st_size for p in root.iterdir()}:
        raise SystemExit('Uploaded assets do not match complete local asset set')
    # Verify uploaded bytes, not just successful API calls or file sizes.
    original = {p.name: hashlib.sha256(p.read_bytes()).digest() for p in root.iterdir()}
    with tempfile.TemporaryDirectory(prefix='rust-release-verify-') as temporary:
        subprocess.run(['gh', 'release', 'download', tag, '--dir', temporary], check=True)
        verify(Path(temporary))
        downloaded = {p.name: hashlib.sha256(p.read_bytes()).digest() for p in Path(temporary).iterdir()}
        if downloaded != original:
            raise SystemExit('Downloaded release bytes differ from the original build assets')
    result = api(f'repos/{repository}/releases/{release["id"]}', 'PATCH', {'draft': False, 'prerelease': False})
    final = api(f'repos/{repository}/releases/{result["id"]}')
    if final['draft'] or final['prerelease'] or {a['name']: a['size'] for a in final['assets']} != actual:
        raise SystemExit('Published release verification failed')
    print(final['html_url'])

if __name__ == '__main__':
    main()
