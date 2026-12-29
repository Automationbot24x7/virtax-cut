'use strict';
const one = s => document.querySelector(s);
const rootURL = 'https://github.com/Automationbot24x7/virtax-cut/blob/main/evidence/lab/race/';
const txt = (id,s) => {one('#'+id).textContent=s;};
let branch='red', step=2, revision=0;

function u64(n) {
  const bytes=new Uint8Array(8);
  new DataView(bytes.buffer).setBigUint64(0,BigInt(n));
  return bytes;
}
const bytes = x => typeof x==='string' ? new TextEncoder().encode(x) : x;
async function checkSeal({cut:w,labels}){
  const parts=['cut-v1-group',w.id,w.env,w.vnet,u64(w.at),w.via,w.how];
  if (Object.keys(labels).length!==w.points.length) return false;
  for(const p of w.points){
    const item=labels[p.point];
    const keys={done:'yes',id:w.id,member:p.member,env:w.env,at:String(w.at),
      via:w.via,vip:p.vip,vnet:w.vnet,how:w.how,seal:w.seal,of:String(w.points.length)};
    if(!item || Object.keys(keys).some(k=>item['cut-'+k]!==keys[k]))return false;
    const encoded=p.journal||'';
    const ids=Object.keys(item).filter(k=>k.startsWith('cut-journal-')).sort();
    if(ids.length!==Math.ceil(encoded.length/240) ||
      ids.some((key,i)=>key!=='cut-journal-'+String(i).padStart(2,'0') ||
        item[key]!==encoded.slice(i*240,(i+1)*240)))return false;
    const binary=atob(encoded.replace(/-/g,'+').replace(/_/g,'/'));
    parts.push(p.member,p.vip,p.point,Uint8Array.from(binary,c=>c.charCodeAt(0)));
  }
  const body=parts.map(bytes).flatMap(part=>[...u64(part.length),...part]);
  const result=await crypto.subtle.digest('SHA-256',new Uint8Array(body));
  return Array.from(new Uint8Array(result),x=>x.toString(16).padStart(2,'0')).join('')===w.seal;
}

function table(w){
  const rows=[['To cache','Trimmed','Injected','Sent','Issued']];
  for(const role of ['red','blue']){
    const vip = w.points.find(p=>p.member===role).vip;
    const edge = w.links.find(e=>e.from===vip && e.to==='10.200.0.1');
    rows.push([role,edge.trimmed,edge.received,edge.transmitted,edge.issued]);
  }
  const t=document.createElement('table');
  for(const [i,row] of rows.entries()){
    const tr=t.insertRow();
    for(const x of row){
      const cell=document.createElement(i?'td':'th');
      cell.textContent=String(x);
      tr.append(cell);
    }
  }
  one('#links').append(t);
}

async function draw(){
  const rev=++revision;
  const control=branch==='neither';
  const mode=control?'service':'channel';
  const {run,closed}=lab[branch];
  const {cut}=lab[mode];
  const reply=[closed.empty,run.first,run.final][step];
  const winner=reply.match(/VALUE seat 0 \d+\n(\w+)/)?.[1];
  const visits=reply.match(/VALUE visits 0 \d+\n(\d+)/)[1];
  const adds=Number(reply.match(/STAT cmd_set (\d+)/)[1])-1;
  const cache=run.status?.find(x=>x.member==='cache').relay;
  const more=control?0:cache.duplicates-closed.status.find(x=>x.member==='cache').relay.duplicates;
  document.querySelectorAll('[data-fork]').forEach(el=>el.setAttribute('aria-pressed',el.dataset.fork===branch));
  document.querySelectorAll('[data-step]').forEach(el=>{
    el.setAttribute('aria-pressed',Number(el.dataset.step)===step);
    el.disabled=control && el.dataset.step==='1';
  });
  txt('which',control?'DROPPING CONTROL':'JOURNAL FORK');
  txt('source','CUT / '+cut.id.slice(0,12));
  for(const role of ['red','blue']){
    const lane=one('.lane.'+role);
    const isFirst=winner===role;
    lane.classList.toggle('lost',control);
    const done=step===2 || isFirst;
    one('.lane.'+role+' em').textContent=control?'LOST':!done?'HELD':isFirst?'WON':'TOO LATE';
    lane.style.setProperty('--position',control?'55%':done?'99%':'20%');
  }
  txt('winner',winner ? winner==='red'?'Red':'Blue' : 'Empty');
  one('#winner').style.color=winner?'var(--'+winner+')':'#fff';
  txt('visits',visits);
  txt('adds',adds);
  const color=branch==='red'?'Red':'Blue';
  const other=branch==='red'?'blue':'red';
  const copy=control ? ['Both claims were lost.', 'This separate cut uses address translation alone. After recording the empty seat, two fresh clients proved the cache was reachable.']
    :step===0 ? ['Nobody owns the seat.', 'The points contain both missing requests and the increment that reached the cache. Both client programs have already exited.']
    :step===1 ? [color+' claims the seat.', 'The '+other+' sender is delayed. Memcached adds a key only when it does not already exist.']
    : [color+' keeps the seat.', 'Both claims arrived. The cache relay rejected '+more+' more duplicate packets after restore. The visit counter stayed at one.'];
  txt('outcome',copy[0]);
  txt('explanation',copy[1]);
  txt('raw',reply.split('\n').filter(s=>!s.startsWith('STAT ')||/^STAT (cmd_set|incr_hits|curr_items) /.test(s)).join('\n'));
  txt('readLabel',run.name.toUpperCase()+' / '+['CLOSED','FIRST','FINAL'][step]);
  one('#reply').href=rootURL+mode+'/'+(step?branch:run.name+'-closed')+'.json';
  one('#labels').href=rootURL+mode+'/labels.json';
  txt('linkTitle',control?'Ingress filter':'Sender journals');
  one('#links').replaceChildren();
  if(control){
    const note=document.createElement('pre');
    note.textContent=lab.service.sent.partition.match(/udp dport \d+ counter packets \d+ bytes \d+ drop/)[0].replace(' counter','\ncounter');
    one('#links').append(note);
    txt('journal','The cache dropped the original UDP requests. The control has no journal from which to replay either packet.');
  }else{
    table(cut);
    txt('journal','Red sent the increment and a claim. Only the increment reached the cache. Its receipt was blocked, so the sender kept both packets. Blue kept its single claim.');
  }
  txt('digest',cut.seal);
  txt('verified','Checking the recorded labels…');
  try{
    const ok=await checkSeal(lab[mode]);
    if(rev===revision)txt('verified',ok?'✓ Seal matches all three point labels':'Label or seal mismatch');
  }catch{
    if(rev===revision)txt('verified','Verification unavailable. Run tools/check_race.py locally.');
  }
}
document.querySelectorAll('[data-fork]').forEach(b=>b.onclick=()=>{
  branch=b.dataset.fork;
  step=2;
  draw();
});
document.querySelectorAll('[data-step]').forEach(b=>b.onclick=()=>{
  step=Number(b.dataset.step);
  draw();
});
draw();
