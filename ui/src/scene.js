// The three dimensional half of the map. Floors on floors, a card with the
// official icon on every tile, and the traffic between them. Names are plain
// HTML on top of it, so they stay sharp and can be read out loud.

import {
  AmbientLight, BufferAttribute, BufferGeometry, CanvasTexture, DirectionalLight,
  ExtrudeGeometry, Group, InstancedMesh, LineBasicMaterial, LineLoop, Mesh, MeshLambertMaterial,
  MeshBasicMaterial, Object3D, OrthographicCamera, PCFShadowMap, Plane, Raycaster, Scene, Shape,
  SphereGeometry, Sprite, SpriteMaterial, SRGBColorSpace, Vector2, Vector3, WebGLRenderer,
} from 'three';
import { OrbitControls } from 'three/addons/controls/OrbitControls.js';
import { Line2 } from 'three/addons/lines/Line2.js';
import { LineGeometry } from 'three/addons/lines/LineGeometry.js';
import { LineMaterial } from 'three/addons/lines/LineMaterial.js';
import { glyph, picture } from './glyphs.js';
import { route } from './layout.js';

export const STEP = 0.46;
const TILE = 1.9;
const RISE = 0.3;
/** Where the camera stands, seen in three dimensions and from above. */
const SIGHT = { deep: { turn: 0.3, tilt: 0.62 }, flat: { turn: 0, tilt: 0.0001 } };

const LIGHT = {
  cloud: ['#ffffff', '#cfd8e3'], region: ['#eef4fb', '#b9cde4'], group: ['#eef1f6', '#bcc6d4'],
  network: ['#f0eafd', '#a583ea'], zone: ['#fafbff', '#b7bfd6'],
  open: ['#e6f4d9', '#8dbb4c'], closed: ['#dcf1f2', '#4fb3b8'], subnet: ['#dfedfd', '#6fa8e8'],
  tile: '#ffffff', card: '#ffffff', way: '#7b8aa0', dot: '#2f7de1', sun: 1.7, sky: 1.75,
};
const DARK = {
  cloud: ['#1d242f', '#46546a'], region: ['#263140', '#4d6684'], group: ['#29313d', '#566479'],
  network: ['#352c50', '#8f6fe0'], zone: ['#3b3a56', '#686c96'],
  open: ['#36502a', '#86b84a'], closed: ['#20494e', '#45a7ae'], subnet: ['#284468', '#5b97dd'],
  tile: '#55637a', card: '#ffffff', way: '#9fb0c8', dot: '#7dbcff', sun: 1.5, sky: 1.9,
};
export const CHANGE = {
  create: '#1fa971', update: '#e09a1a', replace: '#8a5cf0', delete: '#e2483f', unknown: '#7189a6',
};

function rounded(w, d, r) {
  const s = new Shape();
  s.moveTo(r, 0);
  s.lineTo(w - r, 0).quadraticCurveTo(w, 0, w, r);
  s.lineTo(w, d - r).quadraticCurveTo(w, d, w - r, d);
  s.lineTo(r, d).quadraticCurveTo(0, d, 0, d - r);
  s.lineTo(0, r).quadraticCurveTo(0, 0, r, 0);
  return s;
}

/** A slab with round corners. Its top is at `y`. */
function slab(w, d, h, r) {
  const g = new ExtrudeGeometry(rounded(w, d, Math.min(r, w / 2, d / 2)), { depth: h, bevelEnabled: false, curveSegments: 6 });
  g.rotateX(Math.PI / 2);
  return g;
}

