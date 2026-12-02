require('./state').record('main');
if (process.env.INPUT_FAIL_MAIN === 'true') process.exitCode = 1;
if (process.env.INPUT_WAIT === 'true') {
  const fs = require('fs');
  const path = require('path');
  const identity = process.env.INPUT_READY_ID;
  if (!/^[a-f0-9]{32}$/.test(identity)) throw new Error('invalid fixture identity');
  fs.writeFileSync(path.join(process.env.RUNNER_TEMP, `compat-post-ready-${identity}`), 'ready');
  setInterval(() => {}, 1000);
}
