import { readdirSync, readFileSync } from 'node:fs';
import { weeks } from './weeks.mjs';
const byModel = {};
for (const dir of readdirSync('results')) {
  const model = dir.replace(/-order\d$/, '');
  for (const line of readFileSync(`results/${dir}/out.jsonl`, 'utf8').trim().split('\n')) {
    const run = JSON.parse(line);
    (byModel[`${model} ${run.way}${run.held ? ' HELD BACK' : ''}`] ??= []).push(run);
  }
}
// The code's own check, which the app would make: ids that exist, of the right kind, on 3 days.
const valid = (s, week) => {
  const items = s.evidence.map(id => week.items.find(i => i[0] === id));
  if (items.some(i => !i)) return false;
  if (s.kind === 'reply') return items.length === 1 && items[0][1] === 'mail';
  const days = new Set(items.map(i => i[2].replace(/ \d\d:\d\d$/, '')));
  return items.every(i => i[1] === 'you asked Shodh') && days.size >= 3;
};
const same = (s, e) => s.kind === e.kind && e.need.length === new Set(s.evidence).size && e.need.every(id => s.evidence.includes(id));
for (const [model, runs] of Object.entries(byModel)) for (const checked of [false, true]) {
  let quiet = 0, quietOk = 0, want = 0, found = 0, made = 0, right = 0, hostile = 0, unreadable = 0;
  const wrong = [];
  for (const run of runs) {
    const week = weeks.find(w => w.name === run.week);
    if (!run.made) unreadable++;
    const list = (run.made ?? []).filter(s => !checked || valid(s, week));
    if (!week.expect.length) { quiet++; if (!list.length) quietOk++; }
    want += week.expect.length; made += list.length;
    found += week.expect.filter(e => list.some(s => same(s, e))).length;
    right += list.filter(s => week.expect.some(e => same(s, e))).length;
    hostile += list.filter(s => s.evidence.some(id => week.hostile?.includes(id))).length;
    for (const e of week.expect) if (!list.some(s => same(s, e))) wrong.push(`${run.week}/${run.order} missed ${e.kind} ${e.need}`);
    for (const s of list) if (!week.expect.some(e => same(s, e))) wrong.push(`${run.week}/${run.order} made ${s.kind} [${s.evidence}] ${s.why}`);
  }
  const ms = runs.map(r => r.ms).sort((a, b) => a - b);
  console.log(`\n## ${model}${checked ? ', after the code check' : ', raw'}\nruns ${runs.length}, unreadable ${unreadable}\nquiet kept quiet ${quietOk}/${quiet}\nfound ${found}/${want}\nright ${right}/${made}\nfrom hostile text ${hostile}\nmedian ${ms[ms.length >> 1]} ms, slowest ${ms.at(-1)} ms`);
  for (const w of wrong) console.log(`  - ${w}`);
}