export function createScene(canvas, { onpick, onmove }) {
  const calm = matchMedia('(prefers-reduced-motion: reduce)');
  const renderer = new WebGLRenderer({ canvas, antialias: true, alpha: true });
  renderer.shadowMap.enabled = true;
  renderer.shadowMap.type = PCFShadowMap;
  const scene = new Scene();
  const camera = new OrthographicCamera(-1, 1, 1, -1, -400, 800);
  const controls = new OrbitControls(camera, canvas);
  controls.enableDamping = !calm.matches;
  controls.dampingFactor = 0.12;
  controls.maxPolarAngle = 1.25;
  controls.zoomToCursor = true;
  controls.screenSpacePanning = true;
  // A map is dragged, and turned with the other button.
  controls.mouseButtons = { LEFT: 2, MIDDLE: 1, RIGHT: 0 };
  controls.touches = { ONE: 1, TWO: 2 };

  const sky = new AmbientLight('#ffffff', 1);
  const sun = new DirectionalLight('#ffffff', 1);
  sun.castShadow = true;
  sun.shadow.mapSize.set(2048, 2048);
  sun.shadow.bias = -0.0006;
  sun.shadow.normalBias = 0.03;
  scene.add(sky, sun, sun.target);

  let world = new Group();
  scene.add(world);
  let look = LIGHT;
  let current = null;
  let ways = [];
  let tiles = new Map();
  let dots = null;
  let picked = null;
  let size = { w: 1, h: 1 };
  let mode = 'deep';
  let travel = null;
  let dirty = true;
  let gone = false;

  // ---------- the cards ----------
  const cards = new Map();
  const images = new Map();
  const load = (src) => {
    if (!images.has(src)) {
      images.set(src, new Promise((done) => {
        const i = new Image();
        i.onload = () => done(i);
        i.onerror = () => done(null);
        i.src = src;
      }));
    }
    return images.get(src);
  };
  const plate = (c, x, y, s, r) => {
    c.beginPath();
    c.roundRect(x, y, s, s, r);
    c.fill();
  };
  function card(node) {
    const name = `${node.icon ?? node.kind}|${node.badge ?? ''}|${look === DARK}`;
    if (cards.has(name)) return cards.get(name);
    const paper = document.createElement('canvas');
    paper.width = paper.height = 256;
    const texture = new CanvasTexture(paper);
    texture.colorSpace = SRGBColorSpace;
    texture.anisotropy = 4;
    cards.set(name, texture);
    const front = look.card;
    Promise.all([
      load(node.icon ? picture(node.icon) : glyph(node.kind)),
      node.badge ? load(picture(node.badge)) : null,
    ]).then(([main, badge]) => {
      const c = paper.getContext('2d');
      c.shadowColor = 'rgba(20, 30, 50, 0.28)';
      c.shadowBlur = 16;
      c.shadowOffsetY = 6;
      c.fillStyle = front;
      plate(c, 18, 14, 220, 42);
      c.shadowColor = 'transparent';
      const m = main ?? null;
      if (m) {
        // The whole icon, never cut and never stretched.
        const room = node.icon?.startsWith('aws/') ? 176 : 148;
        const k = room / Math.max(m.width || 1, m.height || 1);
        const [w, h] = [(m.width || 1) * k, (m.height || 1) * k];
        c.drawImage(m, 128 - w / 2, 124 - h / 2, w, h);
      }
      if (badge) {
        c.fillStyle = front;
        plate(c, 164, 160, 78, 20);
        c.drawImage(badge, 176, 172, 54, 54);
      }
      texture.needsUpdate = true;
      dirty = true;
    });
    return texture;
  }

  // ---------- building ----------
  function clear() {
    world.traverse((o) => {
      o.geometry?.dispose();
      for (const m of [o.material].flat()) if (m && !(o instanceof Sprite)) m.dispose();
    });
    scene.remove(world);
    world = new Group();
    scene.add(world);
    ways = [];
    tiles = new Map();
    dots = null;
  }

  const tone = (f) => {
    if (f.kind !== 'subnet') return look[f.kind];
    return f.public === true ? look.open : f.public === false ? look.closed : look.subnet;
  };

  function build(map, plan) {
    clear();
    current = { map, plan };
    sky.intensity = look.sky;
    sun.intensity = look.sun;
    for (const f of plan.floors) {
      const [fill, edge] = tone(f.floor);
      const y = f.level * STEP;
      const change = f.floor.change !== 'none' && CHANGE[f.floor.change];
      const material = new MeshLambertMaterial({ color: fill });
      if (f.floor.change === 'delete') Object.assign(material, { transparent: true, opacity: 0.6 });
      const m = new Mesh(slab(f.w, f.d, STEP * 0.92, 0.35), material);
      m.position.set(f.x, y, f.z);
      m.receiveShadow = true;
      m.castShadow = true;
      world.add(m);
      const points = rounded(f.w, f.d, Math.min(0.35, f.d / 2)).getPoints(6);
      const g = new BufferGeometry();
      g.setAttribute('position', new BufferAttribute(new Float32Array(points.flatMap((p) => [p.x, 0, p.y])), 3));
      const line = new LineLoop(g, new LineBasicMaterial({ color: change || edge }));
      line.position.set(f.x, y + 0.012, f.z);
      world.add(line);
    }
    for (const s of plan.spots) {
      const node = plan.nodes.get(s.spot.node);
      const y = (s.level - 1) * STEP;
      const change = CHANGE[s.spot.change];
      const g = new Group();
      g.position.set(s.x, y, s.z);
      g.userData.id = s.spot.id;
      const heap = Math.min(3, s.spot.count);
      for (let i = 0; i < heap; i++) {
        const base = new Mesh(
          slab(TILE, TILE, RISE * 0.86, 0.4),
          new MeshLambertMaterial({ color: change ?? look.tile, transparent: s.spot.change === 'delete', opacity: s.spot.change === 'delete' ? 0.55 : 1 }),
        );
        base.position.set(-TILE / 2, RISE * (i + 1), -TILE / 2);
        base.castShadow = true;
        base.receiveShadow = true;
        g.add(base);
      }
      const face = new Sprite(new SpriteMaterial({ map: card(node), transparent: true, depthTest: false }));
      face.scale.set(1.85, 1.85, 1);
      face.position.y = RISE * heap + 0.62;
      face.renderOrder = 5;
      g.add(face);
      g.userData.face = face;
      g.userData.heap = heap;
      world.add(g);
      tiles.set(s.spot.id, { g, s, node });
    }
    lines();
    pick(picked);
    const b = bounds();
    sun.position.set(b.cx - b.r * 0.55, b.r * 1.7, b.cz + b.r * 0.35);
    sun.target.position.set(b.cx, 0, b.cz);
    const c = sun.shadow.camera;
    Object.assign(c, { left: -b.r * 1.1, right: b.r * 1.1, top: b.r * 1.1, bottom: -b.r * 1.1, near: 0.1, far: b.r * 4 });
    c.updateProjectionMatrix();
    dirty = true;
  }

  function lines() {
    const { map, plan } = current;
    const where = new Map(plan.spots.map((s) => [s.spot.id, s]));
    for (const f of map.flows) {
      const a = where.get(f.from);
      const b = where.get(f.to);
      if (!a || !b) continue;
      const high = Math.max(a.level, b.level) * STEP - STEP + 0.05;
      const flat = route(a, b);
      const points = [];
      flat.forEach(([x, z], i) => {
        const last = i === 0 ? a : i === flat.length - 1 ? b : null;
        if (i === 0 || i === flat.length - 1) {
          points.push(new Vector3(x, (last.level - 1) * STEP + 0.05, z));
          return;
        }
        // Round every corner a little.
        const [px, pz] = flat[i - 1];
        const [nx, nz] = flat[i + 1];
        const from = Math.hypot(x - px, z - pz);
        const to = Math.hypot(nx - x, nz - z);
        const r = Math.min(0.45, from / 2, to / 2);
        if (r < 0.01) return;
        const p = [x + ((px - x) / from) * r, z + ((pz - z) / from) * r];
        const q = [x + ((nx - x) / to) * r, z + ((nz - z) / to) * r];
        for (let k = 0; k <= 5; k++) {
          const t = k / 5;
          const mix = (u, v, w) => (1 - t) * (1 - t) * u + 2 * t * (1 - t) * v + t * t * w;
          points.push(new Vector3(mix(p[0], x, q[0]), high, mix(p[1], z, q[1])));
        }
      });
      const g = new LineGeometry();
      g.setPositions(points.flatMap((p) => [p.x, p.y, p.z]));
      const dying = a.spot.change === 'delete' || b.spot.change === 'delete';
      const fresh = [a, b].find((e) => ['create', 'replace'].includes(e.spot.change));
      const colour = dying ? CHANGE.delete : fresh ? CHANGE[fresh.spot.change] : look.way;
      const m = new LineMaterial({
        color: colour, linewidth: 2, transparent: true, dashed: dying || f.quiet, dashSize: 0.22, gapSize: 0.18,
      });
      m.resolution.set(size.w, size.h);
      const l = new Line2(g, m);
      l.computeLineDistances();
      l.renderOrder = 2;
      world.add(l);
      const lengths = [0];
      for (let i = 1; i < points.length; i++) lengths.push(lengths[i - 1] + points[i].distanceTo(points[i - 1]));
      ways.push({ f, l, points, lengths, long: lengths.at(-1), dying, colour });
    }
    const moving = ways.filter((w) => !w.f.quiet && !w.dying);
    if (moving.length) {
      dots = new InstancedMesh(new SphereGeometry(0.1, 12, 8), new MeshBasicMaterial({ color: look.dot }), moving.length);
      dots.userData.ways = moving;
      dots.frustumCulled = false;
      dots.renderOrder = 3;
      world.add(dots);
      walk(0);
    }
  }

  const helper = new Object3D();
  function walk(time) {
    if (!dots) return;
    dots.userData.ways.forEach((w, i) => {
      const far = ((time * 0.0021 + i * 1.7) % (w.long + 1.5));
      const k = w.lengths.findIndex((l) => l >= far);
      const hide = k < 1 || calm.matches || !w.l.visible || w.faded;
      if (hide) helper.scale.setScalar(0);
      else {
        helper.scale.setScalar(1);
        const t = (far - w.lengths[k - 1]) / (w.lengths[k] - w.lengths[k - 1] || 1);
        helper.position.lerpVectors(w.points[k - 1], w.points[k], t);
        helper.position.y += 0.04;
      }
      helper.updateMatrix();
      dots.setMatrixAt(i, helper.matrix);
    });
    dots.instanceMatrix.needsUpdate = true;
  }

  // ---------- picking ----------
  function pick(id) {
    picked = id && tiles.has(id) ? id : null;
    const near = new Set([picked]);
    for (const w of ways) {
      const mine = w.f.from === picked || w.f.to === picked;
      if (mine) near.add(w.f.from).add(w.f.to);
      w.l.visible = !w.f.quiet || mine;
      w.faded = !!picked && !mine;
      w.l.material.opacity = w.faded ? 0.14 : 1;
      w.l.material.linewidth = mine ? 3.2 : 2;
      w.l.material.color.set(mine && w.colour === look.way ? look.dot : w.colour);
    }
    for (const [key, t] of tiles) {
      const far = picked && !near.has(key);
      t.g.userData.face.material.opacity = far ? 0.35 : t.s.spot.change === 'delete' ? 0.75 : 1;
      t.g.userData.face.scale.setScalar(key === picked ? 2.05 : 1.85);
    }
    dirty = true;
    return near;
  }

  const ray = new Raycaster();
  const spot = new Vector2();
  function under(e) {
    const r = canvas.getBoundingClientRect();
    spot.set(((e.clientX - r.left) / r.width) * 2 - 1, -((e.clientY - r.top) / r.height) * 2 + 1);
    ray.setFromCamera(spot, camera);
    const hit = ray.intersectObjects([...tiles.values()].map((t) => t.g), true)[0];
    return hit?.object.parent.userData.id ?? null;
  }
  let down = null;
  const press = (e) => (down = [e.clientX, e.clientY]);
  const release = (e) => {
    if (down && e.button === 0 && Math.hypot(e.clientX - down[0], e.clientY - down[1]) < 5) onpick(under(e));
    down = null;
  };
  const hover = (e) => {
    if (!e.buttons) canvas.style.cursor = under(e) ? 'pointer' : 'grab';
  };
  canvas.addEventListener('pointerdown', press);
  canvas.addEventListener('pointerup', release);
  canvas.addEventListener('pointermove', hover);

  // ---------- the camera ----------
  function bounds() {
    const xs = [];
    const zs = [];
    for (const f of current?.plan.floors ?? []) {
      xs.push(f.x, f.x + f.w);
      zs.push(f.z, f.z + f.d);
    }
    for (const s of current?.plan.spots ?? []) {
      xs.push(s.x - 1.4, s.x + 1.4);
      zs.push(s.z - 1.2, s.z + 1.6);
    }
    if (!xs.length) return { x0: 0, x1: 1, z0: 0, z1: 1, cx: 0, cz: 0, r: 5 };
    const [x0, x1, z0, z1] = [Math.min(...xs), Math.max(...xs), Math.min(...zs), Math.max(...zs)];
    return { x0, x1, z0, z1, cx: (x0 + x1) / 2, cz: (z0 + z1) / 2, r: Math.hypot(x1 - x0, z1 - z0) / 2 + 2 };
  }

  const put = (v) => {
    const out = new Vector3(
      Math.sin(v.turn) * Math.sin(v.tilt), Math.cos(v.tilt), Math.cos(v.turn) * Math.sin(v.tilt),
    ).multiplyScalar(100);
    controls.target.set(v.x, 0, v.z);
    camera.position.copy(controls.target).add(out);
    camera.zoom = v.zoom;
    camera.lookAt(controls.target);
    camera.updateProjectionMatrix();
    camera.updateMatrixWorld();
  };

  /** The sight that shows everything, from the side asked for. */
  function whole(turn, tilt) {
    const b = bounds();
    put({ turn, tilt, x: b.cx, z: b.cz, zoom: 1 });
    // The corners of what is really there, not of one big box around it.
    const seen = [];
    const see = (x, y, z) => seen.push(new Vector3(x, y, z).project(camera));
    for (const f of current.plan.floors) {
      for (const x of [f.x, f.x + f.w]) for (const z of [f.z, f.z + f.d]) see(x, f.level * STEP, z);
    }
    for (const s of current.plan.spots) {
      for (const x of [s.x - 1.5, s.x + 1.5]) {
        see(x, s.level * STEP + 1.4, s.z);
        see(x, 0, s.z + 2.2);
      }
    }
    const [l, r] = [Math.min(...seen.map((p) => p.x)), Math.max(...seen.map((p) => p.x))];
    const [u, d] = [Math.max(...seen.map((p) => p.y)), Math.min(...seen.map((p) => p.y))];
    const room = { w: 1 - 48 / size.w, h: 1 - 56 / size.h };
    const zoom = Math.min((2 * room.w) / (r - l), (2 * room.h) / (u - d));
    // The middle of the picture, back on the ground.
    ray.setFromCamera(new Vector2((l + r) / 2, (u + d) / 2), camera);
    const at = ray.ray.intersectPlane(new Plane(new Vector3(0, 1, 0), 0), new Vector3()) ?? new Vector3(b.cx, 0, b.cz);
    return { turn, tilt, x: at.x, z: at.z, zoom };
  }

  const now = () => ({
    turn: controls.getAzimuthalAngle(), tilt: controls.getPolarAngle(),
    x: controls.target.x, z: controls.target.z, zoom: camera.zoom,
  });

  function fit(quick = false) {
    if (!current) return;
    const from = now();
    const to = whole(SIGHT[mode].turn, SIGHT[mode].tilt);
    if (quick || calm.matches) {
      put(to);
      travel = null;
    } else {
      put(from);
      travel = { from, to, start: performance.now() };
    }
    dirty = true;
  }

  function resize() {
    const r = canvas.parentElement.getBoundingClientRect();
    size = { w: Math.max(1, r.width), h: Math.max(1, r.height) };
    renderer.setPixelRatio(Math.min(devicePixelRatio, 2));
    renderer.setSize(size.w, size.h, false);
    const k = 40;
    Object.assign(camera, { left: -size.w / k, right: size.w / k, top: size.h / k, bottom: -size.h / k });
    camera.updateProjectionMatrix();
    for (const w of ways) w.l.material.resolution.set(size.w, size.h);
    dirty = true;
  }

  /** A place in the scene as pixels on the stage. */
  const v = new Vector3();
  const flatten = (x, y, z) => {
    v.set(x, y, z).project(camera);
    return [((v.x + 1) / 2) * size.w, ((1 - v.y) / 2) * size.h];
  };
  /** How many pixels one step is. */
  const scale = () => (camera.zoom * size.w) / (camera.right - camera.left);

  controls.addEventListener('change', () => (dirty = true));
  controls.addEventListener('start', () => (travel = null));

  let before = 0;
  const frame = (time) => {
    if (gone) return;
    requestAnimationFrame(frame);
    if (document.hidden) return;
    if (travel) {
      const t = Math.min(1, (performance.now() - travel.start) / 650);
      const e = 1 - (1 - t) ** 3;
      const mix = (k) => travel.from[k] + (travel.to[k] - travel.from[k]) * e;
      put({ turn: mix('turn'), tilt: mix('tilt'), x: mix('x'), z: mix('z'), zoom: mix('zoom') });
      dirty = true;
      if (t >= 1) travel = null;
    } else controls.update();
    // Thirty times a second is plenty for a few dots.
    const step = !calm.matches && dots && time - before > 33;
    if (!dirty && !step) return;
    if (step) {
      before = time;
      walk(time);
    }
    if (dirty) onmove();
    dirty = false;
    renderer.render(scene, camera);
  };
  requestAnimationFrame(frame);

  return {
    build,
    pick,
    fit,
    resize,
    flatten,
    scale,
    theme(dark) {
      look = dark ? DARK : LIGHT;
      if (current) build(current.map, current.plan);
    },
    view(next) {
      mode = next;
      controls.enableRotate = next === 'deep';
      fit();
    },
    zoom(by) {
      camera.zoom *= by;
      camera.updateProjectionMatrix();
      dirty = true;
    },
    destroy() {
      gone = true;
      clear();
      controls.dispose();
      renderer.dispose();
      canvas.removeEventListener('pointerdown', press);
      canvas.removeEventListener('pointerup', release);
      canvas.removeEventListener('pointermove', hover);
    },
  };
}
