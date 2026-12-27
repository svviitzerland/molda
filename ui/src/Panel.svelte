<script>
  import { glyph, picture } from './glyphs.js';
  import { WORD } from './molda.svelte.js';

  let { map, spot, onpick } = $props();

  const node = $derived(map.nodes.find((n) => n.id === spot.node));
  const hosts = $derived((node.hosts ?? []).filter((h) => (spot.hosts ?? []).includes(h.name)));
  const nameOf = (id) => map.spots.find((s) => s.id === id)?.name;
  const small = (id) => {
    const s = map.spots.find((x) => x.id === id);
    return map.nodes.find((n) => n.id === s?.node)?.minor;
  };
  const from = $derived(map.flows.filter((f) => f.to === spot.id && !small(f.from)).map((f) => f.from));
  const to = $derived(map.flows.filter((f) => f.from === spot.id && !small(f.to)).map((f) => f.to));
  const floor = (id) => map.floors.find((f) => f.id === id);
  const way = $derived.by(() => {
    const out = [];
    for (let f = floor(spot.floor); f; f = floor(f.parent)) out.unshift(f.name);
    return out;
  });
  const across = $derived((spot.across ?? []).map((id) => floor(id)?.name).filter(Boolean));
</script>

{#snippet links(title, list)}
  {#if list.length}
    <h3>{title}</h3>
    <div class="links">
      {#each list as id, i (i)}<button onclick={() => onpick(id)}>{nameOf(id)}</button>{/each}
    </div>
  {/if}
{/snippet}

<aside aria-label="About {spot.name}">
  <header>
    <span class="icon">
      <img src={node.icon ? picture(node.icon) : glyph(node.kind)} alt="" />
    </span>
    <div>
      <h2>{spot.name}</h2>
      <p>{node.what}{spot.count > 1 ? `, ${spot.count} of them` : ''}</p>
    </div>
    <button class="shut" aria-label="Close" onclick={() => onpick(null)}>
      <svg viewBox="0 0 16 16" width="14" height="14"><path d="M3 3l10 10M13 3L3 13" stroke="currentColor" stroke-width="1.800" stroke-linecap="round" /></svg>
    </button>
  </header>

  {#if spot.change !== 'none'}<p class="change {spot.change}">{WORD[spot.change]}</p>{/if}
  {#if node.note && spot.change !== 'none'}<p class="note">{node.note}</p>{/if}

  <dl>
    {#if way.length}<dt>Where</dt><dd>{way.join(' / ')}</dd>{/if}
    {#if across.length}<dt>Subnets</dt><dd>{across.join(', ')}</dd>{/if}
    {#if spot.address}<dt>Address</dt><dd>{spot.address}</dd>{/if}
    {#if node.resource_type}<dt>Type</dt><dd><code>{node.resource_type}</code></dd>{/if}
    {#if node.group}<dt>Module</dt><dd><code>{node.group}</code></dd>{/if}
  </dl>

  {@render links('Gets traffic from', from)}
  {@render links('Sends traffic to', to)}

  {#each hosts as h (h.name)}
    <section>
      <h3>
        {h.name}
        {#each h.runs ?? [] as r, i (i)}<img src={picture(r)} alt={r.split('/')[1]} title={r.split('/')[1]} />{/each}
      </h3>
      <p>{h.groups.length ? h.groups.join(', ') : 'no group'}{h.matched_on ? `, found by ${h.matched_on}` : ', not in Terraform'}</p>
      {#if h.tasks.length}
        <ul>
          {#each h.tasks as t, i (i)}
            <li class={t.change}>{t.name}{#if t.why}<small>{t.why}</small>{/if}</li>
          {/each}
        </ul>
      {/if}
    </section>
  {/each}
</aside>

<style>
  aside {
    position: absolute;
    top: 0;
    right: 16px;
    width: 300px;
    max-height: calc(100% - 16px);
    overflow: auto;
    background: var(--card);
    border-radius: 18px;
    padding: 18px;
    box-shadow: var(--lift);
    font-size: 13.5px;
  }
  header {
    display: flex;
    gap: 12px;
    align-items: center;
    margin-bottom: 14px;
  }
  header div {
    min-width: 0;
    flex: 1;
  }
  .icon {
    background: #fff;
    border-radius: 12px;
    padding: 5px;
    display: grid;
    flex: none;
  }
  .icon img {
    width: 38px;
    height: 38px;
    object-fit: contain;
  }
  h2 {
    margin: 0;
    font-size: 17px;
    line-height: 1.25;
    overflow-wrap: anywhere;
  }
  p {
    margin: 0;
    color: var(--quiet);
  }
  .shut {
    border: 0;
    background: none;
    color: var(--quiet);
    cursor: pointer;
    padding: 8px;
    align-self: start;
    border-radius: 8px;
  }
  .shut:hover {
    color: var(--text);
    background: var(--soft);
  }
  .change {
    display: inline-block;
    border-radius: 999px;
    padding: 2px 11px;
    color: #fff;
    font-weight: 650;
    margin-bottom: 10px;
    background: var(--steel);
  }
  .create.change { background: var(--green); }
  .update.change { background: var(--amber); }
  .replace.change { background: var(--violet); }
  .delete.change { background: var(--red); }
  .note {
    margin-bottom: 10px;
  }
  dl {
    display: grid;
    grid-template-columns: auto 1fr;
    gap: 6px 14px;
    margin: 0;
  }
  dt {
    color: var(--quiet);
  }
  dd {
    margin: 0;
    text-align: right;
    overflow-wrap: anywhere;
  }
  code {
    font-size: 12px;
  }
  h3 {
    font-size: 13px;
    margin: 16px 0 7px;
    display: flex;
    align-items: center;
    gap: 7px;
  }
  h3 img {
    width: 20px;
    height: 20px;
    padding: 3px;
    background: #fff;
    border-radius: 6px;
  }
  .links {
    display: flex;
    flex-wrap: wrap;
    gap: 6px;
  }
  .links button {
    border: 0;
    background: var(--soft);
    color: var(--text);
    font: inherit;
    border-radius: 999px;
    padding: 4px 12px;
    cursor: pointer;
  }
  .links button:hover {
    background: var(--press);
  }
  section {
    background: var(--soft);
    border-radius: 14px;
    padding: 12px 14px;
    margin-top: 16px;
  }
  section h3 {
    margin: 0;
  }
  ul {
    list-style: none;
    margin: 8px 0 0;
    padding: 0;
  }
  li {
    padding: 2px 0 2px 15px;
    position: relative;
  }
  li::before {
    content: '';
    position: absolute;
    left: 0;
    top: 9px;
    width: 7px;
    height: 7px;
    border-radius: 50%;
    background: var(--press);
  }
  li.update::before { background: var(--amber); }
  li.create::before { background: var(--green); }
  li.delete::before { background: var(--red); }
  li.unknown::before { background: var(--steel); }
  small {
    display: block;
    color: var(--quiet);
  }
  @media (max-width: 760px) {
    aside {
      left: 10px;
      right: 10px;
      width: auto;
      top: auto;
      bottom: 10px;
      max-height: 55%;
    }
  }
</style>
