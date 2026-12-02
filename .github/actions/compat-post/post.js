const delay = Number(process.env.INPUT_POST_WAIT || '0');
if (delay > 0) console.log('CHIMERA_COMPAT_OBSERVATION=' + JSON.stringify({case: `post-wait-${process.env.INPUT_MARKER}`, value: true}));
const cleanup = () => {
const fs = require('fs');
const marker = process.env.INPUT_MARKER;
const order = JSON.parse(process.env.COMPAT_POST_HISTORY || '[]');
order.push(marker);
fs.appendFileSync(process.env.GITHUB_ENV, `COMPAT_POST_HISTORY=${JSON.stringify(order)}\n`);
console.log('CHIMERA_COMPAT_OBSERVATION=' + JSON.stringify({case: `post-cleanup-${marker}`, value: {order, state: process.env.STATE_marker || null, stage: process.env.STATE_stage || null}}));
if (process.env.STATE_marker !== marker) throw new Error('saved state is not isolated');
if (process.env.INPUT_FAIL_POST === 'true') process.exitCode = 1;

};
if (delay > 0) setTimeout(cleanup, delay * 1000);
else cleanup();
