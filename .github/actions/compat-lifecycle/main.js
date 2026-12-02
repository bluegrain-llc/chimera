const fs = require('fs');
fs.appendFileSync(process.env.GITHUB_OUTPUT, 'version=fixture-version\n');
fs.appendFileSync(process.env.GITHUB_STATE, 'main_ran=yes\n');
console.log('CHIMERA_COMPAT_OBSERVATION=' + JSON.stringify({
  case: 'lifecycle-main-' + process.env.INPUT_FAIL_POST,
  value: { pre: process.env.STATE_pre_ran || null }
}));
