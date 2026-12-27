<script>
  import { onMount } from 'svelte';
  import { picture } from './glyphs.js';
  import { layout } from './layout.js';
  import { short, WORD } from './molda.svelte.js';
  import { createScene, STEP } from './scene.js';

  let { map, all, flat, dark, picked, onpick } = $props();

  let canvas;
  let scene = $state.raw(null);
  // Counts up whenever the camera moved, so the names follow it.
  let moved = $state(0);
  let near = $state.raw(new Set());
  let shape = '';

  const plan = $derived(layout(map, all));

  onMount(() => {
    const s = createScene(canvas, { onpick, onmove: () => moved++ });
    s.resize();
    scene = s;
    const watch = new ResizeObserver(() => {
      s.resize();
      s.fit(true);
    });
    watch.observe(canvas.parentElement);
    return () => {
      watch.disconnect();
      s.destroy();
    };
  });

  $effect(() => scene?.theme(dark));
  $effect(() => {
    if (!scene) return;
    scene.build(map, plan);
    // Only a map of another shape is worth moving the camera for.
    const next = plan.floors.map((f) => `${f.floor.id}${f.w}${f.d}`).join() + plan.spots.length;
    if (next !== shape) scene.fit(!shape);
    shape = next;
  });
  let sight = false;
  $effect(() => {
    if (scene && flat !== sight) scene.view(flat ? 'flat' : 'deep');
    sight = flat;
  });
  $effect(() => {
    void plan;
    if (scene) near = scene.pick(picked);
  });

  const labels = $derived.by(() => {
    void moved;
    if (!scene) return { spots: [], floors: [], size: 12 };
    const k = scene.scale();
    const size = Math.max(10, Math.min(14, k * 0.36));
    return {
      size,
      small: k < 16,
      tiny: k < 11,
      floors: plan.floors.map((f) => {
        const [x, y] = scene.flatten(f.x + 0.4, f.level * STEP, f.z + 0.5);
        return { f, x, y };
      }),
      spots: plan.spots.map((s) => {
        const [x, y] = scene.flatten(s.x, (s.level - 1) * STEP, s.z + 1.0);
        return { s, node: plan.nodes.get(s.spot.node), x, y, wide: Math.max(k * (flat ? 3.45 : 4.4), 60) };
      }),
    };
  });

  export const fit = () => scene?.fit();
  export const zoom = (by) => scene?.zoom(by);
</script>

<div class="stage">
  <canvas bind:this={canvas} aria-hidden="true"></canvas>
  <div class="names" style:font-size="{labels.size}px">
    {#each labels.floors as { f, x, y } (f.floor.id)}
      {#if !labels.tiny || f.level < 3}
        <div class="floor {f.floor.change}" style:transform="translate({x}px, {y}px) translateY(-50%)">
          {#if f.floor.icon}<img src={picture(f.floor.icon)} alt="" />{/if}
          <b>{f.floor.name}</b>
          {#if f.floor.detail && !labels.small}<span>{f.floor.detail}</span>{/if}
          {#if f.floor.elsewhere}<span>made elsewhere</span>{/if}
          {#if f.floor.change !== 'none'}<em>{WORD[f.floor.change]}</em>{/if}
        </div>
      {/if}
    {/each}
    {#each labels.spots as { s, node, x, y, wide } (s.spot.id)}
      <button
        class={['spot', s.spot.change, { far: picked && !near.has(s.spot.id), picked: picked === s.spot.id }]}
        style:transform="translate({x}px, {y}px) translateX(-50%)"
        style:max-width="{wide}px"
        onclick={() => onpick(s.spot.id)}
        aria-label="{s.spot.name}, {node.what}{s.spot.change === 'none' ? '' : `, ${WORD[s.spot.change]}`}"
      >
        {#if !labels.tiny}
          <b>{s.spot.name}{#if s.spot.count > 1}<i>{s.spot.count}</i>{/if}</b>
          {#if !labels.small && (s.spot.change === 'none' || labels.size > 12)}<span>{short(node.what)}</span>{/if}
        {/if}
        {#if s.spot.change !== 'none' && !labels.tiny}<em>{WORD[s.spot.change]}</em>{/if}
      </button>
    {/each}
  </div>
</div>

<style>
  .stage {
    position: absolute;
    inset: 0;
    overflow: hidden;
    touch-action: none;
  }
  canvas {
    width: 100%;
    height: 100%;
    display: block;
    cursor: grab;
  }
  .names {
    position: absolute;
    inset: 0;
    pointer-events: none;
    line-height: 1.25;
  }
  .floor,
  .spot {
    position: absolute;
    left: 0;
    top: 0;
    will-change: transform;
  }
  .floor {
    display: flex;
    align-items: center;
    gap: 0.45em;
    white-space: nowrap;
    color: var(--quiet);
  }
  .floor b {
    color: var(--text);
    font-weight: 650;
  }
  .floor img {
    width: 1.5em;
    height: 1.5em;
    border-radius: 3px;
    background: #fff;
  }
  .spot {
    pointer-events: auto;
    display: grid;
    justify-items: center;
    border: 0;
    padding: 0.1em 0.35em;
    border-radius: 0.5em;
    background: none;
    color: var(--text);
    font: inherit;
    text-shadow: 0 0 3px var(--halo), 0 0 3px var(--halo), 0 0 5px var(--halo), 0 0 5px var(--halo);
    cursor: pointer;
    transition: opacity 0.15s;
  }
  .spot b,
  .spot span {
    max-width: 100%;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .spot b {
    font-weight: 650;
  }
  .spot i {
    font-style: normal;
    margin-left: 0.4em;
    padding: 0 0.45em;
    border-radius: 1em;
    background: var(--text);
    color: var(--card);
    text-shadow: none;
    font-size: 0.85em;
  }
  .spot span {
    color: var(--quiet);
    font-size: 0.86em;
  }
  .spot.far {
    opacity: 0.35;
  }
  .spot.picked,
  .spot:hover {
    background: var(--card);
  }
  em {
    font-style: normal;
    font-weight: 650;
    font-size: 0.82em;
    padding: 0.05em 0.6em;
    margin-top: 0.1em;
    text-shadow: none;
    border-radius: 1em;
    color: #fff;
    white-space: nowrap;
    background: var(--steel);
  }
  .create em { background: var(--green); }
  .update em { background: var(--amber); }
  .replace em { background: var(--violet); }
  .delete em { background: var(--red); }
  .delete b { text-decoration: line-through; }
</style>
