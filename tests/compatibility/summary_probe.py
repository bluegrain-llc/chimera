"""Write synthetic summaries; published contents are verified separately from logs."""
import json
import os
from pathlib import Path
import sys

mode = sys.argv[1]
summary = Path(os.environ['GITHUB_STEP_SUMMARY'])
fresh = summary.is_file() and summary.stat().st_size == 0
if not fresh:
    raise RuntimeError('Summary command file was not fresh')
if mode == 'first':
    print('::add-mask::summary-sensitive-one%0Asummary-sensitive-two', flush=True)
    summary.write_bytes(b'# Summary first\r\nsummary-sensitive-one\rsummary-sensitive-two')
elif mode == 'overwrite':
    summary.write_text('discarded summary')
    summary.write_text('## Summary overwritten\n')
elif mode == 'delete':
    summary.write_text('deleted summary')
    summary.unlink()
elif mode == 'empty':
    pass
elif mode == 'oversize':
    summary.write_bytes(b'x' * 1048577)
elif mode == 'processing':
    summary.write_text('unpublished processing summary')
    Path(str(summary) + '-scrubbed').mkdir()
else:
    raise ValueError(mode)
print('CHIMERA_COMPAT_OBSERVATION=' + json.dumps({'case': 'summary-' + mode, 'value': fresh}))
