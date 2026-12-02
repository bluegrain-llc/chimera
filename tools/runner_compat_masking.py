"""Independent acceptance criteria for supported synthetic secret forms."""
MARKER = 'CHIMERA_COMPAT_MASK='
MASK_CASES = {'mask-' + name for name in (
    'raw', 'base64', 'shift1', 'shift2', 'commandline', 'expression', 'json',
    'uri', 'xml', 'quotes', 'ps-pre', 'ps-post', 'overlap', 'adjacent',
    'multiline-first', 'multiline-second', 'multiline-third',
)}
OBSERVATIONS = MASK_CASES | {'mask-output-handoff'}


class MaskValidationError(ValueError):
    pass


def validate(snapshot):
    observations = snapshot['observations']
    if any(observations.get(case) != '***' for case in MASK_CASES):
        raise MaskValidationError('A required secret form was absent or unmasked')
    if observations.get('mask-output-handoff') is not True:
        raise MaskValidationError('Secret-bearing output filtering or downstream handoff differs')
    for name, required_step in (('masking','Emit supported mask forms'), ('masking-results','Verify masked output handoff')):
        job = snapshot['jobs'].get(name, {})
        if (job.get('conclusion') != 'success' or required_step not in {step['name'] for step in job.get('steps', [])}
                or any(step['conclusion'] != 'success' for step in job.get('steps', []))):
            raise MaskValidationError('Masking job/step conclusion differs: ' + name)
    annotations = snapshot['jobs']['masking']['annotations']
    expected = {('notice', 'secret=*** encoded=***'),
                ('warning', "Skip output 'encoded' since it may contain secret.")}
    observed = {(item['annotation_level'], item['message']) for item in annotations}
    if observed != expected or len(annotations) != len(expected):
        raise MaskValidationError('Masking annotations or output-filter warning differ')
    return {'masked_forms':len(MASK_CASES), 'output_handoff':True, 'annotations':len(expected)}
