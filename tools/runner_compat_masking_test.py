import contextlib
import copy
import importlib.util
import io
import json
import os
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch
import zipfile

import runner_compat as rc
from runner_compat_masking import MASK_CASES, OBSERVATIONS, MaskValidationError, validate


def evidence():
    return {'observations':dict.fromkeys(MASK_CASES, '***') | {'mask-output-handoff':True},
            'jobs':{'masking':{'conclusion':'success','steps':[{'name':'Emit supported mask forms','conclusion':'success'}],
                               'annotations':[{'annotation_level':'notice','message':'secret=*** encoded=***'},
                                              {'annotation_level':'warning','message':"Skip output 'encoded' since it may contain secret."}]},
                    'masking-results':{'conclusion':'success','steps':[{'name':'Verify masked output handoff','conclusion':'success'}]}}}


def archive(lines):
    buffer = io.BytesIO()
    with zipfile.ZipFile(buffer,'w') as output:
        output.writestr('job.txt','\n'.join(lines))
    return buffer.getvalue()


class MaskingAcceptanceTests(unittest.TestCase):
    def test_complete_evidence_is_accepted(self):
        self.assertEqual(validate(evidence()), {'masked_forms':17,'output_handoff':True,'annotations':2})

    def test_each_form_must_be_present_and_fully_masked(self):
        for case in MASK_CASES:
            for value in (None,'unmasked','***tail'):
                snapshot = evidence()
                if value is None: snapshot['observations'].pop(case)
                else: snapshot['observations'][case] = value
                with self.subTest(case=case,value=value), self.assertRaises(MaskValidationError):
                    validate(snapshot)

    def test_output_handoff_and_both_job_steps_are_required(self):
        snapshot = evidence()
        snapshot['observations']['mask-output-handoff'] = False
        with self.assertRaises(MaskValidationError): validate(snapshot)
        for name in ('masking','masking-results'):
            for mutation in ('failure','missing','step-failure'):
                snapshot = evidence()
                if mutation == 'failure': snapshot['jobs'][name]['conclusion']='failure'
                elif mutation == 'missing': snapshot['jobs'][name]['steps']=[]
                else: snapshot['jobs'][name]['steps'][0]['conclusion']='failure'
                with self.subTest(name=name,mutation=mutation), self.assertRaises(MaskValidationError): validate(snapshot)

    def test_annotations_must_publish_the_masked_notice_and_output_warning(self):
        for mutation in ('missing','unmasked','duplicate'):
            snapshot = evidence()
            annotations = snapshot['jobs']['masking']['annotations']
            if mutation == 'missing': annotations.pop()
            elif mutation == 'unmasked': annotations[0]['message']='secret=raw'
            else: annotations.append(copy.deepcopy(annotations[0]))
            with self.subTest(mutation=mutation), self.assertRaises(MaskValidationError): validate(snapshot)

    def test_plain_markers_preserve_escaped_forms_and_conflicting_duplicates_fail(self):
        line = '2026-12-02T12:00:00Z CHIMERA_COMPAT_MASK=mask-json=escaped\\"value'
        observations, _ = rc.read_observations(archive([line]))
        self.assertEqual(observations, {'mask-json':'escaped\\"value'})
        with self.assertRaises(rc.CompatibilityError):
            rc.read_observations(archive([line,'CHIMERA_COMPAT_MASK=mask-json=***']))
        for line in ('CHIMERA_COMPAT_MASK=mask-unknown=***','CHIMERA_COMPAT_MASK=mask-json'):
            with self.assertRaises(rc.CompatibilityError): rc.read_observations(archive([line]))

    def test_fixture_emits_every_supported_form_without_using_real_credentials(self):
        path = Path(__file__).resolve().parents[1] / 'tests/compatibility/masking_probe.py'
        spec = importlib.util.spec_from_file_location('mask_probe',path)
        module = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(module)
        captured = io.StringIO()
        with tempfile.TemporaryDirectory() as directory:
            command_files = {'GITHUB_OUTPUT':directory+'/output','GITHUB_STEP_SUMMARY':directory+'/summary'}
            with patch.dict(os.environ, command_files), contextlib.redirect_stdout(captured): module.main()
            self.assertTrue(Path(command_files['GITHUB_STEP_SUMMARY']).read_text())
            self.assertTrue(Path(command_files['GITHUB_OUTPUT']).read_text().startswith('encoded='))
        observations, _ = rc.read_observations(archive(captured.getvalue().splitlines()))
        self.assertEqual(set(observations),MASK_CASES)
        self.assertTrue(OBSERVATIONS <= rc.REQUIRED_BY_VERSION[10])
        self.assertNotIn('mask-output-handoff',rc.REQUIRED_BY_VERSION[9])


if __name__ == '__main__': unittest.main()
