<script>
    import { onMount } from 'svelte';
    import { cortexState } from '$lib/core/store.svelte.js';

    let models = $state([]);
    let loading = $state(true);
    let providerFilter = $state('ALL');
    let categoryFilter = $state('ALL');
    let query = $state('');

    async function load() {
        loading = true;
        try {
            const r = await fetch('/api/models');
            if (r.ok) {
                const data = await r.json();
                models = data.models ?? [];
            }
        } finally {
            loading = false;
        }
    }

    let categories = $derived(['ALL', ...Array.from(new Set(models.map(m => m.category).filter(Boolean))).sort()]);

    let filtered = $derived(
        models.filter(m => {
            if (providerFilter !== 'ALL' && m.provider !== providerFilter) return false;
            if (categoryFilter !== 'ALL' && m.category !== categoryFilter) return false;
            if (query.trim()) {
                const q = query.trim().toLowerCase();
                return (
                    m.name?.toLowerCase().includes(q) ||
                    m.category?.toLowerCase().includes(q) ||
                    m.provider?.toLowerCase().includes(q)
                );
            }
            return true;
        })
    );

    function cc(cat) {
        const map = {
            FLASH: '#22d3ee',
            PRO: '#a78bfa',
            GEMMA: '#34d399',
            NEMOTRON: '#84cc16',
            VISION: '#fb923c',
            SAFETY: '#f87171',
            EMBEDDING: '#38bdf8',
            MISTRAL: '#fbbf24',
        };
        return map[cat] ?? '#94a3b8';
    }

    onMount(load);
</script>

<div class="mm-root">
    <div class="mm-hdr">
        <div>
            <div class="mm-title">ATHENAFUSIONX // UNIFIED_MODEL_MANIFEST</div>
            <div class="mm-sub">ACTIVE CORTEX: <span class="mm-active-id">{cortexState.activeModel}</span></div>
        </div>
        <div class="mm-count">{filtered.length} / {models.length} MODELS</div>
    </div>

    <div class="mm-controls">
        <input bind:value={query} placeholder="filter models by id, provider, category..." class="mm-search" />
        <div class="mm-filter-row">
            {#each ['ALL', 'Google', 'Nvidia'] as p}
                <button
                    class="mm-chip"
                    class:active={providerFilter === p}
                    onclick={() => providerFilter = p}
                >{p.toUpperCase()}</button>
            {/each}
            <span class="mm-sep">│</span>
            {#each categories as c}
                <button
                    class="mm-chip"
                    class:active={categoryFilter === c}
                    onclick={() => categoryFilter = c}
                >{c}</button>
            {/each}
        </div>
    </div>

    <div class="mm-body">
        {#if loading}
            <div class="mm-empty">INDEXING MODEL MANIFEST...</div>
        {:else if filtered.length === 0}
            <div class="mm-empty">NO MATCHING MODELS FOUND</div>
        {:else}
            <div class="mm-grid">
                {#each filtered as m}
                    <button
                        class="mm-card"
                        class:selected={cortexState.activeModel === m.name}
                        onclick={() => cortexState.activeModel = m.name}
                    >
                        <div class="mm-card-top">
                            <span class="mm-provider" class:google={m.provider === 'Google'}>{m.provider}</span>
                            <span class="mm-cat" style="color:{cc(m.category)};border-color:{cc(m.category)}33">{m.category}</span>
                        </div>
                        <div class="mm-name">{m.name}</div>
                        <div class="mm-ctx">{m.context || 'Standard Context'}</div>
                    </button>
                {/each}
            </div>
        {/if}
    </div>
</div>

<style>
    .mm-root { display:flex; flex-direction:column; height:100%; background:#020208; font-family:'JetBrains Mono',monospace; }
    .mm-hdr { flex:none; display:flex; justify-content:space-between; align-items:center; padding:12px 16px; border-bottom:1px solid rgba(56,189,248,.12); background:#03050d; }
    .mm-title { font-size:11px; font-weight:900; letter-spacing:.16em; color:#38bdf8; }
    .mm-sub { font-size:8px; color:rgba(255,255,255,.35); margin-top:3px; }
    .mm-active-id { color:#34d399; font-weight:900; }
    .mm-count { font-size:9px; color:rgba(56,189,248,.5); font-weight:700; }

    .mm-controls { flex:none; padding:10px 14px; border-bottom:1px solid rgba(255,255,255,.05); display:flex; flex-direction:column; gap:8px; }
    .mm-search { width:100%; background:#000; border:1px solid rgba(56,189,248,.2); color:#e2e8f0; font-size:10px; padding:6px 9px; outline:none; font-family:'JetBrains Mono',monospace; }
    .mm-search:focus { border-color:rgba(56,189,248,.5); }
    .mm-filter-row { display:flex; flex-wrap:wrap; align-items:center; gap:4px; }
    .mm-sep { color:rgba(255,255,255,.1); font-size:9px; margin:0 2px; }
    .mm-chip { background:rgba(255,255,255,.03); border:1px solid rgba(255,255,255,.08); color:rgba(255,255,255,.4); font-size:8px; font-weight:900; padding:3px 7px; cursor:pointer; font-family:'JetBrains Mono',monospace; }
    .mm-chip.active { background:rgba(56,189,248,.14); border-color:rgba(56,189,248,.45); color:#38bdf8; }

    .mm-body { flex:1; overflow-y:auto; padding:12px 14px; }
    .mm-empty { padding:40px; text-align:center; font-size:10px; color:rgba(255,255,255,.25); }
    .mm-grid { display:grid; grid-template-columns:repeat(auto-fill, minmax(230px, 1fr)); gap:8px; }
    .mm-card { text-align:left; padding:10px; background:#04060e; border:1px solid rgba(255,255,255,.07); cursor:pointer; font-family:'JetBrains Mono',monospace; transition:all .12s; display:flex; flex-direction:column; gap:5px; }
    .mm-card:hover { border-color:rgba(56,189,248,.35); background:rgba(56,189,248,.04); }
    .mm-card.selected { border-color:#34d399; background:rgba(52,211,153,.06); box-shadow:0 0 12px rgba(52,211,153,.12); }
    .mm-card-top { display:flex; justify-content:space-between; align-items:center; }
    .mm-provider { font-size:8px; font-weight:900; color:#76b900; letter-spacing:.08em; }
    .mm-provider.google { color:#38bdf8; }
    .mm-cat { font-size:7px; font-weight:900; padding:1px 5px; border:1px solid; }
    .mm-name { font-size:10px; font-weight:700; color:#e2e8f0; word-break:break-all; }
    .mm-ctx { font-size:8px; color:rgba(255,255,255,.3); }
</style>
