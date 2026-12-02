"""Synthetic output for native-runner workflow-command comparisons."""
import json
import os
import sys
from pathlib import Path

FILE = 'tests/compatibility/data/a.txt'
mode = sys.argv[1]
if mode == 'annotations':
    print(f'::NoTiCe FiLe={FILE},LiNe=2,endLine=2,col=3,endColumn=7,title=Mixed%2C title::command notice')
    print(f'::WaRnInG file={FILE},line=4::command warning')
    print(f'prefix ##[ErRoR file={FILE};line=6;title=Legacy]legacy error')
    secret = 'annotation-' + 'sensitive-marker'
    print('::add-mask::' + secret)
    print(f'::warning file={FILE},line=8::masked {secret}')
    print('::echo::on')
    print('::set-output NAME=legacy::visible')
    print('::echo::off')
elif mode == 'pause':
    print('::stop-commands::fixture-stop-token-8')
    print('::error::ignored within paused handler')
    print('::set-output name=local_ignored::hidden')
    print('prefix ##[FIXTURE-STOP-TOKEN-8]')
    print('::set-output name=local_resumed::visible')
    print('::stop-commands::fixture-stop-token-8')
elif mode == 'resume':
    print(f'::error file={FILE},line=10::fresh step error command')
    print('::set-output name=ignored::hidden')
    print('prefix ##[FIXTURE-STOP-TOKEN-8]')
    print('::set-output name=observed::resumed')
elif mode == 'register':
    print('::add-matcher::.github/actions/compat-commands/matchers.json')
    print(f'COMPAT_FILE {FILE}')
elif mode == 'match':
    print('COMPAT_LINE 11: unshared process state')
    print(f'COMPAT_FILE {FILE}')
    print('COMPAT_LINE 12: multiline first')
    print('COMPAT_LINE 13: multiline second')
    print(f'COMPAT_SINGLE {FILE}:3:2:E8: single matcher warning')
    print(f'\x1b[31mCOMPAT_SINGLE {FILE}:5:4:E8: ansi matcher warning\x1b[0m')
elif mode == 'remove':
    print('::remove-matcher::.github/actions/compat-commands/remove.json')
    print(f'COMPAT_SINGLE {FILE}:1:1:E8: removed single warning')
elif mode == 'isolation':
    print(f'COMPAT_SINGLE {FILE}:1:1:E8: isolated matcher warning')
    print(f'::error file={FILE},line=1::job isolation error command')
    print('CHIMERA_COMPAT_OBSERVATION='+json.dumps({'case':'command-isolation','value':True}))
elif mode == 'caps':
    for number in range(1,13):
        print(f'::warning file={FILE},line={number}::cap {number}')
    print('CHIMERA_COMPAT_OBSERVATION='+json.dumps({'case':'command-caps','value':True}))
elif mode == 'invalid':
    case = sys.argv[2]
    Path('invalid-matcher.json').write_text('{"problemMatcher":[{"owner":"bad","pattern":[{"regexp":"(","message":0}]}]}')
    commands = {'output':'::set-output::missing-name','echo':'::echo::invalid',
                'file':'::add-matcher::absent-command-matcher.json',
                'pattern':'::add-matcher::invalid-matcher.json',
                'insecure':'::set-env name=COMPAT_UNSAFE::value'}
    print(commands[case])
elif mode == 'opt-in':
    print('::set-env name=COMPAT_LEGACY_ENV::allowed')
    print('::set-env name=NODE_OPTIONS::--trace-warnings')
elif mode == 'values':
    print('CHIMERA_COMPAT_OBSERVATION='+json.dumps({'case':'command-values','value':{key:os.environ[key] for key in ['LEGACY','OBSERVED','IGNORED','LOCAL_IGNORED','LOCAL_RESUMED']}}))
elif mode == 'opt-in-value':
    print('CHIMERA_COMPAT_OBSERVATION='+json.dumps({'case':'command-opt-in','value':os.environ.get('COMPAT_LEGACY_ENV')}))
else:
    raise ValueError('Unknown command fixture mode')
