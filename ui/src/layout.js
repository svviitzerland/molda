// Where every floor and every thing on it goes. Measured in steps of the
// scene, with x to the right and z towards the person looking.

export const CELL = 3.5;
export const DEEP = 4.9;
const PAD = 0.55;
const HEAD = 1.4;
const GAP = 0.6;

const sum = (l, f) => l.reduce((a, x) => a + f(x), 0);
const top = (l, f) => l.reduce((a, x) => Math.max(a, f(x)), 0);

/** Lay out a map. `all` shows the small parts as well. */
export function layout(map, all) {
  const nodes = new Map(map.nodes.map((n) => [n.id, n]));
  // Something small that is about to go is never hidden.
  const visible = map.spots.filter((s) => {
    const n = nodes.get(s.node);
    return all || !n.minor || s.change === 'delete' || s.change === 'replace';
  });
  const stage = (s) => nodes.get(s.node).stage;
  const order = (a, b) => stage(a) - stage(b) || a.name.localeCompare(b.name, 'en', { numeric: true });

  const inside = new Map();
  const on = new Map();
  for (const f of map.floors) {
    const p = f.parent ?? '';
    inside.set(p, [...(inside.get(p) ?? []), f]);
  }
  for (const s of visible) {
    const p = s.floor ?? '';
    on.set(p, [...(on.get(p) ?? []), s]);
  }
  for (const l of on.values()) l.sort(order);

  const filled = new Map();
  const holds = (f) => {
    if (!filled.has(f.id)) {
      const near = visible.some((s) => s.across?.includes(f.id));
      const here = near || on.has(f.id) || (inside.get(f.id) ?? []).some(holds);
      // An empty network says something. An empty region does not.
      filled.set(f.id, here || (['network', 'subnet'].includes(f.kind) && !f.elsewhere));
    }
    return filled.get(f.id);
  };
  const floorsIn = (id) => (inside.get(id) ?? []).filter(holds);

  /** Things in rows of `cols`. */
  const grid = (list, cols) => {
    const n = Math.max(1, Math.min(cols, list.length));
    const rows = Math.ceil(list.length / n);
    return {
      w: n * CELL,
      d: rows * DEEP,
      put(x, z, out, level, wide = n * CELL) {
        list.forEach((s, i) => {
          const row = Math.floor(i / n);
          const inRow = row === rows - 1 ? list.length - row * n : n;
          const left = x + (wide - inRow * CELL) / 2;
          out.spots.push({ spot: s, x: left + ((i % n) + 0.5) * CELL, z: z + (row + 0.38) * DEEP, level });
        });
      },
    };
  };

  /** Things in one row for every step the traffic takes. */
  const steps = (list) => {
    if (list.length <= 3) return grid(list, 3);
    const rows = [];
    for (const s of list) {
      const row = rows.find((x) => stage(x[0]) === stage(s));
      if (row) row.push(s);
      else rows.push([s]);
    }
    if (rows.length < 2 || rows.length > 4 || rows.some((x) => x.length > 5)) {
      return grid(list, Math.ceil(Math.sqrt(list.length * 1.7)) || 1);
    }
    const parts = rows.map((x) => grid(x, 5));
    const w = top(parts, (g) => g.w);
    return {
      w,
      d: sum(parts, (g) => g.d),
      put(x, z, out, level, wide = w) {
        for (const g of parts) {
          g.put(x, z, out, level, wide);
          z += g.d;
        }
      },
    };
  };

  /** A floor and all that is on it. It can be given more room than it needs. */
  const box = (f, level) => {
    const body = inner(f, level + 1);
    const label = Math.min((f.name.length + (f.detail?.length ?? 0)) * 0.21 + 1.6, 9);
    const w = Math.max(body.w + 2 * PAD, label);
    const d = body.d + HEAD + PAD;
    return {
      floor: f,
      w,
      d,
      put(x, z, out, wide = w, deep = d) {
        out.floors.push({ floor: f, x, z, w: wide, d: deep, level });
        body.put(x + PAD, z + HEAD, out, wide - 2 * PAD, deep - HEAD - PAD);
      },
    };
  };

  const inner = (f, level) => {
    const floors = floorsIn(f.id);
    const things = on.get(f.id) ?? [];
    if (!floors.length) {
      const g = steps(things);
      return {
        w: Math.max(g.w, CELL),
        d: Math.max(g.d, things.length ? 0 : DEEP * 0.45),
        put: (x, z, out, wide) => g.put(x, z, out, level, wide),
      };
    }
    if (f.kind === 'network') return network(f, floors, things, level);
    return around(floors, things, level);
  };

  /** What comes first above, the rest beside, the floors in the middle. */
  const around = (floors, things, level) => {
    const first = things.filter((s) => stage(s) <= 3);
    const rest = things.filter((s) => stage(s) > 3);
    const boxes = floors.map((x) => box(x, level)).sort((a, b) => b.w * b.d - a.w * a.d);
    // One big one, and the small ones in a column next to it.
    const [big, ...small] = boxes;
    const smallW = top(small, (b) => b.w);
    const smallD = sum(small, (b) => b.d + GAP) - (small.length ? GAP : 0);
    const mid = Math.max(big.d, smallD);
    const perColumn = Math.max(1, Math.floor(mid / DEEP));
    const side = rest.length ? grid(rest, Math.ceil(rest.length / perColumn)) : null;
    const head = first.length ? grid(first, 6) : null;
    const w = big.w + (small.length ? GAP + smallW : 0) + (side ? GAP + side.w : 0);
    return {
      w: Math.max(w, head?.w ?? 0),
      d: (head ? head.d : 0) + Math.max(mid, side?.d ?? 0),
      put(x, z, out, wide, deep) {
        const extra = Math.max(0, wide - w);
        if (head) {
          head.put(x, z, out, level, big.w + extra);
          z += head.d;
          deep -= head.d;
        }
        big.put(x, z, out, big.w + extra, small.length || deep > big.d ? Math.max(big.d, deep) : big.d);
        x += big.w + extra + GAP;
        let down = z;
        small.forEach((b) => {
          b.put(x, down, out, smallW);
          down += b.d + GAP;
        });
        if (small.length) x += smallW + GAP;
        if (side) side.put(x, z + (deep - side.d) / 2, out, level);
      },
    };
  };

  /** A network has its zones side by side, with the same row for the same
      subnet, and what is in more than one zone in the middle. */
  const network = (f, floors, things, level) => {
    const zones = floors.filter((x) => x.kind === 'zone').sort((a, b) => a.name.localeCompare(b.name));
    const plain = floors.filter((x) => x.kind !== 'zone');
    const rowOf = (s) => s.block ?? s.name;
    const subnets = [...zones.flatMap((z) => floorsIn(z.id)), ...plain];
    // The order of the rows is the way the traffic goes.
    const weight = new Map();
    for (const s of subnets) {
      const here = [...(on.get(s.id) ?? []), ...things.filter((t) => t.across?.includes(s.id))];
      const front = here.filter((t) => nodes.get(t.node).kind !== 'network');
      const stages = front.map(stage);
      const mean = stages.length ? sum(stages, (x) => x) / stages.length : 5;
      const own = (s.public ? 0 : 10) + mean;
      weight.set(rowOf(s), Math.min(weight.get(rowOf(s)) ?? 99, own));
    }
    const rows = [...weight.keys()].sort((a, b) => weight.get(a) - weight.get(b) || a.localeCompare(b));

    const middle = rows.map((r) =>
      things.filter((t) => t.across && rowOf(subnets.find((s) => s.id === t.across[0]) ?? {}) === r),
    );
    const placed = new Set(middle.flat());
    let first = things.filter((t) => !placed.has(t) && (stage(t) <= 3 || nodes.get(t.node).kind === 'network'));
    // The door of the network goes next to the load balancer when there is
    // room between the zones, which saves a whole row.
    if (zones.length > 1 && middle[0].length && first.length + middle[0].length <= 2) {
      middle[0] = [...first, ...middle[0]];
      for (const t of first) placed.add(t);
      first = [];
    }
    const rest = things.filter((t) => !placed.has(t) && !first.includes(t));
    const head = first.length ? grid(first, 6) : null;
    const foot = rest.length ? grid(rest, 6) : null;

    // Without zones the subnets stand side by side, in the way of the traffic.
    if (!zones.length) {
      const boxes = rows.flatMap((r) => plain.filter((s) => rowOf(s) === r)).map((s) => box(s, level));
      const lines = [];
      const most = Math.max(24, Math.sqrt(sum(boxes, (b) => b.w * b.d)) * 1.9);
      for (const b of boxes) {
        const l = lines.at(-1);
        if (l && sum(l, (x) => x.w + GAP) + b.w <= most) l.push(b);
        else lines.push([b]);
      }
      const shared = middle.flat();
      const under = shared.length || rest.length ? grid([...shared, ...rest], 6) : null;
      const long = (l) => sum(l, (b) => b.w + GAP) - GAP;
      const deep = (l) => top(l, (b) => b.d);
      const w = Math.max(top(lines, long), head?.w ?? 0, under?.w ?? 0);
      return {
        w,
        d: (head?.d ?? 0) + sum(lines, (l) => deep(l) + GAP) - GAP + (under?.d ?? 0),
        put(x, z, out, given = w) {
          if (head) {
            head.put(x, z, out, level, given);
            z += head.d;
          }
          for (const l of lines) {
            const more = (given - long(l)) / l.length;
            let at = x;
            for (const b of l) {
              b.put(at, z, out, b.w + more, deep(l));
              at += b.w + more + GAP;
            }
            z += deep(l) + GAP;
          }
          if (under) under.put(x, z - GAP, out, level, given);
        },
      };
    }

    const columns = zones.map((z) => ({
      zone: z,
      cells: rows.map((r) => floorsIn(z.id).filter((s) => rowOf(s) === r).map((s) => box(s, level + 1))),
    }));
    const gridOf = middle.map((l) => (l.length ? grid(l, 2) : null));
    const gutter = top(gridOf, (g) => g?.w ?? 0);
    const depth = rows.map((_, i) =>
      Math.max(top(columns, (c) => top(c.cells[i], (b) => b.d)), gridOf[i] ? gridOf[i].d + 0.2 : 0),
    );
    const inset = PAD;
    const wide = columns.map((c) =>
      Math.max(top(c.cells, (l) => sum(l, (b) => b.w + GAP) - GAP), 4.4) + 2 * inset,
    );
    // Subnets with no zone, in a network that has zones.
    const strays = plain.map((s) => box(s, level));
    const straysW = sum(strays, (b) => b.w + GAP) - (strays.length ? GAP : 0);
    const bodyD = HEAD + sum(depth, (d) => d + GAP) - GAP + inset;
    const split = Math.ceil(columns.length / 2);
    const gapAt = (i) => (i === split - 1 && gutter ? gutter + 0.3 : GAP);
    const w = sum(wide, (x) => x) + sum(wide.slice(0, -1).map((_, i) => gapAt(i)), (x) => x)
      + (columns.length === 1 && gutter ? gutter + GAP : 0);
    const footed = foot ? foot.d : 0;
    return {
      w: Math.max(w, head?.w ?? 0, foot?.w ?? 0, straysW),
      d: (head?.d ?? 0) + bodyD + (strays.length ? GAP + top(strays, (b) => b.d) : 0) + footed,
      put(x, z, out, given) {
        if (head) {
          head.put(x, z, out, level, given);
          z += head.d;
        }
        const grow = Math.max(0, given - w) / columns.length;
        let left = x;
        columns.forEach((c, i) => {
          const cw = wide[i] + grow;
          out.floors.push({ floor: c.zone, x: left, z, w: cw, d: bodyD, level });
          let down = z + HEAD;
          c.cells.forEach((list, r) => {
            const spare = (cw - 2 * inset - (sum(list, (b) => b.w + GAP) - GAP)) / Math.max(1, list.length);
            let at = left + inset;
            for (const b of list) {
              b.put(at, down, out, b.w + spare, depth[r]);
              at += b.w + spare + GAP;
            }
            down += depth[r] + GAP;
          });
          left += cw;
          if (gutter && (i === split - 1 || columns.length === 1)) {
            let mid = z + HEAD;
            gridOf.forEach((g, r) => {
              g?.put(left + 0.15, mid + (depth[r] - g.d) / 2, out, level, gutter);
              mid += depth[r] + GAP;
            });
          }
          left += gapAt(i);
        });
        z += bodyD;
        if (strays.length) {
          z += GAP;
          let at = x;
          for (const b of strays) {
            b.put(at, z, out);
            at += b.w + GAP;
          }
          z += top(strays, (b) => b.d);
        }
        if (foot) foot.put(x, z, out, level, given);
      },
    };
  };

  // ---------- the clouds ----------
  const out = { floors: [], spots: [] };
  const clouds = floorsIn('').map((f) => ({ box: box(f, 0), f }));
  const size = (f) => (on.get(f.id)?.length ?? 0) + sum(floorsIn(f.id), size);
  const latest = (f) => Math.max(top(on.get(f.id) ?? [], stage), top(floorsIn(f.id), latest));
  // A cloud with nothing but names in it stands in front of the others.
  const main = clouds.length ? [...clouds].sort((a, b) => size(b.f) - size(a.f))[0] : null;
  const front = clouds.filter((c) => c !== main && latest(c.f) <= 2);
  const beside = clouds.filter((c) => c !== main && !front.includes(c)).sort((a, b) => size(b.f) - size(a.f));
  const loose = on.get('') ?? [];
  const middle = main ? main.box.w / 2 : 0;

  let z = 0;
  if (loose.length) {
    const g = grid(loose, 6);
    g.put(middle - g.w / 2, 0, out, 0);
    z = g.d + 0.5;
  }
  if (front.length) {
    let x = middle - (sum(front, (c) => c.box.w + GAP * 2) - GAP * 2) / 2;
    for (const c of front) {
      c.box.put(x, z, out);
      x += c.box.w + GAP * 2;
    }
    z += top(front, (c) => c.box.d) + GAP * 2;
  }
  if (main) {
    main.box.put(0, z, out);
    let x = main.box.w + GAP * 2;
    let down = z;
    let col = 0;
    for (const c of beside) {
      if (down > z && down + c.box.d > z + main.box.d) {
        x += col + GAP * 2;
        down = z;
        col = 0;
      }
      c.box.put(x, down, out);
      down += c.box.d + GAP * 2;
      col = Math.max(col, c.box.w);
    }
  }
  // The visitors stand right above the door they come in by.
  const outside = out.spots.find((s) => s.spot.id === 'internet');
  if (outside && loose.length === 1) {
    const doors = map.flows
      .filter((f) => f.from === 'internet')
      .flatMap((f) => out.spots.filter((s) => s.spot.id === f.to));
    if (doors.length) outside.x = sum(doors, (s) => s.x) / doors.length;
  }
  out.nodes = nodes;
  out.hidden = map.spots.length - visible.length;
  return out;
}

/** The way a line takes. Between the things and never through them. */
export function route(a, b) {
  const dx = b.x - a.x;
  const dz = b.z - a.z;
  const near = 0.05;
  if (Math.abs(dx) < near || (Math.abs(dz) < near && Math.abs(dx) < CELL * 1.2)) {
    if (Math.abs(dz) < DEEP * 1.6) return [[a.x, a.z], [b.x, b.z]];
  }
  const way = dz < -near ? -1 : 1;
  if (Math.abs(dz) < near) {
    const back = a.z - DEEP / 2;
    return [[a.x, a.z], [a.x, back], [b.x, back], [b.x, b.z]];
  }
  const out = a.z + (way * DEEP) / 2;
  const last = b.z - (way * DEEP) / 2;
  if (Math.abs(last - out) < DEEP * 0.75) {
    const mid = (out + last) / 2;
    return [[a.x, a.z], [a.x, mid], [b.x, mid], [b.x, b.z]];
  }
  // A long way down goes along the side of the column and not over it.
  const lane = b.x + (dx > 0 ? -CELL / 2 : CELL / 2);
  return [[a.x, a.z], [a.x, out], [lane, out], [lane, last], [b.x, last], [b.x, b.z]];
}
