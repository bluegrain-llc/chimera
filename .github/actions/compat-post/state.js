const fs = require('fs');
exports.record = (stage) => {
  const marker = process.env.INPUT_MARKER;
  fs.appendFileSync(process.env.GITHUB_STATE, `marker=${marker}\nstage=${stage}\n`);
  console.log('CHIMERA_COMPAT_OBSERVATION=' + JSON.stringify({case: `post-${stage}-${marker}`, value: true}));
};
