import importlib.util
import unittest
import io
import contextlib
from unittest.mock import patch
from pathlib import Path

spec = importlib.util.spec_from_file_location('ci_evidence', Path(__file__).parents[1] / 'scripts' / 'ci_evidence.py')
ci = importlib.util.module_from_spec(spec)
spec.loader.exec_module(ci)

class EvidenceTests(unittest.TestCase):
    def test_exact_commit_requires_both_successful_platform_jobs(self):
        rows = [{'head_sha':'a'*40, 'name':'Rust tests (ubuntu-24.04)', 'status':'completed', 'conclusion':'success'},
                {'head_sha':'a'*40, 'name':'Rust tests (macos-15)', 'status':'completed', 'conclusion':'success'}]
        self.assertEqual(ci.platforms(rows, 'a'*40), {'linux','macos'})
        self.assertEqual(ci.platforms(rows, 'b'*40), set())
        rows[1]['conclusion']='skipped'
        self.assertEqual(ci.platforms(rows, 'a'*40), {'linux'})

    def test_failed_or_unfinished_job_is_not_success(self):
        for status, conclusion in [('in_progress',None), ('in_progress','success'), ('completed','failure'), ('completed','cancelled')]:
            with self.subTest(status=status,conclusion=conclusion):
                self.assertEqual(ci.platforms([{'head_sha':'a'*40,'name':'Rust tests (macos-15)','status':status,'conclusion':conclusion}], 'a'*40),set())

    def test_scans_all_pages_and_latest_attempt_only(self):
        sha='a'*40
        runs=[{'workflow_runs':[{'id':7,'run_attempt':2,'head_sha':sha,'status':'completed'}]},
              {'workflow_runs':[{'id':8,'run_attempt':1,'head_sha':sha,'status':'completed'}]}]
        def fake(path):
            if '/workflows/' in path: return runs
            if '/7/attempts/2/' in path: return [{'jobs':[{'head_sha':sha,'name':'Rust tests (ubuntu-24.04)','status':'completed','conclusion':'success'}]}]
            if '/8/attempts/1/' in path: return [{'jobs':[{'head_sha':sha,'name':'Rust tests (macos-15)','status':'completed','conclusion':'success'}]}]
            self.fail(path)
        with patch.object(ci, 'api', side_effect=fake): self.assertEqual(ci.evidence('owner/repo',sha), {'linux','macos'})

    def test_malformed_responses_and_invalid_inputs_fail_closed(self):
        with self.assertRaises(ValueError): ci.evidence('owner/repo','not-a-sha')
        with patch.object(ci, 'api', return_value=[{'workflow_runs':None}]):
            with self.assertRaises(ValueError): ci.evidence('owner/repo','a'*40)

    def test_release_gate_and_nightly_skip_use_successful_job_evidence(self):
        args=['ci_evidence','--repo','owner/repo','--sha','a'*40]
        with patch.object(ci, 'evidence', return_value={'linux'}), patch('sys.argv',args), contextlib.redirect_stderr(io.StringIO()) as err:
            self.assertEqual(ci.main(),1)
            self.assertIn('macos',err.getvalue())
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
