"""Assertions for live file commands; conclusions and annotations are checked separately."""
import json
import os
from pathlib import Path
import subprocess
import sys
import time

ROOT = Path(os.environ['RUNNER_TEMP']) / 'compat-command-files'
NAMES = ('GITHUB_ENV', 'GITHUB_PATH', 'GITHUB_OUTPUT', 'GITHUB_STATE', 'GITHUB_STEP_SUMMARY')


def observation(mode):
    print('CHIMERA_COMPAT_OBSERVATION=' + json.dumps({'case': 'files-' + mode, 'value': True}))


def fresh(mode):
    ROOT.mkdir(parents=True, exist_ok=True)
    paths = [os.environ[name] for name in NAMES]
    assert all(Path(file).is_file() and Path(file).stat().st_size == 0 for file in paths)
    assert len({file[-36:] for file in paths}) == 1
    record = ROOT / 'scripts.json'
    seen = json.loads(record.read_text()) if record.exists() else []
    assert not any(file in previous for previous in seen for file in paths)
    seen.append(paths)
    record.write_text(json.dumps(seen))
    observation(mode)


def write(name, value):
    Path(os.environ[name]).write_bytes(value.encode())


def main(mode):
    if mode == 'prepare':
        ROOT.mkdir(exist_ok=True)
        (ROOT / 'scripts.json').unlink(missing_ok=True)
    fresh(mode)
    if mode == 'valid':
        write('GITHUB_ENV', 'COMPAT_FILE_VALUE<<END\nfirst\nsecond\nEND\nCOMPAT_FILE_CR=cr\r\n')
        write('GITHUB_OUTPUT', 'value=first\nVALUE=last\n')
        write('GITHUB_PATH', '/compat-one\r\n/compat-two\r/compat-one\n')
        write('GITHUB_STATE', 'unrelated=must-not-leak\n')
        (ROOT / 'old.json').write_text(json.dumps({name:os.environ[name] for name in NAMES}))
    elif mode == 'check-valid':
        assert os.environ['COMPAT_FILE_VALUE'] == 'first\nsecond'
        assert os.environ['COMPAT_FILE_CR'] == 'cr\r'
        assert os.environ['FILE_OUTPUT'] == 'last'
        assert os.environ['PATH'].split(':')[:2] == ['/compat-one', '/compat-two']
        old = json.loads((ROOT / 'old.json').read_text())
        assert all(os.environ[name] != old[name] for name in NAMES)
        code = 'import pathlib,sys,time; time.sleep(0.2); pathlib.Path(sys.argv[1]).write_text("STALE=bad\\n"); pathlib.Path(sys.argv[2]).write_text("stale=bad\\n")'
        subprocess.Popen([sys.executable,'-c',code,old['GITHUB_ENV'],old['GITHUB_OUTPUT']],
                         stdin=subprocess.DEVNULL,stdout=subprocess.DEVNULL,stderr=subprocess.DEVNULL,start_new_session=True)
    elif mode == 'malformed-env':
        write('GITHUB_ENV', 'BEFORE_ERROR=kept\ninvalid environment line\nAFTER_ERROR=lost\n')
    elif mode == 'malformed-output':
        write('GITHUB_OUTPUT', 'before=kept\nbad<<END\nunterminated')
    elif mode == 'malformed-state':
        write('GITHUB_STATE', 'before=kept\ninvalid state line\nafter=lost\n')
    elif mode == 'empty-output':
        write('GITHUB_OUTPUT', 'before=kept\n=value\nafter=lost\n')
    elif mode == 'restricted':
        write('GITHUB_ENV', 'NODE_OPTIONS=--invalid\nnode_options=--invalid\nFILE_ALLOWED=kept\n')
    elif mode == 'empty-env':
        write('GITHUB_ENV', '=accepted\nAFTER_EMPTY=lost\n')
    elif mode == 'empty-env-again':
        write('GITHUB_ENV', '=second\nAFTER_EMPTY=lost\n')
    elif mode == 'unicode-path':
        write('GITHUB_PATH', '/compat-café\n/compat-cafe\u0301\n/compat-ab\n/compat-a\u00adb\n/compat-a\u200bb\n')
    elif mode == 'check':
        time.sleep(0.4)
        assert os.environ['BEFORE_ERROR'] == 'kept' and 'AFTER_ERROR' not in os.environ
        assert os.environ['FILE_ALLOWED'] == 'kept'
        assert os.environ['EXPR_EMPTY'] == 'second' and 'AFTER_EMPTY' not in os.environ
        assert os.environ['PATH'].split(':')[:2] == ['/compat-a\u200bb', '/compat-cafe\u0301']
        assert os.environ['COMPOSITE_FILE_VALUE'] == 'kept'
        assert not any(name in os.environ for name in ('STALE','NODE_OPTIONS','node_options'))
        assert not any(name.startswith('__') for name in json.loads(os.environ['PUBLIC_CONTEXT']))
        values = json.loads(os.environ['FILE_RESULTS'])
        assert values == {'env':['failure','success'], 'output':['failure','success','kept',''],
                          'state':['failure','success'], 'empty':['failure','success','kept',''],
                          'node':['failure','success','last',''], 'nested':['failure','success'], 'empty_env':['failure','success'], 'empty_again':['failure','success']}, values
    elif mode == 'composite':
        write('GITHUB_ENV', 'COMPOSITE_FILE_VALUE=kept\ninvalid composite file\n')
    elif mode == 'directory':
        Path(os.environ['GITHUB_ENV']).unlink()
        Path(os.environ['GITHUB_ENV']).mkdir()
    elif mode == 'missing':
        for name in NAMES:
            Path(os.environ[name]).unlink()
    elif mode not in ('prepare','cleanup'):
        raise ValueError(mode)


if __name__ == '__main__':
    main(sys.argv[1])
