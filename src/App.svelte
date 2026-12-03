<script lang="ts">
import { ide, layout, fileTreeTrigger } from '$lib/core/store.svelte.js';
import { connectWS, pushTermLine } from '$lib/core/NexusWS.js';
import { fly } from 'svelte/transition';
import { onMount, onDestroy } from 'svelte';
import { createNexusSocket } from '$lib/nexus_socket.svelte.js';

import NavHeader   from '$lib/components/NavHeader.svelte';
import GhostBlade  from '$lib/components/GhostBlade.svelte';
import Sidebar     from '$lib/components/Sidebar.svelte';
import Editor      from '$lib/components/Editor.svelte';
import Terminal    from '$lib/components/Terminal.svelte';
import StatusBar   from '$lib/components/StatusBar.svelte';
import VitalsView  from '$lib/components/VitalsView.svelte';
import MemoryVault from '$lib/components/MemoryVault.svelte';
import SecOps      from '$lib/components/SecOps.svelte';
import AgentLab    from '$lib/components/AgentLab.svelte';

let socket = createNexusSocket('/ws/telemetry');
onDestroy(() => socket.destroy());

let activeNav = $state('NEXUS_OS');

let openInput = $state('');
let openError = $state('');

async function openFile(path: string) {
    if (!path?.trim()) return;
    openError = '';

    if (ide.openTabs.some(t => t.path === path)) {
        ide.activeTab = path;
        activeNav = 'IDE';
        return;
    }

    try {
        const r = await fetch(`/api/fs/read?path=${encodeURIComponent(path)}`);
        if (!r.ok) {
            openError = `Cannot open: ${path} (HTTP ${r.status})`;
            pushTermLine(`!! [IDE] ${openError}`, 'text-rose-400');
            return;
        }
        const data = await r.json();
        ide.mountFile(path, data.content ?? '');
        activeNav = 'IDE';
        pushTermLine(`>> [IDE] Opened: ${path}`, 'text-emerald-400');
    } catch (e: unknown) {
        const msg = e instanceof Error ? e.message : String(e);
        openError = msg;
        pushTermLine(`!! [IDE] Open failed: ${msg}`, 'text-rose-400');
    }
}

async function submitOpenInput(e: Event) {
    e.preventDefault();
    const p = openInput.trim();
    if (p) {
        await openFile(p);
        openInput = '';
    }
}

async function createFile(path: string) {
    if (!path) return;
    try {
        const r = await fetch('/api/fs/write', {
            method: 'POST',
            headers: { 'Content-Type': 'application/json' },
            body: JSON.stringify({
                path,
                content: `// ${path}\n// Created by NEXUS IDE — ${new Date().toISOString()}\n\n`
            })
        });
        if (r.ok) {
            pushTermLine(`>> [IDE] Created: ${path}`, 'text-emerald-400');
            fileTreeTrigger.value++;
            await openFile(path);
        } else {
            pushTermLine(`!! [IDE] Create failed: HTTP ${r.status}`, 'text-rose-400');
        }
    } catch (e: unknown) {
        const msg = e instanceof Error ? e.message : String(e);
        pushTermLine(`!! [IDE] ${msg}`, 'text-rose-400');
    }
}

let isSaving = $state(false);
let saveMsg  = $state('');
let autoSave = $state(false);
let autoSaveTimer: ReturnType<typeof setTimeout> | undefined;

async function saveFile() {
    const path = ide.activeTab;
    if (!path) return;
    const tab = ide.openTabs.find(t => t.path === path);
    if (!tab || !tab.isDirty) return;

    isSaving = true;
    try {
        const r = await fetch('/api/fs/write', {
            method: 'POST',
            headers: { 'Content-Type': 'application/json' },
            body: JSON.stringify({ path, content: tab.content ?? '' })
        });
        if (r.ok) {
            ide.markSaved(path);
            saveMsg = '✓ SAVED';
            pushTermLine(`>> [IDE] Saved: ${path}`, 'text-emerald-400');
        } else {
            saveMsg = `!! SAVE FAILED ${r.status}`;
            pushTermLine(`!! [IDE] Save failed: ${r.status}`, 'text-rose-400');
        }
    } catch (e: unknown) {
        const msg = e instanceof Error ? e.message : String(e);
        saveMsg = `!! ${msg}`;
    } finally {
        isSaving = false;
        setTimeout(() => (saveMsg = ''), 2500);
    }
}

