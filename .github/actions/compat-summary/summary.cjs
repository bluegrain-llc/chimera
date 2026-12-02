const fs = require('fs');
module.exports = stage => {
  const marker = process.env.INPUT_MARKER || 'standalone';
  const file = process.env.GITHUB_STEP_SUMMARY;
  const fresh = fs.statSync(file).size === 0;
  if (!fresh) throw new Error('Summary command file was not fresh');
  fs.writeFileSync(file, `## Summary Node ${marker} ${stage}\n`);
  console.log('CHIMERA_COMPAT_OBSERVATION=' + JSON.stringify({case: `summary-node-${marker}-${stage}`, value: fresh}));
};
