<script>
  import { molda, agree, apply, example, plan } from './molda.svelte.js';
  import Panel from './Panel.svelte';
  import Stage from './Stage.svelte';

  const EXAMPLES = [['aws', 'AWS'], ['azure', 'Azure'], ['google', 'Google Cloud'], ['hetzner', 'Hetzner']];

  let flat = $state(false);
  let all = $state(false);
  let output = $state(false);
  let picked = $state(null);
  let stage = $state();
  let log = $state();

  const wish = matchMedia('(prefers-color-scheme: dark)');
  let dark = $state(localStorage.getItem('molda-look') ? localStorage.getItem('molda-look') === 'dark' : wish.matches);
  $effect(() => {
    document.documentElement.dataset.look = dark ? 'dark' : 'light';
  });
  const turn = () => {
    dark = !dark;
    localStorage.setItem('molda-look', dark ? 'dark' : 'light');
  };

  const map = $derived(molda.map);
  const spot = $derived(map?.spots.find((s) => s.id === picked));
  const pick = (id) => (picked = id === picked ? null : id);
  const waiting = $derived((map?.locks ?? []).some((l) => !molda.agreed.includes(l.id)));
  const shut = $derived((map?.blocked ?? []).length > 0);
  const closed = $derived(molda.demo || !!molda.busy || !map?.planned || waiting || shut);
  const why = $derived(
    molda.demo ? 'The example can not be run.'
      : shut ? map.blocked[0]
        : waiting ? 'Agree to what will be destroyed first.'
          : !map?.planned ? 'Make a plan first.' : '',
  );
  const counts = $derived.by(() => {
    if (!map) return [];
    const s = map.summary;
    const out = [];
    if (map.planned) {
      for (const [n, word, tone] of [[s.create, 'new', 'create'], [s.update, 'changed', 'update'], [s.replace, 'made again', 'replace'], [s.delete, 'destroyed', 'delete']]) {
        if (n) out.push([`${n} ${word}`, tone]);
      }
      if (!out.length) out.push(['nothing will change', '']);
    }
    out.push([`${map.nodes.length} resources`, '']);
    if (s.hosts) out.push([`${s.hosts} host${s.hosts === 1 ? '' : 's'}`, '']);
    if (s.loose_hosts) out.push([`${s.loose_hosts} outside Terraform`, 'unknown']);
    return out;
  });

  $effect(() => {
    void molda.log.length;
    if (log) log.scrollTop = log.scrollHeight;
  });
</script>

<svelte:window onkeydown={(e) => e.key === 'Escape' && (picked = null)} />

<header>
  <b class="brand">Molda</b>
  {#if map?.example}
    <div class="choice" role="group" aria-label="Example">
      {#each EXAMPLES as [id, name] (id)}
        <button aria-pressed={map.example === id} onclick={() => { picked = null; example(id); }}>{name}</button>
      {/each}
    </div>
  {:else if map}
    <span class="folder">{map.folder}</span>
  {/if}
  <div class="right">
    <div class="choice" role="group" aria-label="View">
      <button aria-pressed={!flat} onclick={() => (flat = false)}>3D</button>
      <button aria-pressed={flat} onclick={() => (flat = true)}>Flat</button>
    </div>
    <button class="quiet" aria-pressed={all} onclick={() => (all = !all)}>Small parts</button>
    <button class="quiet" aria-pressed={output} onclick={() => (output = !output)}>Output</button>
    <button class="quiet round" onclick={turn} aria-label={dark ? 'Light colours' : 'Dark colours'}>
      <svg viewBox="0 0 20 20" width="17" height="17"><circle cx="10" cy="10" r="7" fill="none" stroke="currentColor" stroke-width="1.700" /><path d="M10 3a7 7 0 0 1 0 14z" fill="currentColor" /></svg>
    </button>
    <button class="pill" disabled={!!molda.busy} onclick={plan}>{molda.busy === 'plan' ? 'Looking' : 'Plan'}</button>
    <button class="pill run" disabled={closed} title={why} onclick={apply}>Run</button>
  </div>
</header>

<p class="counts">
  {#each counts as [text, tone] (text)}<span class={tone}>{text}</span>{/each}
</p>

<main class={{ busy: molda.busy }}>
  {#if map?.spots.length}
    <Stage bind:this={stage} {map} {all} {flat} {dark} {picked} onpick={pick} />
    <div class="tools">
      <button aria-label="Closer" onclick={() => stage.zoom(1.25)}>+</button>
      <button aria-label="Further away" onclick={() => stage.zoom(0.8)}>&minus;</button>
      <button aria-label="Show everything" onclick={() => stage.fit()}>
        <svg viewBox="0 0 16 16" width="14" height="14" fill="none" stroke="currentColor" stroke-width="1.700" stroke-linecap="round"><path d="M2 5.500V2h3.500M10.500 2H14v3.500M14 10.500V14h-3.500M5.500 14H2v-3.500" /></svg>
      </button>
    </div>
    {#if spot}<Panel {map} {spot} onpick={(id) => (picked = id)} />{/if}
  {:else if map}
    <p class="empty">There is nothing on the map yet. Press Plan to see what this folder would make.</p>
  {/if}
</main>

{#if map?.locks.length}
  <div class="locks">
    {#each map.locks.map((l) => ({ ...l, yes: molda.agreed.includes(l.id) })) as l (l.id)}
      <button class={{ yes: l.yes }} aria-pressed={l.yes} onclick={() => agree(l.id)}>
        <b>{l.name}</b> {l.why}{l.yes ? ', agreed' : ', press to agree'}
      </button>
    {/each}
  </div>
{/if}

{#if map && (map.blocked?.length || map.warnings.length)}
  <div class="notes">
    {#each map.blocked ?? [] as w, i (i)}<p class="shut">Run is shut. {w}</p>{/each}
    {#each map.warnings as w, i (i)}<p>{w}</p>{/each}
  </div>
{/if}

{#if output}
  <section class="log" bind:this={log} aria-live="polite">
    {#each molda.log as line, i (i)}<p>{line}</p>{/each}
  </section>
{/if}
