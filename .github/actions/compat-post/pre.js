require('./state').record('pre');
if (process.env.INPUT_FAIL_PRE === 'true') process.exitCode = 1;
