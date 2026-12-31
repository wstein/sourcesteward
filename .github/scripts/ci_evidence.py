#!/usr/bin/env python3
"""Read exact-commit CI job evidence through the GitHub Actions API."""
import argparse
import json
import re
import subprocess
import sys

NAMES = {'Rust tests (ubuntu-24.04)': 'linux', 'Rust tests (macos-15)': 'macos'}


def platforms(jobs, sha):
    return {NAMES[j['name']] for j in jobs if j.get('name') in NAMES and j.get('head_sha') == sha
            and j.get('status') == 'completed' and j.get('conclusion') == 'success'}


def api(path):
    result = subprocess.run(['gh', 'api', '--paginate', '--slurp', path], capture_output=True, text=True, check=True)
    pages = json.loads(result.stdout)
    if not isinstance(pages, list) or not all(isinstance(p, dict) for p in pages):
        raise ValueError('invalid GitHub API response')
    return pages


def evidence(repo, sha):
    if not re.fullmatch(r'[A-Za-z0-9_.-]+/[A-Za-z0-9_.-]+', repo) or not re.fullmatch(r'[0-9a-f]{40}', sha):
        raise ValueError('invalid repository or commit SHA')
    runs = api(f'repos/{repo}/actions/workflows/stw-ci.yml/runs?per_page=100&head_sha={sha}')
    found = set()
    for page in runs:
        if not isinstance(page.get('workflow_runs'), list): raise ValueError('invalid workflow runs')
        for run in page['workflow_runs']:
            if run.get('head_sha') != sha or run.get('status') != 'completed': continue
            run_id, attempt = run.get('id'), run.get('run_attempt')
            if not isinstance(run_id, int) or not isinstance(attempt, int) or run_id < 1 or attempt < 1:
                raise ValueError('invalid workflow run identity')
            for jobs in api(f'repos/{repo}/actions/runs/{run_id}/attempts/{attempt}/jobs?per_page=100'):
                if not isinstance(jobs.get('jobs'), list): raise ValueError('invalid jobs')
                found.update(platforms(jobs['jobs'], sha))
    return found


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument('--repo', required=True); p.add_argument('--sha', required=True)
    p.add_argument('--nightly', action='store_true'); a = p.parse_args()
    try:
        found = evidence(a.repo, a.sha)
    except (ValueError, KeyError, TypeError, json.JSONDecodeError, subprocess.SubprocessError, OSError) as exc:
        print(f'Cannot verify CI evidence: {exc}', file=sys.stderr); return 1
    if a.nightly:
        print('run=' + ('false' if 'macos' in found else 'true')); return 0
    missing = {'linux', 'macos'} - found
    if missing:
        print(f'Commit {a.sha} lacks successful CI jobs: {", ".join(sorted(missing))}', file=sys.stderr); return 1
    print(f'Commit {a.sha}: Linux and macOS CI jobs succeeded'); return 0

if __name__ == '__main__': sys.exit(main())
