const fs = require('fs');
const path = require('path');
module.exports = stage => {
  const marker = process.env.INPUT_MARKER;
  const names = ['GITHUB_ENV','GITHUB_PATH','GITHUB_OUTPUT','GITHUB_STATE','GITHUB_STEP_SUMMARY'];
  const paths = names.map(name => process.env[name]);
  if (paths.some(file => fs.statSync(file).size !== 0)) throw Error('nonempty command file');
  if (new Set(paths.map(file => file.slice(-36))).size !== 1) throw Error('unshared suffix');
  const root = path.join(process.env.RUNNER_TEMP, 'compat-command-files');
  fs.mkdirSync(root, {recursive:true});
  const record = path.join(root, marker + '.json');
  const seen = fs.existsSync(record) ? JSON.parse(fs.readFileSync(record)) : [];
  if (seen.some(previous => paths.some(file => previous.includes(file)))) throw Error('reused command file');
  seen.push(paths);
  fs.writeFileSync(record, JSON.stringify(seen));
  console.log('CHIMERA_COMPAT_OBSERVATION='+JSON.stringify({case:'files-node-'+marker+'-'+stage,value:true}));
  return {fs,marker};
};
