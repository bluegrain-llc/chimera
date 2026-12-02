import copy
import unittest

import runner_compat_files as files


def snapshot():
    messages = [files.PRIMARY.format(kind) for kind in ('env','env','env','env','state','state','output','output')]
    messages += [files.BLOCKED, files.BLOCKED, *files.DETAILS]
    jobs = {'file-commands':{'conclusion':'success','steps':[{'name':'Check command results and isolation','conclusion':'success'}],
                            'annotations':[{'annotation_level':'failure','message':message} for message in messages]}}
    for mode in ('directory', 'missing'):
        jobs['file-command-io ('+mode+')'] = {
            'conclusion':'failure' if mode == 'directory' else 'success',
            'steps':[{'name':'Replace or remove command files','conclusion':'failure' if mode == 'directory' else 'success'},
                     {'name':'Observe IO cleanup','conclusion':'success'}],
            'annotations':([{'annotation_level':'failure','message':message} for message in
                            (files.PRIMARY.format('env'),"Access to the path '<ROOT>/set_env_test' is denied.")] if mode == 'directory' else [])}
    return {'observations':dict.fromkeys(files.OBSERVATIONS,True),'jobs':jobs}


class FileAcceptanceTests(unittest.TestCase):
    def test_accepts_complete_evidence(self):
        self.assertEqual(files.validate(snapshot())['processing_annotations'],18)

    def test_rejects_missing_or_false_observation(self):
        for value in (None,False):
            evidence=snapshot(); evidence['observations']['files-check']=value
            with self.assertRaisesRegex(files.FileValidationError,'observation'):
                files.validate(evidence)

    def test_rejects_missing_and_extra_processing_diagnostics(self):
        for mutate in (lambda items:items.pop(),lambda items:items.append(copy.deepcopy(items[0]))):
            evidence=snapshot(); mutate(evidence['jobs']['file-commands']['annotations'])
            with self.assertRaisesRegex(files.FileValidationError,'annotations'):
                files.validate(evidence)

    def test_rejects_failed_assertion_step_or_ignored_command_result(self):
        for job,step in (('file-commands',0),('file-command-io (directory)',0)):
            evidence=snapshot(); evidence['jobs'][job]['steps'][step]['conclusion']='failure' if step==0 and job=='file-commands' else 'success'
            with self.assertRaisesRegex(files.FileValidationError,'step conclusion'):
                files.validate(evidence)

    def test_missing_files_are_successful_without_annotations(self):
        evidence=snapshot(); evidence['jobs']['file-command-io (missing)']['annotations']=[{'annotation_level':'failure','message':'bad'}]
        with self.assertRaisesRegex(files.FileValidationError,'ignored'):
            files.validate(evidence)

    def test_container_observations_are_required_when_enabled(self):
        evidence=snapshot(); evidence['observations']['suite']={'containers':True}
        with self.assertRaisesRegex(files.FileValidationError,'Container'):
            files.validate(evidence)

    def test_unrelated_node_deprecation_warning_does_not_change_missing_file_result(self):
        evidence=snapshot()
        evidence['jobs']['file-command-io (missing)']['annotations']=[{'annotation_level':'warning','message':'Node.js 20 is deprecated.'}]
        self.assertEqual(files.validate(evidence)['io_cases'],2)

    def test_directory_detail_must_match_native_error_form(self):
        evidence=snapshot()
        evidence['jobs']['file-command-io (directory)']['annotations'][1]['message']='Is a directory (os error 21)'
        with self.assertRaisesRegex(files.FileValidationError,'Directory'):
            files.validate(evidence)