$effect(() => {
    const path = ide.activeTab;
    if (!autoSave || !path) return;
    const tab = ide.openTabs.find(t => t.path === path);
    if (tab?.isDirty && !isSaving) {
        clearTimeout(autoSaveTimer);
        autoSaveTimer = setTimeout(saveFile, 1000);
    }
});

function handleGlobalKey(e: KeyboardEvent) {
    if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === 's') {
        e.preventDefault();
        if (activeNav === 'IDE') {
            clearTimeout(autoSaveTimer);
            saveFile();
        }
    }
}

async function runDirective(directive: string) {
    pushTermLine(`>> [WORKSPACE] ${directive}`, 'text-cyan-400');
    try {
        const r = await fetch('/api/task', {
            method: 'POST',
            headers: { 'Content-Type': 'application/json' },
            body: JSON.stringify({ directive })
        });
        if (r.ok) pushTermLine('>> Task queued — watch terminal below.', 'text-emerald-400');
        else pushTermLine(`!! HTTP ${r.status}`, 'text-rose-400');
    } catch (e: unknown) {
        const msg = e instanceof Error ? e.message : String(e);
        pushTermLine(`!! ${msg}`, 'text-rose-400');
    }
}

let snapshots    = $state<Array<{ path: string; hash?: string; timestamp: string }>>([]);
let snapsLoading = $state(false);
let snapMsg      = $state('');

async function loadSnaps() {
    snapsLoading = true;
    snapMsg = '';
    try {
        const r = await fetch('/api/lazarus/snapshots');
        if (r.ok) snapshots = [...(await r.json())].reverse();
        else snapshots = [];
    } catch {
        snapshots = [];
    } finally {
        snapsLoading = false;
    }
}

async function restoreSnap(hash = '') {
    snapMsg = `Queuing restore for ${hash.slice(0, 8)}...`;
    try {
        await fetch('/api/task', {
            method: 'POST',
            headers: { 'Content-Type': 'application/json' },
            body: JSON.stringify({ directive: `restore snapshot ${hash}` })
        });
        snapMsg = `✓ Restore queued for ${hash.slice(0, 8)} — check terminal.`;
    } catch (e: unknown) {
        const msg = e instanceof Error ? e.message : String(e);
        snapMsg = `!! ${msg}`;
    }
    setTimeout(() => (snapMsg = ''), 5000);
}

$effect(() => {
    if (activeNav === 'HISTORY') loadSnaps();
});

onMount(() => {
    connectWS();
    pushTermLine('>> [NEXUS] Singularity OS v4.2.3 — Node.js Runtime Bridge', 'text-cyan-400');
    pushTermLine('>> [NEXUS] All systems nominal. WebSocket connecting to /ws/telemetry...', 'text-gray-400');
});
</script>

<svelte:window onkeydown={handleGlobalKey} />

