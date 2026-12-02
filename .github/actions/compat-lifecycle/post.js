console.log('CHIMERA_COMPAT_OBSERVATION=' + JSON.stringify({
  case: 'lifecycle-post-' + process.env.INPUT_FAIL_POST,
  value: { pre: process.env.STATE_pre_ran || null, main: process.env.STATE_main_ran || null }
}));
if (process.env.INPUT_FAIL_POST === 'true') process.exitCode = 1;
