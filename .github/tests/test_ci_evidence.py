import importlib.util
import unittest
import io
import contextlib
import subprocess
from unittest.mock import patch
from pathlib import Path

spec = importlib.util.spec_from_file_location('ci_evidence', Path(__file__).parents[1] / 'scripts' / 'ci_evidence.py')
ci = importlib.util.module_from_spec(spec)
spec.loader.exec_module(ci)

class EvidenceTests(unittest.TestCase):
    def test_exact_commit_requires_both_successful_platform_jobs(self):
        rows = [{'id':1,'completed_at':'2026-01-01T00:00:00Z','head_sha':'a'*40, 'name':'Rust tests (ubuntu-24.04)', 'status':'completed', 'conclusion':'success'},
                {'id':2,'completed_at':'2026-01-01T00:00:00Z','head_sha':'a'*40, 'name':'Rust tests (macos-15)', 'status':'completed', 'conclusion':'success'}]
        self.assertEqual(ci.platforms(rows, 'a'*40), {'linux','macos'})
        self.assertEqual(ci.platforms(rows, 'b'*40), set())
        rows[1]['conclusion']='skipped'
        self.assertEqual(ci.platforms(rows, 'a'*40), {'linux'})

    def test_failed_or_unfinished_job_is_not_success(self):
        for status, conclusion in [('in_progress',None), ('in_progress','success'), ('completed','failure'), ('completed','cancelled')]:
            with self.subTest(status=status,conclusion=conclusion):
                self.assertEqual(ci.platforms([{'id':1,'completed_at':'2026-01-01T00:00:00Z','head_sha':'a'*40,'name':'Rust tests (macos-15)','status':status,'conclusion':conclusion}], 'a'*40),set())

    def test_scans_all_pages_and_latest_attempt_only(self):
        sha='a'*40
        runs=[{'workflow_runs':[{'id':7,'run_attempt':2,'head_sha':sha,'status':'completed','event':'push','head_repository':{'full_name':'owner/repo'}}]},
              {'workflow_runs':[{'id':8,'run_attempt':1,'head_sha':sha,'status':'completed','event':'schedule','head_repository':{'full_name':'owner/repo'}}]}]
        def fake(path):
            if '/workflows/' in path: return runs
            if '/7/attempts/2/' in path: return [{'jobs':[{'id':70,'completed_at':'2026-01-01T00:00:00Z','head_sha':sha,'name':'Rust tests (ubuntu-24.04)','status':'completed','conclusion':'success'}]}]
            if '/8/attempts/1/' in path: return [{'jobs':[{'id':80,'completed_at':'2026-01-01T00:00:00Z','head_sha':sha,'name':'Rust tests (macos-15)','status':'completed','conclusion':'success'}]}]
            self.fail(path)
        with patch.object(ci, 'api', side_effect=fake): self.assertEqual(ci.evidence('owner/repo',sha), {'linux','macos'})

    def test_pull_request_and_other_repository_never_count(self):
        sha='a'*40
        for event,repo in [('pull_request','owner/repo'),('push','other/repo')]:
            run={'id':1,'run_attempt':1,'head_sha':sha,'status':'completed','event':event,'head_repository':{'full_name':repo}}
            job={'id':1,'completed_at':'2026-01-01T00:00:00Z','head_sha':sha,'name':'Rust tests (macos-15)','status':'completed','conclusion':'success'}
            def fake(path): return [{'workflow_runs':[run]}] if '/workflows/' in path else [{'jobs':[job]}]
            with patch.object(ci, 'api', side_effect=fake) as api:
                self.assertEqual(ci.evidence('owner/repo',sha),set())
                self.assertEqual(api.call_count,1)

    def test_newest_executed_job_wins_in_both_orders(self):
        sha='a'*40
        def job(i, result):return {'id':i,'head_sha':sha,'name':'Rust tests (macos-15)','status':'completed','conclusion':result,'completed_at':f'2026-01-0{i}T00:00:00Z'}
        self.assertEqual(ci.platforms([job(1,'success'),job(2,'failure')],sha),set())
        self.assertEqual(ci.platforms([job(2,'success'),job(1,'failure')],sha),{'macos'})
        self.assertEqual(ci.platforms([job(1,'success'),job(2,'skipped')],sha),{'macos'})

    def test_api_errors_use_fixed_diagnostics_in_both_modes(self):
        cases=[('HTTP 429 secret-token','rate limit'), ('HTTP 403 rate limit secret-token','rate limit'),
               ('HTTP 403 secret-token','permission'), ('HTTP 401 secret-token','permission'), ('failure secret-token','API request failed')]
        for nightly in (False,True):
            for detail, expected in cases:
                with self.subTest(nightly=nightly, expected=expected):
                    failure=subprocess.CalledProcessError(1,['gh','secret-command'],stderr=detail)
                    args=['ci_evidence','--repo','owner/repo','--sha','a'*40]+(['--nightly'] if nightly else [])
                    with patch.object(ci.subprocess,'run',side_effect=failure), patch('sys.argv',args), contextlib.redirect_stderr(io.StringIO()) as err:
                        self.assertEqual(ci.main(),1)
                        self.assertIn(expected,err.getvalue())
                        self.assertNotIn('secret',err.getvalue())
            for failure in (ValueError('secret-exception'), AttributeError('secret-exception'), RuntimeError('secret-exception')):
                with self.subTest(nightly=nightly, failure=type(failure).__name__):
                    with patch.object(ci,'evidence',side_effect=failure), patch('sys.argv',args), contextlib.redirect_stderr(io.StringIO()) as err:
                        self.assertEqual(ci.main(),1)
                        self.assertIn('API request failed',err.getvalue())
                        self.assertNotIn('secret',err.getvalue())

    def test_malformed_responses_and_invalid_inputs_fail_closed(self):
        with self.assertRaises(ValueError): ci.evidence('owner/repo','not-a-sha')
        with patch.object(ci, 'api', return_value=[{'workflow_runs':None}]):
            with self.assertRaises(ValueError): ci.evidence('owner/repo','a'*40)

    def test_release_gate_and_nightly_skip_use_successful_job_evidence(self):
        args=['ci_evidence','--repo','owner/repo','--sha','a'*40]
        with patch.object(ci, 'evidence', return_value={'linux'}), patch('sys.argv',args), contextlib.redirect_stderr(io.StringIO()) as err:
            self.assertEqual(ci.main(),1)
            self.assertIn('macos',err.getvalue())
            self.assertIn('Run SourceSteward CI on main',err.getvalue())
        with patch.object(ci, 'evidence', return_value={'linux','macos'}), patch('sys.argv',args):
            self.assertEqual(ci.main(),0)
        with patch.object(ci, 'evidence', return_value={'macos'}), patch('sys.argv',args+['--nightly']), contextlib.redirect_stdout(io.StringIO()) as out:
            self.assertEqual(ci.main(),0)
            self.assertEqual(out.getvalue().strip(),'run=false')
        with patch.object(ci, 'evidence', return_value={'linux'}), patch('sys.argv',args+['--nightly']), contextlib.redirect_stdout(io.StringIO()) as out:
            self.assertEqual(ci.main(),0)
            self.assertEqual(out.getvalue().strip(),'run=true')
        with patch.object(ci, 'evidence', side_effect=ValueError('bad API')), patch('sys.argv',args+['--nightly']), contextlib.redirect_stderr(io.StringIO()):
            self.assertEqual(ci.main(),1)

if __name__ == '__main__': unittest.main()