<div class="nexus-root">

    <NavHeader bind:activeNav />

    <div class="body-row">

        {#if layout.explorerVisible}
            <aside class="sidebar-col" transition:fly={{ x: -224, duration: 160, opacity: 1 }}>
                <div class="open-box">
                    <div class="open-label">OPEN FILE</div>
                    <form onsubmit={submitOpenInput} class="open-row">
                        <input
                            bind:value={openInput}
                            placeholder="server.ts"
                            class="open-inp"
                            autocomplete="off"
                            spellcheck="false"
                        />
                        <button type="submit" class="open-go" title="Open">↵</button>
                    </form>
                    {#if openError}
                        <div class="open-err">{openError}</div>
                    {/if}
                </div>
                <Sidebar onFileSelect={openFile} onCreateFile={createFile} />
            </aside>
        {/if}

        <main class="main-col">

            {#if activeNav === 'NEXUS_OS'}
                <div class="panel-scroll nexus-os-panel">
                    <div class="os-hero">
                        <div class="os-hero-glyph">◈</div>
                        <div class="os-hero-text">
                            <div class="os-hero-title">NEXUS SINGULARITY</div>
                            <div class="os-hero-sub">v4.2.3 // ATHENAFUSIONX // NODE RUNTIME BRIDGE</div>
                        </div>
                    </div>
                    <div class="os-grid">
                        <div class="os-card os-card--main">
                            <div class="os-card-hdr">SYSTEM_ARCHITECTURE</div>
                            <div class="os-node-grid">
                                {#each [
                                    ['EXPRESS_BRIDGE',  '#22d3ee'],
                                    ['NEURAL_AGENT',    '#34d399'],
                                    ['ORCHESTRATOR',    '#a78bfa'],
                                    ['ARBITER',         '#f87171'],
                                    ['TASK_MANAGER',    '#fbbf24'],
                                    ['MEMORY_PALACE',   '#a78bfa'],
                                    ['SCHEDULER',       '#22d3ee'],
                                    ['LAZARUS_VAULT',   '#fb923c'],
                                    ['SELF_HEALER',     '#34d399'],
                                    ['SANDBOX',         '#f87171'],
                                    ['THERMAL_GOV',     '#fb923c'],
                                    ['MODEL_MANIFEST',  '#fbbf24'],
                                ] as [sys, c], i}
                                    <div class="os-node" style="animation-delay:{i*60}ms;border-color:{c}22">
                                        <span class="os-node-dot" style="background:{c};box-shadow:0 0 5px {c}"></span>
                                        <span class="os-node-lbl" style="color:{c}bb">{sys}</span>
                                    </div>
                                {/each}
                            </div>
                        </div>

                        <div class="os-card">
                            <div class="os-card-hdr">RUNTIME_STACK</div>
                            {#each [
                                ['PRIMARY_MODEL',  'GEMMA 4 31B-IT (MANIFEST)', '#fbbf24'],
                                ['BACKEND',        'NODE.JS 22 / EXPRESS',      '#fb923c'],
                                ['FRONTEND',       'SVELTE 5 / VITE 6',         '#f97316'],
                                ['VAULT',          'LAZARUS LEDGER JSON',       '#22d3ee'],
                                ['ATLAS',          '78 INDEXED SYMBOLS',        '#34d399'],
                                ['MODELS',         '139 UNIFIED PROVIDERS',     '#34d399'],
                                ['HOST',           '0.0.0.0:3000',              '#a78bfa'],
                                ['WEBSOCKET',      '/ws/telemetry',             '#818cf8'],
                            ] as [k, v, c]}
                                <div class="os-kv">
                                    <span class="os-k">{k}</span>
                                    <span class="os-v" style="color:{c}">{v}</span>
                                </div>
                            {/each}
                        </div>
                    </div>

                    <div class="os-quick-row">
                        {#each [
                            { label:'OPEN IDE',      color:'#22d3ee', action:()=>activeNav='IDE'        },
                            { label:'WORKSPACE',     color:'#34d399', action:()=>activeNav='WORKSPACE'  },
                            { label:'VITALS',        color:'#fb923c', action:()=>activeNav='VITALS'     },
                            { label:'MEMORY PALACE', color:'#a78bfa', action:()=>activeNav='MEMORY'     },
                        ] as btn}
                            <button class="os-quick-btn" style="--bc:{btn.color}" onclick={btn.action}>
                                {btn.label} ›
                            </button>
                        {/each}
                    </div>

                    <div class="vitals-box">
                        <div class="vitals-box-hdr">LIVE VMO TELEMETRY</div>
                        <div class="vitals-box-grid">
                            <div>Connected: <strong>{socket.telemetry.connected ? '🟢 LIVE' : '🔴 OFFLINE'}</strong></div>
                            <div>Active VMOs: <strong>{socket.telemetry.active_vmos}</strong></div>
                            <div>Next Handle: <strong>{socket.telemetry.next_handle}</strong></div>
                            <div>Resonance: <strong>{socket.telemetry.resonance.toFixed(2)}</strong></div>
                        </div>
                    </div>

                    <div class="os-term-wrap">
                        <div class="panel-section-hdr" style="color:#22d3ee">SYSTEM_OUTPUT</div>
                        <div class="os-term-inner">
                            <Terminal />
                        </div>
                    </div>
                </div>

            {:else if activeNav === 'IDE'}
                <div class="ide-shell">
                    <div class="tab-bar">
                        {#each ide.openTabs as tab (tab.path)}
                            <button
                                class="ide-tab"
                                class:tab-active={ide.activeTab === tab.path}
                                onclick={() => ide.activeTab = tab.path}
                                title={tab.path}
                            >
                                <span class="tab-name">{tab.path.split('/').at(-1)}</span>
                                {#if tab.isDirty}
                                    <span class="tab-dirty" title="Unsaved changes">●</span>
                                {/if}
                                <span
                                    class="tab-close"
                                    role="button"
                                    tabindex="-1"
                                    onclick={(e) => { e.stopPropagation(); ide.closeTab(tab.path); }}
                                    onkeydown={(e) => e.key === 'Enter' && ide.closeTab(tab.path)}
                                >×</span>
                            </button>
                        {/each}

                        {#if ide.openTabs.length === 0}
                            <div class="tab-empty-hint">← open a file from the sidebar</div>
                        {/if}

                        <div class="tab-controls">
                            {#if ide.activeTab}
                                <label class="autosave-toggle" title="Toggle auto-save (1s debounce)">
                                    <input type="checkbox" bind:checked={autoSave} />
                                    <span class="as-label">AUTO</span>
                                </label>
                                {#if isSaving}
                                    <span class="save-status saving">⟳ SAVING…</span>
                                {:else if saveMsg}
                                    <span class="save-status" class:save-ok={saveMsg.startsWith('✓')} class:save-err={saveMsg.startsWith('!!')}>
                                        {saveMsg}
                                    </span>
                                {/if}
                                <button class="save-btn" onclick={saveFile} disabled={isSaving} title="Save (Ctrl+S)">
                                    SAVE
                                </button>
                            {/if}
                        </div>
                    </div>

                    <div class="editor-pane">
                        {#if ide.activeTab}
                            <Editor path={ide.activeTab} />
                        {:else}
                            <div class="ide-welcome">
                                <div class="iw-glyph">◈</div>
                                <div class="iw-title">NEXUS IDE</div>
                                <div class="iw-hints">
                                    <span>← Type a path in OPEN FILE to load any file</span>
                                    <span>← Click a file in the tree</span>
                                    <span>Ctrl+S · save &nbsp;│&nbsp; Vim bindings active</span>
                                </div>
                            </div>
                        {/if}
                    </div>

                    <div class="ide-term-strip">
                        <Terminal />
                    </div>
                </div>

            {:else if activeNav === 'WORKSPACE'}
                <div class="panel-scroll ws-panel">
                    <div class="ws-hero">
                        <span class="ws-hero-title">WORKSPACE_DNA_MAP</span>
                        <span class="ws-hero-sub">BUILD PIPELINE // NEXUS SINGULARITY</span>
                    </div>

                    <div class="os-card" style="margin-bottom: 10px; background: rgba(52,211,153,.05); border-color: rgba(52,211,153,.2);">
                        <div class="os-card-hdr" style="color: #34d399;">LIVE SUBSTRATE TELEMETRY</div>
                        <div class="os-node-grid" style="grid-template-columns: repeat(4, 1fr);">
                            <div class="os-kv"><span class="os-k">STATUS</span> <span class="os-v" style="color:#22d3ee">{socket.telemetry.status}</span></div>
                            <div class="os-kv"><span class="os-k">ACTIVE VMOs</span> <span class="os-v" style="color:#34d399">{socket.telemetry.active_vmos}</span></div>
                            <div class="os-kv"><span class="os-k">NEXT HANDLE</span> <span class="os-v" style="color:#a78bfa">{socket.telemetry.next_handle}</span></div>
                            <div class="os-kv"><span class="os-k">RESONANCE</span> <span class="os-v" style="color:#fbbf24">{socket.telemetry.resonance.toFixed(2)}</span></div>
                        </div>
                    </div>

                    <div class="ws-grid">
                        <div class="ws-group" style="--gc:#22d3ee">
                            <div class="ws-group-title">BUILD_PIPELINE</div>
                            {#each [
                                ['LIST MODELS',    'inspect unified model manifest'],
                                ['ATLAS SYMBOLS',  'inspect lazarus atlas symbols'],
                                ['VAULT LEDGER',   'list all lazarus vault snapshots'],
                                ['MEMORY DUMP',    'list active memory strands'],
                            ] as [l, d]}
                                <button class="ws-btn" onclick={() => runDirective(d)}>▶ {l}</button>
                            {/each}
                        </div>

                        <div class="ws-group" style="--gc:#a78bfa">
                            <div class="ws-group-title">NEURAL_OPS</div>
                            {#each [
                                ['SECURITY AUDIT', 'audit all source files for security vulnerabilities'],
                                ['SCAN MARKERS',   'search all source files for TODO FIXME HACK SUTURE markers'],
                                ['WAKE CORTEX',    'wake ghost cortex and inspect active models'],
                                ['CHECK VITALS',   'inspect runtime vitals and telemetry'],
                            ] as [l, d]}
                                <button class="ws-btn" onclick={() => runDirective(d)}>▶ {l}</button>
                            {/each}
                        </div>

                        <div class="ws-group" style="--gc:#ef4444">
                            <div class="ws-group-title">HARDWARE_OVERRIDE</div>
                            <button class="ws-btn" onclick={() => socket.send('PULSE_VMO')}>▶ PULSE VMO (ALLOCATE RAM)</button>
                            <button class="ws-btn" onclick={() => socket.send('WAKE_GHOST')}>▶ WAKE GHOST (TRIGGER MOE)</button>
                            <button class="ws-btn" onclick={() => socket.send('RECLAIM_ALL')}>▶ RECLAIM ALL HANDLES</button>
                        </div>
                    </div>

                    <div class="ws-term">
                        <div class="panel-section-hdr" style="color:#34d399">NEURAL_OUTPUT</div>
                        <div class="ws-term-log">
                            {#if socket.telemetry.live_logs && socket.telemetry.live_logs.length === 0}
                                <div style="opacity: 0.3;">[Awaiting Neural Stream...]</div>
                            {:else if socket.telemetry.live_logs}
                                {#each socket.telemetry.live_logs as log}
                                    <div style="white-space: pre-wrap; margin-bottom: 4px;">{log}</div>
                                {/each}
                            {/if}
                        </div>
                    </div>
                </div>

            {:else if activeNav === 'VITALS'}
                <div class="fill-panel"><VitalsView /></div>

            {:else if activeNav === 'MEMORY'}
                <div class="fill-panel"><MemoryVault /></div>

            {:else if activeNav === 'SECOPS'}
                <div class="fill-panel"><SecOps /></div>

            {:else if activeNav === 'AGENT-LAB'}
                <div class="fill-panel"><AgentLab /></div>

            {:else if activeNav === 'HISTORY'}
                <div class="panel-scroll history-panel">
                    <div class="hist-hdr">
                        <div>
                            <div class="hist-title">LAZARUS_VAULT</div>
                            <div class="hist-sub">TEMPORAL LEDGER // FILE SNAPSHOTS // TIME-TRAVEL RESTORE</div>
                        </div>
                        <button class="hist-refresh" onclick={loadSnaps}>⟳ REFRESH</button>
                    </div>
                    {#if snapMsg}
                        <div class="snap-msg">{snapMsg}</div>
                    {/if}
                    {#if snapsLoading}
                        <div class="hist-loading">
                            <div class="loading-spin"></div>
                            SCANNING VAULT...
                        </div>
                    {:else if snapshots.length === 0}
                        <div class="hist-empty">
                            <div style="font-size:36px;opacity:.15;margin-bottom:12px;">◎</div>
                            NO SNAPSHOTS FOUND<br>
                            <span style="font-size:10px;opacity:.5;margin-top:6px;display:block">
                                Edit and save any file in IDE to create a snapshot
                            </span>
                        </div>
                    {:else}
                        <div class="snap-list">
                            {#each snapshots as snap}
                                <div class="snap-row">
                                    <div class="snap-info">
                                        <div class="snap-path">{snap.path}</div>
                                        <div class="snap-meta">
                                            <span class="snap-hash">{snap.hash?.slice(0,12) ?? '—'}</span>
                                            <span class="snap-ts">{snap.timestamp}</span>
                                        </div>
                                    </div>
                                    <div class="snap-actions">
                                        <button class="snap-open" onclick={() => openFile(snap.path)}>OPEN</button>
                                        <button class="snap-restore" onclick={() => restoreSnap(snap.hash)}>RESTORE</button>
                                    </div>
                                </div>
                            {/each}
                        </div>
                    {/if}
                </div>

            {:else}
                <div class="panel-placeholder">[{activeNav}_MODULE_OFFLINE]</div>
            {/if}

        </main>

        <GhostBlade />

    </div>

    <StatusBar />

</div>

<style>
:global(html, body) { margin: 0; padding: 0; height: 100vh; background: #000; overflow: hidden; }
:global(*) { box-sizing: border-box; }
:global(::-webkit-scrollbar) { width: 4px; height: 4px; }
:global(::-webkit-scrollbar-track) { background: #000; }
:global(::-webkit-scrollbar-thumb) { background: #1e3a4a; border-radius: 2px; }

.nexus-root { position: fixed; inset: 0; display: flex; flex-direction: column; font-family: 'JetBrains Mono', monospace; background: #000; color: #e2e8f0; }
.body-row { flex: 1; display: flex; overflow: hidden; min-height: 0; }
.main-col { flex: 1; display: flex; flex-direction: column; overflow: hidden; min-width: 0; }
.fill-panel { flex: 1; overflow: hidden; display: flex; flex-direction: column; }
.panel-scroll { flex: 1; overflow-y: auto; padding: 18px; }

.sidebar-col { width: 224px; flex: none; display: flex; flex-direction: column; border-right: 1px solid rgba(0,255,255,.07); background: #020208; overflow: hidden; }
.open-box { flex: none; padding: 8px; border-bottom: 1px solid rgba(0,255,255,.06); background: #010106; }
.open-label { font-size: 7px; font-weight: 900; letter-spacing: .14em; color: rgba(0,255,255,.3); margin-bottom: 4px; }
.open-row { display: flex; gap: 4px; }
.open-inp { flex: 1; min-width: 0; background: #000; border: 1px solid rgba(0,255,255,.15); color: #22d3ee; font-size: 10px; padding: 4px 6px; outline: none; font-family: 'JetBrains Mono', monospace; }
.open-inp:focus { border-color: rgba(0,255,255,.5); }
.open-go { width: 26px; background: rgba(34,211,238,.12); border: 1px solid rgba(0,255,255,.25); color: #22d3ee; cursor: pointer; font-size: 11px; }
.open-err { font-size: 8px; color: #f87171; margin-top: 4px; }

.os-hero { display: flex; align-items: center; gap: 14px; padding-bottom: 14px; border-bottom: 1px solid rgba(0,255,255,.08); margin-bottom: 16px; }
.os-hero-glyph { font-size: 30px; color: #00ffff; text-shadow: 0 0 18px rgba(0,255,255,.55); }
.os-hero-title { font-size: 16px; font-weight: 900; letter-spacing: .2em; color: #22d3ee; }
.os-hero-sub { font-size: 9px; color: rgba(0,255,255,.35); letter-spacing: .12em; margin-top: 2px; }

.os-grid { display: grid; grid-template-columns: 1.5fr 1fr; gap: 12px; margin-bottom: 14px; }
.os-card { border: 1px solid rgba(0,255,255,.1); background: rgba(2,6,18,.8); padding: 12px; }
.os-card-hdr { font-size: 8px; font-weight: 900; letter-spacing: .15em; color: rgba(0,255,255,.45); margin-bottom: 10px; }
.os-node-grid { display: grid; grid-template-columns: repeat(3, minmax(0, 1fr)); gap: 6px; }
.os-node { display: flex; align-items: center; gap: 7px; padding: 7px 8px; border: 1px solid rgba(255,255,255,.08); background: rgba(0,0,0,.45); }
.os-node-dot { width: 6px; height: 6px; border-radius: 50%; flex: none; }
.os-node-lbl { font-size: 8px; font-weight: 800; letter-spacing: .06em; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.os-kv { display: flex; justify-content: space-between; align-items: center; padding: 4px 0; border-bottom: 1px solid rgba(255,255,255,.04); font-size: 9px; }
.os-k { color: rgba(255,255,255,.35); }
.os-v { font-weight: 800; }

.os-quick-row { display: grid; grid-template-columns: repeat(4, 1fr); gap: 8px; }
.os-quick-btn { padding: 9px 10px; background: rgba(0,0,0,.5); border: 1px solid color-mix(in srgb, var(--bc) 30%, transparent); color: var(--bc); font-size: 9px; font-weight: 900; letter-spacing: .1em; cursor: pointer; font-family: 'JetBrains Mono', monospace; transition: background .15s; }
.os-quick-btn:hover { background: color-mix(in srgb, var(--bc) 12%, transparent); }

.vitals-box { margin-top: 14px; padding: 12px; border: 1px solid rgba(0,255,255,.18); background: rgba(0,10,20,.55); }
.vitals-box-hdr { color: #22d3ee; font-size: 9px; font-weight: 900; letter-spacing: .12em; margin-bottom: 8px; }
.vitals-box-grid { display: grid; grid-template-columns: repeat(4, 1fr); gap: 8px; font-size: 10px; color: #94a3b8; }

.os-term-wrap { margin-top: 14px; border: 1px solid rgba(0,255,255,.1); }
.panel-section-hdr { font-size: 8px; font-weight: 900; letter-spacing: .14em; padding: 6px 10px; background: #02040c; border-bottom: 1px solid rgba(0,255,255,.08); }
.os-term-inner { height: 220px; }

.ide-shell { display: flex; flex-direction: column; height: 100%; overflow: hidden; }
.tab-bar { flex: none; display: flex; align-items: center; height: 32px; background: #02020a; border-bottom: 1px solid rgba(0,255,255,.08); padding: 0 6px; gap: 3px; overflow-x: auto; }
.ide-tab { display: flex; align-items: center; gap: 6px; padding: 4px 10px; background: rgba(0,0,0,.4); border: 1px solid rgba(255,255,255,.06); color: rgba(255,255,255,.45); font-size: 10px; font-family: 'JetBrains Mono', monospace; cursor: pointer; }
.ide-tab.tab-active { color: #22d3ee; border-color: rgba(34,211,238,.4); background: rgba(34,211,238,.06); }
.tab-dirty { color: #fb923c; font-size: 8px; }
.tab-close { opacity: .45; margin-left: 4px; font-size: 12px; }
.tab-close:hover { opacity: 1; color: #f87171; }
.tab-empty-hint { font-size: 9px; color: rgba(255,255,255,.25); padding: 0 8px; }
.tab-controls { margin-left: auto; display: flex; align-items: center; gap: 8px; }
.autosave-toggle { display: flex; align-items: center; gap: 4px; font-size: 8px; color: rgba(255,255,255,.4); cursor: pointer; }
.save-status { font-size: 8px; color: #94a3b8; }
.save-status.save-ok { color: #34d399; }
.save-status.save-err { color: #f87171; }
.save-btn { background: rgba(34,211,238,.12); border: 1px solid rgba(34,211,238,.35); color: #22d3ee; font-size: 8px; font-weight: 900; padding: 3px 9px; cursor: pointer; font-family: 'JetBrains Mono', monospace; }
.editor-pane { flex: 1; min-height: 0; overflow: hidden; }
.ide-welcome { height: 100%; display: flex; flex-direction: column; align-items: center; justify-content: center; gap: 10px; background: #010106; color: rgba(0,255,255,.25); }
.iw-glyph { font-size: 40px; color: rgba(0,255,255,.2); }
.iw-title { font-size: 13px; font-weight: 900; letter-spacing: .2em; color: rgba(0,255,255,.45); }
.iw-hints { display: flex; flex-direction: column; gap: 4px; font-size: 9px; text-align: center; color: rgba(255,255,255,.28); }
.ide-term-strip { height: 170px; flex: none; border-top: 1px solid rgba(0,255,255,.08); }

.ws-hero { display: flex; justify-content: space-between; align-items: baseline; padding-bottom: 10px; margin-bottom: 12px; border-bottom: 1px solid rgba(52,211,153,.15); }
.ws-hero-title { font-size: 13px; font-weight: 900; letter-spacing: .16em; color: #34d399; }
.ws-hero-sub { font-size: 8px; color: rgba(52,211,153,.4); }
.ws-grid { display: grid; grid-template-columns: repeat(3, 1fr); gap: 10px; margin-bottom: 14px; }
.ws-group { border: 1px solid color-mix(in srgb, var(--gc) 20%, transparent); background: rgba(0,0,0,.5); padding: 10px; display: flex; flex-direction: column; gap: 5px; }
.ws-group-title { font-size: 8px; font-weight: 900; letter-spacing: .14em; color: var(--gc); margin-bottom: 4px; }
.ws-btn { text-align: left; padding: 6px 8px; background: rgba(255,255,255,.02); border: 1px solid rgba(255,255,255,.07); color: #cbd5e1; font-size: 9px; cursor: pointer; font-family: 'JetBrains Mono', monospace; transition: all .12s; }
.ws-btn:hover { border-color: var(--gc); color: var(--gc); background: rgba(255,255,255,.04); }
.ws-term { border: 1px solid rgba(52,211,153,.15); height: 220px; display: flex; flex-direction: column; }
.ws-term-log { font-family: 'JetBrains Mono', monospace; font-size: 10px; color: #a78bfa; padding: 10px; overflow-y: auto; flex: 1; background: #000; }

.hist-hdr { display: flex; justify-content: space-between; align-items: center; padding-bottom: 12px; border-bottom: 1px solid rgba(167,139,250,.15); margin-bottom: 12px; }
.hist-title { font-size: 13px; font-weight: 900; letter-spacing: .16em; color: #a78bfa; }
.hist-sub { font-size: 8px; color: rgba(167,139,250,.4); margin-top: 3px; }
.hist-refresh { background: rgba(167,139,250,.1); border: 1px solid rgba(167,139,250,.25); color: #a78bfa; font-size: 9px; padding: 5px 10px; cursor: pointer; font-family: 'JetBrains Mono', monospace; }
.snap-msg { padding: 8px 10px; border: 1px solid rgba(167,139,250,.35); color: #c4b5fd; font-size: 10px; margin-bottom: 10px; }
.hist-loading, .hist-empty { padding: 40px 10px; text-align: center; font-size: 10px; color: rgba(167,139,250,.4); }
.snap-list { display: flex; flex-direction: column; gap: 6px; }
.snap-row { display: flex; justify-content: space-between; align-items: center; gap: 10px; padding: 9px 12px; border: 1px solid rgba(167,139,250,.14); background: rgba(167,139,250,.03); }
.snap-info { min-width: 0; flex: 1; }
.snap-path { font-size: 10px; font-weight: 700; color: #c4b5fd; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.snap-meta { display: flex; gap: 10px; font-size: 8px; color: rgba(255,255,255,.3); margin-top: 3px; }
.snap-actions { display: flex; gap: 6px; flex: none; }
.snap-open, .snap-restore { padding: 4px 9px; font-size: 8px; font-weight: 900; cursor: pointer; font-family: 'JetBrains Mono', monospace; }
.snap-open { background: rgba(34,211,238,.1); border: 1px solid rgba(34,211,238,.3); color: #22d3ee; }
.snap-restore { background: rgba(167,139,250,.12); border: 1px solid rgba(167,139,250,.35); color: #a78bfa; }

.panel-placeholder { padding: 40px; text-align: center; color: rgba(255,255,255,.3); font-size: 11px; }
</style>
