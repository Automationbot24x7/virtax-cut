// Smoke test the public replay using only Node's built-ins. No browser required.
const fs = require('node:fs');
const path = require('node:path');
const assert = require('node:assert/strict');
const file = name => fs.readFileSync(path.join(__dirname,'../docs',name),'utf8');
const model = new Function('crypto',file('run.js')+'\n'+file('replay.js').split('function table(')[0]+
  '\nreturn {lab,checkSeal};')(require('node:crypto').webcrypto);

(async()=>{
  const {lab,checkSeal}=model;
  for (const mode of ['channel','service']){
    const data=lab[mode];
    assert(await checkSeal(data));
    const changed=structuredClone(data);
    changed.cut.env+='a';
    for(const item of Object.values(changed.labels)) item['cut-env']+='a';
    assert.equal(await checkSeal(changed),false);
  }
  const damaged=structuredClone(lab.channel);
  const label=Object.values(damaged.labels)[0];
  label['cut-journal-99']=label['cut-journal-02'];
  delete label['cut-journal-02'];
  assert.equal(await checkSeal(damaged),false);
  console.log('Replay verifies both point groups and rejects relabeling or missing chunks.');
})().catch(err=>{console.error(err);process.exitCode=1;});
