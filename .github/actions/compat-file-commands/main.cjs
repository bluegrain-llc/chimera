const {fs} = require('./common.cjs')('main');
if (process.env.STATE_phase !== 'pre' || process.env.STATE_unrelated) throw Error('state isolation');
console.log('::save-state name=phase::stream');
fs.appendFileSync(process.env.GITHUB_STATE, 'phase=first\nPHASE=last\n');
if (process.env.INPUT_MALFORMED === 'true') fs.appendFileSync(process.env.GITHUB_STATE, 'invalid lifecycle state\nafter=lost\n');
console.log('::set-output name=value::stream');
fs.appendFileSync(process.env.GITHUB_OUTPUT, 'value=first\nVALUE=last\n');
