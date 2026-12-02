const {fs} = require('./common.cjs')('post');
if (process.env.STATE_phase !== 'last' || process.env.STATE_PHASE || process.env.STATE_after) throw Error('state propagation');
fs.appendFileSync(process.env.GITHUB_OUTPUT, 'value=post-must-not-publish\n');
