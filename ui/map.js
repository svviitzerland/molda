// The map itself. Everything here is drawn from what Molda read, never typed in.
(() => {
  const svg = document.querySelector('[data-map]');
  const iso = window.Iso(svg, 22);
  const key = document.body.dataset.key;
  const demo = document.body.dataset.demo === 'true';
  const api = path => `${path}${path.includes('?') ? '&' : '?'}t=${key}`;
  // The key is in the page now, so it does not have to stay in the address.
  if (location.search) history.replaceState(null, '', location.pathname);

  const WORD = {
    none: '', create: 'new', update: 'changed', replace: 'made again',
    delete: 'will be destroyed', unknown: 'not known before it runs',
  };
  const TONE = { none: '', create: 'new', update: 'changed', replace: 'again', delete: 'gone', unknown: 'unsure' };

  let map = null;
  let plumbing = false;
  let picked = null;
  let traffic = null;

  /* ---------- where every box stands ---------- */
  // Rows run flat across the screen, columns straight down it. `at` takes a
  // place measured in screen steps and gives back the three dimensional one,
  // so the picture is laid out the way it is read.
  const at = (across, down) => ({
    x: (across / 0.866 - down / 0.5) / 2,
    y: (across / 0.866 + down / 0.5) / 2,
  });
  // How wide and how tall a box is, with its words, in steps on the screen.
  const WIDE = { internet: 3.2, dns: 1.4, proxy: 3, database: 2, storage: 2, network: 3.6, server: 2, other: 1.6 };
  const HIGH = { internet: 0.6, dns: 0.9, proxy: 0.9, database: 1.5, storage: 0.95, network: 0.2, server: 1.5, other: 0.8 };
  // Words stand beside a box, not above it, so a tall map stays short and the
  // room to the right is used instead.
  const words = n => {
    const lines = [n.name, ...(n.hosts || []).map(h => h.name), n.note || '', n.change !== 'none' ? WORD[n.change] : ''];
    return Math.max(...lines.map(t => Math.min(t.length, 44) * 6.9 + 18));
  };
  const beside = n => (WIDE[n.kind] || 2) * 0.866 + 12 / iso.u;
  const room = n => (WIDE[n.kind] || 2) * 0.87 + beside(n) + words(n) / iso.u + 1.2;
  const tall = n => {
    const sheets = (n.hosts || []).flatMap(h => h.tasks || []).filter(t => t.change !== 'none').length;
    const body = (WIDE[n.kind] || 2) + (HIGH[n.kind] || 1.5) + Math.min(sheets, 4) * 0.22;
    const said = (34 + (n.hosts || []).length * 21) / iso.u;
    return Math.max(body, said) + 0.8;
  };

  const layout = nodes => {
    // Hosts with no Terraform behind them stand apart, at the bottom.
    const loose = nodes.filter(n => n.id.startsWith('host:'));
    const rest = nodes.filter(n => !n.id.startsWith('host:'));
    const rows = [...new Set(rest.map(n => n.tier))].sort((a, b) => a - b).map(t => rest.filter(n => n.tier === t));
    if (loose.length) rows.push(loose);

    const place = new Map();
    // Each row is only as tall as what stands in it, so nothing lands on the
    // row below however many hosts a server has.
    let cursor = 0;
    rows.forEach(here => {
      const widths = here.map(room);
      const total = widths.reduce((a, b) => a + b, 0);
      const height = Math.max(...here.map(tall));
      const down = cursor + height / 2;
      let left = -total / 2;
      here.forEach((n, i) => {
        const across = left + widths[i] / 2;
        left += widths[i];
        place.set(n.id, { ...at(across, down), across, down, node: n, apart: loose.includes(n) });
      });
      cursor += height;
    });
    return place;
  };

  const shown = () => (map ? map.nodes.filter(n => plumbing || n.kind !== 'network') : []);

  /* ---------- one box ---------- */
  const draw = (at, pick) => {
    const { x, y, node } = at;
    const tone = TONE[node.change] || '';
    const g = iso.group(`box ${node.kind} ${tone}${picked === node.id ? ' picked' : ''}`);
    g.dataset.id = node.id;

    let high = 1.5;
    if (node.kind === 'internet') {
      iso.plate(x - 1.6, y - 1.6, 3.2, 3.2, tone, g);
      [-0.8, 0, 0.8].forEach(k => iso.block(x + k - 0.18, y - k - 0.18, 0.16, 0.36, 0.36, 0.42, tone, g));
      high = 0.6;
    } else if (node.kind === 'dns') {
      iso.block(x - 0.7, y - 0.7, 0, 1.4, 1.4, 0.9, tone, g);
      high = 0.9;
    } else if (node.kind === 'proxy') {
      iso.plate(x - 1.5, y - 1.5, 3, 3, tone, g);
      iso.block(x - 0.85, y - 0.85, 0.16, 1.7, 1.7, 0.7, tone, g);
      high = 0.86;
    } else if (node.kind === 'database') {
      iso.rack(x - 1, y - 1, 2, 2, 1.5, tone, g);
    } else if (node.kind === 'storage') {
      [0, 0.34, 0.68].forEach(z => iso.block(x - 1, y - 1, z, 2, 2, 0.26, tone, g));
      high = 0.94;
    } else if (node.kind === 'network') {
      iso.plate(x - 1.8, y - 1.8, 3.6, 3.6, `floor ${tone}`, g);
      high = 0.16;
    } else if (node.kind === 'server') {
      iso.block(x - 1, y - 1, 0, 2, 2, 1.5, tone, g);
    } else {
      iso.block(x - 0.8, y - 0.8, 0, 1.6, 1.6, 0.8, tone, g);
      high = 0.8;
    }

    // Tasks waiting on this server, one sheet each.
    const tasks = (node.hosts || []).flatMap(h => h.tasks || []).filter(t => t.change !== 'none');
    if (tasks.length) {
      const unsure = tasks.some(t => t.change === 'unknown');
      iso.sheets(x - 0.62, y - 0.62, high + 0.02, 1.24, 1.24, tasks.length, unsure ? 'unsure' : 'changed', g);
      high += 0.22 * Math.min(tasks.length, 4) + 0.13;
    }

    // The name stands to the right of the box, with what happens to it under
    // the name, and the hosts under that.
    const dx = beside(node) * iso.u;
    const stand = [x, y, high / 2];
    const label = iso.tag(stand, node.name, { cls: tone, dx, dy: -10, anchor: 'start', on: () => pick(node.id) });
    label.dataset.id = node.id;
    // The note is the exact thing to say, so it speaks instead of the word.
    const under = node.note ? [node.note] : [];
    if (!node.note && node.change !== 'none') under.push(WORD[node.change]);
    if (node.instances > 1 && !node.note) under.push(`${node.instances} of them`);
    const line = under.join(' \u00b7 ');
    if (line) iso.note(stand, line.length > 46 ? `${line.slice(0, 44)}\u2026` : line, 10, dx + 10, 'start');

    (node.hosts || []).forEach((h, i) => {
      const chip = iso.tag(stand, h.name, { cls: `host ${TONE[h.change] || ''}`, dx: dx + 4, dy: 30 + i * 21, anchor: 'start', on: () => pick(node.id) });
      chip.dataset.id = node.id;
    });

    g.addEventListener('click', () => pick(node.id));
    if (node.change === 'create') iso.rise(g);
    return g;
  };

  /* ---------- the whole scene ---------- */
  const render = (pass = 0) => {
    if (traffic) { clearInterval(traffic); traffic = null; }
    iso.clear();
    if (!map) return;
    const nodes = shown();
    const place = layout(nodes);

    // Lines first, so boxes sit on top of them.
    const lines = [];
    (map.edges || []).forEach(e => {
      const a = place.get(e.from);
      const b = place.get(e.to);
      if (!a || !b || a.apart || b.apart) return;
      const half = (a.down + b.down) / 2;
      const bendA = at(a.across, half);
      const bendB = at(b.across, half);
      const pts = a.down === b.down
        ? [[a.x, a.y, 0.08], [b.x, b.y, 0.08]]
        : [[a.x, a.y, 0.08], [bendA.x, bendA.y, 0.08], [bendB.x, bendB.y, 0.08], [b.x, b.y, 0.08]];
      const dying = a.node.change === 'delete' || b.node.change === 'delete';
      iso.path(pts, `way${dying ? ' gone' : ''}`);
      if (!dying) lines.push(pts);
    });

    // Far boxes first, so the near ones overlap them the right way round.
    const order = [...place.values()].sort((p, q) => (p.y - p.x) - (q.y - q.x));
    order.forEach(at => draw(at, pick));
    const scale = iso.fit();
    // Too big for the window. Draw it again with smaller boxes, which leaves
    // every name at its own size.
    if (pass < 2 && scale !== undefined) {
      if (scale < 0.94 && iso.u > 15) { iso.unit(Math.max(15, iso.u * scale)); render(pass + 1); return; }
      if (scale > 0.99 && iso.u < 22) { iso.unit(Math.min(22, iso.u * 1.3)); render(pass + 1); return; }
    }

    // Something travelling, so the map is alive while nothing is happening.
    if (lines.length && !iso.calm) {
      let i = 0;
      const send = () => { iso.run(lines[i % lines.length], { v: 5.5 }); i++; };
      send();
      traffic = setInterval(send, 900);
    }

    // Splinters on whatever is about to go.
    order.filter(at => at.node.change === 'delete').forEach(at => iso.burst([at.x, at.y, 0.8], 'gone'));
  };

  /* ---------- the card beside the map ---------- */
  const panel = document.querySelector('[data-panel]');
  const pick = id => {
    picked = picked === id ? null : id;
    const node = map && map.nodes.find(n => n.id === id);
    if (!picked || !node) { panel.hidden = true; render(); return; }
    const row = (k, v) => `<div class="row"><span>${k}</span><b>${v}</b></div>`;
    const esc = s => String(s).replace(/[<>&]/g, c => ({ '<': '&lt;', '>': '&gt;', '&': '&amp;' }[c]));
    let html = `<h2>${esc(node.name)}</h2>`;
    html += `<p class="kind ${TONE[node.change] || ''}">${esc(node.resource_type)}${node.change !== 'none' ? ` · ${WORD[node.change]}` : ''}</p>`;
    if (node.note) html += `<p class="note">${esc(node.note)}</p>`;
    html += row('address', node.address ? esc(node.address) : 'not known yet');
    if (node.instances > 1) html += row('copies', node.instances);
    if (node.group) html += row('module', esc(node.group));
    if (node.provider) html += row('provider', esc(node.provider));
    (node.hosts || []).forEach(h => {
      html += `<div class="host"><b>${esc(h.name)}</b>`;
      html += `<span>${h.groups.length ? esc(h.groups.join(', ')) : 'no group'}${h.matched_on ? ` · found by ${esc(h.matched_on)}` : ' · not in Terraform'}</span>`;
      if (h.tasks.length) {
        html += '<ul>';
        h.tasks.forEach(t => {
          html += `<li class="${TONE[t.change] || ''}">${esc(t.name)}${t.why ? ` <i>${esc(t.why)}</i>` : ''}</li>`;
        });
        html += '</ul>';
      }
      html += '</div>';
    });
    panel.innerHTML = html;
    panel.hidden = false;
    render();
  };

  /* ---------- the counts, the locks and the buttons ---------- */
  const legend = document.querySelector('[data-legend]');
  const locks = document.querySelector('[data-locks]');
  const apply = document.querySelector('[data-apply]');
  const plan = document.querySelector('[data-plan]');
  const approved = new Set();

  const safe = text => String(text).replace(/[<>&"]/g, c => ({ '<': '&lt;', '>': '&gt;', '&': '&amp;', '"': '&quot;' }[c]));

  const paint = () => {
    if (!map) return;
    document.querySelector('[data-folder]').textContent = map.folder;
    const s = map.summary;
    const bits = [];
    if (map.planned) {
      if (s.create) bits.push(`<b class="new">${s.create} new</b>`);
      if (s.update) bits.push(`<b class="changed">${s.update} changed</b>`);
      if (s.replace) bits.push(`<b class="again">${s.replace} made again</b>`);
      if (s.delete) bits.push(`<b class="gone">${s.delete} destroyed</b>`);
      if (!bits.length) bits.push('nothing will change');
    }
    bits.push(`${map.nodes.length} on the map`);
    if (s.hosts) bits.push(`${s.hosts} host${s.hosts === 1 ? '' : 's'}`);
    if (s.loose_hosts) bits.push(`<b class="unsure">${s.loose_hosts} outside Terraform</b>`);
    legend.innerHTML = bits.join('<span class="dot"></span>');

    locks.innerHTML = '';
    (map.locks || []).forEach(l => {
      const b = document.createElement('button');
      b.className = `lock${approved.has(l.id) ? ' said' : ''}`;
      b.innerHTML = `<span>${safe(l.name)}</span> ${safe(l.why)}${approved.has(l.id) ? ' · agreed' : ' · press to agree'}`;
      b.addEventListener('click', async () => {
        const r = await fetch(api('/api/approve'), {
          method: 'POST',
          headers: { 'Content-Type': 'application/json' },
          body: JSON.stringify({ id: l.id }),
        }).then(r => r.json()).catch(() => null);
        if (r) {
          if (approved.has(l.id)) approved.delete(l.id); else approved.add(l.id);
          paint();
        }
      });
      locks.append(b);
    });

    const waiting = (map.locks || []).some(l => !approved.has(l.id));
    const shut = (map.blocked || []).length > 0;
    apply.disabled = demo || !map.planned || waiting || shut;
    apply.title = demo ? 'The example cannot be run.' : shut ? map.blocked[0] : waiting ? 'Agree to what will be destroyed first.' : '';

    const warn = document.querySelector('[data-warnings]');
    const lines = [...(map.blocked || []).map(w => `<p class="shut">Run is shut. ${safe(w)}</p>`), ...(map.warnings || []).map(w => `<p>${safe(w)}</p>`)];
    warn.innerHTML = lines.join('');
    warn.hidden = !lines.length;
  };

  /* ---------- the log ---------- */
  const log = document.querySelector('[data-log]');
  const say = line => {
    const p = document.createElement('p');
    p.textContent = line;
    log.append(p);
    while (log.children.length > 400) log.firstChild.remove();
    log.scrollTop = log.scrollHeight;
  };

  document.querySelector('[data-show-log]').addEventListener('click', e => {
    const open = log.hasAttribute('hidden');
    if (open) log.removeAttribute('hidden'); else log.setAttribute('hidden', '');
    e.currentTarget.textContent = open ? 'Hide the output' : 'Show the output';
  });

  document.querySelector('[data-plumbing]').addEventListener('click', e => {
    plumbing = !plumbing;
    e.currentTarget.textContent = plumbing ? 'Hide networks' : 'Show networks';
    render();
  });

  plan.addEventListener('click', async () => {
    approved.clear();
    say('Asking what would change.');
    await fetch(api('/api/plan'), { method: 'POST' }).catch(() => say('The plan could not start.'));
  });

  apply.addEventListener('click', async () => {
    say('Running what was agreed.');
    const r = await fetch(api('/api/apply'), { method: 'POST' }).catch(() => null);
    if (r && !r.ok) {
      const body = await r.json().catch(() => ({}));
      say(body.error || 'It did not start.');
      (body.waiting || []).forEach(w => say(`Waiting for a yes on ${w}.`));
    }
  });

  /* ---------- what the program tells us ---------- */
  const events = new EventSource(api('/api/events'));
  events.addEventListener('map', e => {
    map = JSON.parse(e.data);
    if (picked && !map.nodes.some(n => n.id === picked)) { picked = null; panel.hidden = true; }
    paint();
    render();
  });
  events.addEventListener('log', e => say(JSON.parse(e.data).line));
  events.addEventListener('busy', e => {
    const b = JSON.parse(e.data);
    document.body.classList.toggle('busy', !!b.what);
    plan.disabled = !!b.what;
    if (b.what) apply.disabled = true; else paint();
    plan.textContent = b.what === 'plan' ? 'Looking' : 'Plan';
  });
  events.onerror = () => say('The map lost touch with Molda. The program may have stopped.');

  addEventListener('resize', () => iso.fit());
})();
