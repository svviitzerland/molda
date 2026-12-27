// Small 3D pictures as SVG. x runs up to the right, y down to the right, z is up.
// Blocks are drawn in the order they are added, so add the far ones first.
window.Iso = (svg, unit = 22) => {
  let u = unit;
  const NS = 'http://www.w3.org/2000/svg';
  const calm = matchMedia('(prefers-reduced-motion: reduce)').matches;
  const box = [1e9, 1e9, -1e9, -1e9];
  const p = (x, y, z = 0) => [(x + y) * 0.866 * u, (y - x) * 0.5 * u - z * u];
  const see = q => {
    box[0] = Math.min(box[0], q[0]); box[1] = Math.min(box[1], q[1]);
    box[2] = Math.max(box[2], q[0]); box[3] = Math.max(box[3], q[1]);
    return q;
  };
  const el = (name, at, to = svg) => {
    const e = document.createElementNS(NS, name);
    for (const [k, v] of Object.entries(at)) e.setAttribute(k, v);
    to.append(e);
    return e;
  };
  const face = (g, c, pts) => el('polygon', { class: c, points: pts.map(q => see(p(...q)).map(v => v.toFixed(1)).join()).join(' ') }, g);

  const s = { p, svg, calm };
  Object.defineProperty(s, 'u', { get: () => u });
  // Boxes shrink so that names never do. A big map draws smaller, and the
  // words on it stay the size they were written at.
  s.unit = n => { u = n; };
  s.clear = () => { svg.textContent = ''; box[0] = box[1] = 1e9; box[2] = box[3] = -1e9; };
  s.group = (cls = '', to) => el('g', { class: cls }, to || svg);

  // A box standing on the floor.
  s.block = (x, y, z, w, d, h, tone = '', to) => {
    const g = el('g', { class: `b ${tone}` }, to || svg);
    const [X, Y, Z] = [x + w, y + d, z + h];
    face(g, 'l', [[x, y, Z], [x, Y, Z], [x, Y, z], [x, y, z]]);
    face(g, 'r', [[x, Y, Z], [X, Y, Z], [X, Y, z], [x, Y, z]]);
    face(g, 't', [[x, y, Z], [X, y, Z], [X, Y, Z], [x, Y, Z]]);
    return g;
  };

  // A thin plate, for a floor or a load balancer.
  s.plate = (x, y, w, d, tone = '', to) => s.block(x, y, 0, w, d, 0.16, `plate ${tone}`, to);

  // Shelves and small lights, for anything that stores something.
  s.rack = (x, y, w, d, h, tone = '', to) => {
    const g = el('g', { class: `rack ${tone}` }, to || svg);
    s.block(x, y, 0, w, d, h, tone, g);
    const n = Math.max(2, Math.round(h / 0.45));
    for (let i = 0; i < n; i++) {
      const z = 0.14 + i * (h - 0.16) / n;
      const t = z + (h - 0.16) / n - 0.13;
      face(g, 'shelf', [[x, y + 0.14, t], [x, y + d - 0.14, t], [x, y + d - 0.14, z], [x, y + 0.14, z]]);
      face(g, `led l${i % 3}`, [[x, y + 0.3, (z + t) / 2 + 0.06], [x, y + 0.44, (z + t) / 2 + 0.06], [x, y + 0.44, (z + t) / 2 - 0.06], [x, y + 0.3, (z + t) / 2 - 0.06]]);
    }
    return g;
  };

  // Sheets stacked on top of something, for tasks waiting to run.
  s.sheets = (x, y, z, w, d, n, tone = '', to) => {
    const g = el('g', { class: `sheets ${tone}` }, to || svg);
    for (let i = 0; i < Math.min(n, 4); i++) s.block(x, y, z + i * 0.22, w, d, 0.13, tone, g);
    return g;
  };

  // A line that ends exactly in the middle of what it connects.
  s.path = (pts, cls = 'way', to) => el('polyline', {
    class: cls,
    points: pts.map(q => see(p(...q)).map(v => v.toFixed(1)).join()).join(' '),
  }, to || svg);

  // A name on a small plate, always facing the reader.
  s.tag = (at, str, { cls = '', dx = 0, dy = 0, anchor = 'middle', on } = {}) => {
    const [x0, y] = p(...at);
    const x = x0 + dx;
    const w = str.length * 7.1 + 18;
    const left = x - (anchor === 'middle' ? w / 2 : anchor === 'end' ? w : 0);
    see([left, y + dy - 13]);
    see([left + w, y + dy + 12]);
    const g = el('g', { class: `plate ${cls}` }, svg);
    el('rect', { x: left, y: y + dy - 13, width: w, height: 24, rx: 12 }, g);
    const t = el('text', { x: left + w / 2, y: y + dy + 4, 'text-anchor': 'middle' }, g);
    t.textContent = str;
    if (on) { g.classList.add('press'); g.addEventListener('click', on); }
    return g;
  };

  // Words under a plate, smaller and quieter.
  s.note = (at, str, dy = 0, dx = 0, anchor = 'middle') => {
    const [x0, y] = p(...at);
    const x = x0 + dx;
    const w = str.length * 6.3;
    see([x - (anchor === 'middle' ? w / 2 : 0), y + dy - 8]);
    see([x + (anchor === 'middle' ? w / 2 : w), y + dy + 6]);
    const t = el('text', { x, y: y + dy, 'text-anchor': anchor, class: 'note' }, svg);
    t.textContent = str;
    return t;
  };

  // Keep one unit the same size on screen while the picture fits, so names
  // stay the size they were written at. Only a big map is scaled down.
  s.fit = (pad = 30) => {
    const w = box[2] - box[0] + 2 * pad;
    const h = box[3] - box[1] + 2 * pad;
    const room = svg.getBoundingClientRect();
    if (!room.width || !room.height) {
      svg.setAttribute('viewBox', [box[0] - pad, box[1] - pad, w, h].join(' '));
      return;
    }
    const scale = Math.min(1, room.width / w, room.height / h);
    const vw = room.width / scale;
    const vh = room.height / scale;
    const cx = (box[0] + box[2]) / 2;
    const cy = (box[1] + box[3]) / 2;
    svg.setAttribute('viewBox', [cx - vw / 2, cy - vh / 2, vw, vh].map(v => v.toFixed(1)).join(' '));
    return scale;
  };

  // Something that travels along the points and then goes away.
  s.run = (pts, { v = 7, tone = '', under } = {}) => new Promise(done => {
    const q = pts.map(a => p(...a));
    const at = [0];
    for (let i = 1; i < q.length; i++) at.push(at[i - 1] + Math.hypot(q[i][0] - q[i - 1][0], q[i][1] - q[i - 1][1]));
    const len = at[at.length - 1] || 1;
    const where = d => {
      let i = 1;
      while (i < at.length - 1 && at[i] < d) i++;
      const k = Math.max(0, Math.min(1, (d - at[i - 1]) / ((at[i] - at[i - 1]) || 1)));
      return [q[i - 1][0] + (q[i][0] - q[i - 1][0]) * k, q[i - 1][1] + (q[i][1] - q[i - 1][1]) * k];
    };
    const g = el('g', { class: `dot ${tone}` });
    if (under) svg.insertBefore(g, under);
    const tail = el('polyline', { class: 'tail' }, g);
    const core = el('circle', { r: u * 0.13 }, g);
    let t0 = 0;
    const put = d => {
      const [x, y] = where(d);
      core.setAttribute('cx', x); core.setAttribute('cy', y);
      tail.setAttribute('points', [0, 0.5, 1, 1.6].map(b => where(Math.max(0, d - b * u)).join()).join(' '));
      g.style.opacity = Math.max(0, Math.min(1, (len - d) / (u * 0.9)));
    };
    const step = t => {
      t0 = t0 || t;
      const d = calm ? len : (t - t0) / 1000 * v * u;
      put(d);
      if (d < len && svg.isConnected && g.isConnected) { requestAnimationFrame(step); return; }
      g.remove();
      done();
    };
    put(0);
    if (calm) { g.remove(); done(); return; }
    requestAnimationFrame(step);
  });

  // A box that grows out of the floor, for something new.
  s.rise = (g, ms = 620) => {
    if (calm) return;
    g.animate(
      [{ transform: 'translateY(26px)', opacity: 0 }, { transform: 'none', opacity: 1 }],
      { duration: ms, easing: 'cubic-bezier(0.2, 0.8, 0.3, 1)' },
    );
  };

  // Splinters where something is taken away.
  s.burst = (at, tone = '') => {
    if (calm) return;
    const [x, y] = p(...at);
    for (let i = 0; i < 10; i++) {
      const c = el('rect', { x: x - 2, y: y - 2, width: 4, height: 4, class: `chip ${tone}` });
      const a = Math.PI * (0.55 + 0.95 * Math.random());
      const r = u * (1 + 2.2 * Math.random());
      c.animate([
        { transform: 'none', opacity: 1 },
        { transform: `translate(${Math.cos(a) * r}px, ${-Math.abs(Math.sin(a)) * r * 0.8}px)`, opacity: 1, offset: 0.5 },
        { transform: `translate(${Math.cos(a) * r * 1.4}px, ${u}px)`, opacity: 0 },
      ], { duration: 780, easing: 'cubic-bezier(0.2, 0.7, 0.4, 1)' }).onfinish = () => c.remove();
    }
  };

  return s;
};
