#!/usr/bin/env python3
"""Read exact-commit CI job evidence through the GitHub Actions API."""
import argparse
import json
import re
import subprocess
import sys
from datetime import datetime

NAMES = {'Rust tests (ubuntu-24.04)': 'linux', 'Rust tests (macos-15)': 'macos'}


def platforms(jobs, sha):
    latest = {}
    for job in jobs:
        if (job.get('name') not in NAMES or job.get('head_sha') != sha or job.get('status') != 'completed'
                or job.get('conclusion') == 'skipped'):
            continue
        stamp = job.get('completed_at'); ident = job.get('id')
        if not isinstance(stamp, str) or not re.fullmatch(r'\d{4}-\d\d-\d\dT\d\d:\d\d:\d\dZ', stamp) or type(ident) is not int or ident < 1:
            raise ValueError('invalid completed job timestamp or ID')
        datetime.strptime(stamp, '%Y-%m-%dT%H:%M:%SZ')
        name = NAMES[job['name']]; key = (stamp, ident)
        if name not in latest or key > latest[name][0]: latest[name] = (key, job.get('conclusion'))
    return {name for name, (_, result) in latest.items() if result == 'success'}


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
    all_jobs = []
    for page in runs:
        if not isinstance(page.get('workflow_runs'), list): raise ValueError('invalid workflow runs')
        for run in page['workflow_runs']:
            if (run.get('head_sha') != sha or run.get('status') != 'completed'
                    or run.get('event') not in ('push', 'schedule', 'release', 'workflow_dispatch')
                    or not isinstance(run.get('head_repository'), dict)
                    or str(run['head_repository'].get('full_name', '')).casefold() != repo.casefold()): continue
            run_id, attempt = run.get('id'), run.get('run_attempt')
            if not isinstance(run_id, int) or not isinstance(attempt, int) or run_id < 1 or attempt < 1:
                raise ValueError('invalid workflow run identity')
            for jobs in api(f'repos/{repo}/actions/runs/{run_id}/attempts/{attempt}/jobs?per_page=100'):
                if not isinstance(jobs.get('jobs'), list): raise ValueError('invalid jobs')
                all_jobs.extend(jobs['jobs'])
    return platforms(all_jobs, sha)


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument('--repo', required=True); p.add_argument('--sha', required=True)
    p.add_argument('--nightly', action='store_true'); a = p.parse_args()
    try:
        found = evidence(a.repo, a.sha)
    except subprocess.CalledProcessError as exc:
        detail = exc.stderr.lower() if isinstance(exc.stderr, str) else ''
        if 'rate limit' in detail or re.search(r'\b429\b', detail):
            message = 'Cannot verify CI evidence: GitHub API rate limit.'
        elif 'permission' in detail or 'forbidden' in detail or re.search(r'\b(?:401|403)\b', detail):
            message = 'Cannot verify CI evidence: GitHub API permission denied.'
        else:
            message = 'Cannot verify CI evidence: API request failed.'
        print(message, file=sys.stderr); return 1
    except (ValueError, KeyError, TypeError, json.JSONDecodeError, subprocess.SubprocessError, OSError):
        print('Cannot verify CI evidence: API request failed.', file=sys.stderr); return 1
    if a.nightly:
        print('run=' + ('false' if 'macos' in found else 'true')); return 0
    missing = {'linux', 'macos'} - found
    if missing:
        print(f'Commit {a.sha} lacks successful CI jobs: {", ".join(sorted(missing))}. Run SourceSteward CI on main, wait for both platforms, then retry the release build on the same commit.', file=sys.stderr); return 1
    print(f'Commit {a.sha}: Linux and macOS CI jobs succeeded'); return 0

if __name__ == '__main__': sys.exit(main())
