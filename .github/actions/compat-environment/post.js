require('fs').appendFileSync(process.env.GITHUB_ENV, 'DEPLOY_URL=https://example.invalid/post\n');
console.log('CHIMERA_COMPAT_OBSERVATION=' + JSON.stringify({case: 'deployment-post', value: true}));
process.exitCode = 7;
