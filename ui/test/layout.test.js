// Run with `npm test`. The maps come from the program itself, so this checks
// what a person really gets to see.
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { test } from 'node:test';
import { layout, route } from '../src/layout.js';

const molda = process.env.MOLDA ?? '../target/debug/molda';
const read = (cloud, ...more) =>
  JSON.parse(execFileSync(molda, ['demo', cloud, '--json', '--no-open', ...more], { maxBuffer: 1 << 26 }));
const within = (a, b) =>
  a.x >= b.x - 1e-6 && a.z >= b.z - 1e-6 && a.x + a.w <= b.x + b.w + 1e-6 && a.z + a.d <= b.z + b.d + 1e-6;
const touch = (a, b) =>
  a.x < b.x + b.w - 1e-6 && b.x < a.x + a.w - 1e-6 && a.z < b.z + b.d - 1e-6 && b.z < a.z + a.d - 1e-6;

for (const cloud of ['aws', 'azure', 'google', 'hetzner']) {
  for (const more of [[], ['--plan']]) {
    for (const all of [false, true]) {
      test(`${cloud} ${more} ${all ? 'with small parts' : ''}`, () => {
        const map = read(cloud, ...more);
        const plan = layout(map, all);
        const at = new Map(plan.floors.map((f) => [f.floor.id, f]));
        for (const n of [...plan.floors, ...plan.spots]) {
          for (const k of ['x', 'z', 'level']) assert.ok(Number.isFinite(n[k]), k);
        }
        // Every floor lies on the one it belongs to, and beside its neighbours.
        for (const f of plan.floors) {
          if (f.floor.parent) assert.ok(within(f, at.get(f.floor.parent)), `${f.floor.id} sticks out`);
          for (const g of plan.floors) {
            if (f !== g && f.floor.parent === g.floor.parent) {
              assert.ok(!touch(f, g), `${f.floor.id} and ${g.floor.id} overlap`);
            }
          }
        }
        const tile = (s) => ({ x: s.x - 1, z: s.z - 1, w: 2, d: 2 });
        for (const s of plan.spots) {
          const home = at.get(s.spot.floor);
          if (home) assert.ok(within(tile(s), home), `${s.spot.id} is off its floor`);
          for (const o of plan.spots) if (o !== s) assert.ok(!touch(tile(s), tile(o)), `${s.spot.id} on ${o.spot.id}`);
          for (const f of plan.floors) {
            if (f.floor.parent === s.spot.floor) assert.ok(!touch(tile(s), f), `${s.spot.id} on ${f.floor.id}`);
          }
        }
        for (const list of [plan.floors.map((f) => f.floor.id), plan.spots.map((s) => s.spot.id)]) {
          assert.deepEqual(list.filter((id, i) => list.indexOf(id) !== i), [], 'drawn twice');
        }
        // Everything with a place is on the map, and once.
        if (all) assert.equal(plan.spots.length, map.spots.length);
      });
    }
  }
}

test('a line starts and ends where it should', () => {
  for (const b of [{ x: 0, z: 9 }, { x: 9, z: 0 }, { x: -20, z: 30 }, { x: 3.5, z: 0 }, { x: 5, z: -8 }]) {
    const way = route({ x: 0, z: 0 }, b);
    assert.deepEqual(way[0], [0, 0]);
    assert.deepEqual(way.at(-1), [b.x, b.z]);
  }
});
