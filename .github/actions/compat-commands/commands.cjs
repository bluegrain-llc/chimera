module.exports = function(stage) {
  const file = 'tests/compatibility/data/a.txt';
  if (stage === 'post') {
    console.log('::add-matcher::.github/actions/compat-commands/matchers.json');
    console.log('COMPAT_LINE 77: unshared process state');
    console.log(`COMPAT_FILE ${file}`);
    console.log('COMPAT_LINE 22: node post multiline warning');
  }
  console.log(`::notice file=${file},line=2,title=Node ${stage}::node ${stage} notice`);
  if (stage !== 'pre') {
    console.log(`COMPAT_SINGLE ${file}:2:3:E8: node ${stage} matcher warning`);
    console.log(`COMPAT_FILE ${file}`);
  }
  if (stage === 'post') {
    console.log('::remove-matcher::.github/actions/compat-commands/remove.json');
  }
  console.log('CHIMERA_COMPAT_OBSERVATION=' + JSON.stringify({case:'command-node-' + stage,value:true}));
};
