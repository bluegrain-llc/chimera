const {fs} = require('./common.cjs')('pre');
fs.appendFileSync(process.env.GITHUB_STATE, 'phase=pre\n');
fs.appendFileSync(process.env.GITHUB_OUTPUT, 'pre_only=must-not-leak\n');
