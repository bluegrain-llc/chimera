const fs = require('fs');
fs.appendFileSync(process.env.GITHUB_STATE, 'pre_ran=yes\n');
console.log('CHIMERA_COMPAT_OBSERVATION=' + JSON.stringify({
  case: 'lifecycle-pre-' + process.env.INPUT_FAIL_POST,
  value: { pre: true }
}));
