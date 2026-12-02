"""Validate file-command behavior against fixed expectations, independently of equality."""

MODES = ('prepare','valid','check-valid','malformed-env','malformed-output',
         'malformed-state','empty-output','empty-env','empty-env-again','unicode-path','restricted','composite','check','directory','missing','cleanup')
OBSERVATIONS = {'files-' + mode for mode in MODES} | {
    'files-node-' + marker + '-' + stage
    for marker in ('standalone','nested') for stage in ('pre','main','post')
} | {'files-io-cleanup-directory', 'files-io-cleanup-missing'}
PRIMARY = "Unable to process file command '{}' successfully."
BLOCKED = "Can't store NODE_OPTIONS output parameter using '$GITHUB_ENV' command."
DETAILS = ("Invalid format 'invalid environment line'", 'Invalid value. EOF marker missing new line.',
           "Invalid format 'invalid state line'", "Value cannot be null. (Parameter 'name')",
           "Invalid format 'invalid lifecycle state'", "Invalid format 'invalid composite file'",
           "Value cannot be null. (Parameter 'name')", "Value cannot be null. (Parameter 'name')")


class FileValidationError(ValueError):
    pass


def validate(snapshot):
    observations = snapshot['observations']
    if any(observations.get(case) is not True for case in OBSERVATIONS):
        raise FileValidationError('Missing file-command observation')
    jobs = snapshot['jobs']
    for name, conclusion in (('file-commands','success'), ('file-command-io (directory)','failure'),
                             ('file-command-io (missing)','success')):
        job = jobs[name]
        if job['conclusion'] != conclusion:
            raise FileValidationError('File-command job conclusion differs: ' + name)
        steps = job['steps']
        for step in steps:
            expected = 'failure' if name.endswith('(directory)') and step['name'] == 'Replace or remove command files' else 'success'
            if step['conclusion'] != expected:
                raise FileValidationError('File-command step conclusion differs: ' + step['name'])
    errors = [item['message'] for item in jobs['file-commands']['annotations']
              if item['annotation_level'] == 'failure']
    expected = [PRIMARY.format(kind) for kind in ('env','env','env','env','state','state','output','output')]
    expected += [BLOCKED, BLOCKED, *DETAILS]
    if sorted(errors) != sorted(expected):
        raise FileValidationError('File-command processing annotations differ')
    directory_errors = [item['message'] for item in jobs['file-command-io (directory)']['annotations']
                        if item['annotation_level'] == 'failure']
    if (len(directory_errors) != 2 or directory_errors.count(PRIMARY.format('env')) != 1 or
            sum(message.startswith("Access to the path '") and message.endswith("' is denied.")
                for message in directory_errors) != 1):
        raise FileValidationError('Directory command file needs primary and detail annotations')
    if any(item['annotation_level'] == 'failure'
           for item in jobs['file-command-io (missing)']['annotations']):
        raise FileValidationError('Missing command files must be ignored')
    if observations.get('suite', {}).get('containers'):
        if (observations.get('files-docker') is not True or observations.get('files-container') is not True or
                jobs['file-command-container']['conclusion'] != 'success'):
            raise FileValidationError('Container command-file propagation differs')
    return {'observations':len(OBSERVATIONS), 'processing_annotations':len(expected),
            'io_cases':2, 'containers':bool(observations.get('suite', {}).get('containers'))}
