"""Synthetic secrets only: exercise the runner's log/summary masking boundary."""
import base64
import json
import os
from pathlib import Path
from urllib.parse import quote


def register(value):
    value = value.replace('%', '%25').replace('\r', '%0D').replace('\n', '%0A')
    print('::add-mask::' + value, flush=True)


def main():
    secret = 'compat-live-9371\'"/&+tail-secret-part'
    register(secret)
    encoded = base64.b64encode(secret.encode()).decode()
    plus = secret.index('&+')
    values = {
        'raw': secret,
        'base64': encoded,
        'shift1': base64.b64encode(secret.encode()[1:]).decode(),
        'shift2': base64.b64encode(secret.encode()[2:]).decode(),
        'commandline': secret.replace('"', '\\"'),
        'expression': secret.replace("'", "''"),
        'json': json.dumps(secret, ensure_ascii=False)[1:-1],
        'uri': quote(secret, safe='-._~'),
        'xml': ''.join({'<':'&lt;', '>':'&gt;', '&':'&amp;', "'":'&apos;', '"':'&quot;'}.get(c, c) for c in secret),
        'ps-pre': secret[:plus+2],
        'ps-post': secret[plus+3:],
    }
    register('"quoted-compat-4826"')
    values['quotes'] = 'quoted-compat-4826'
    for value in ('overlap-first-XYZ', 'XYZ-overlap-second', 'adjacent-first123', 'adjacent-second456'):
        register(value)
    values['overlap'] = 'overlap-first-XYZ-overlap-second'
    values['adjacent'] = 'adjacent-first123adjacent-second456'
    register('  first-compat-value\rsecond-compat-value\n third-compat-value  ')
    for name in ('first', 'second', 'third'):
        values['multiline-' + name] = name + '-compat-value'
    for name, value in values.items():
        print('CHIMERA_COMPAT_MASK=mask-' + name + '=' + value)
    Path(os.environ['GITHUB_STEP_SUMMARY']).write_text(''.join(name + '=' + value + '\n' for name, value in values.items()))
    Path(os.environ['GITHUB_OUTPUT']).write_text('encoded=' + encoded + '\n')
    print('::notice::secret=' + secret + ' encoded=' + encoded)


if __name__ == '__main__':
    main()
