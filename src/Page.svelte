<script lang="ts">
// ═══════════════════════════════════════════════════════════════════════
//  AthenaFusionX — Master SPA
// ═══════════════════════════════════════════════════════════════════════

import { ide, layout, fileTreeTrigger, cortexState } from '$lib/core/store.svelte.js';
import { pushTermLine }                   from '$lib/core/NexusWS.js';
import { fly }                            from 'svelte/transition';
import { onMount, onDestroy }             from 'svelte';
import { createNexusSocket }              from '$lib/nexus_socket.svelte.js';

import NavHeader     from '$lib/components/NavHeader.svelte';
import GhostBlade    from '$lib/components/GhostBlade.svelte';
import Sidebar       from '$lib/components/Sidebar.svelte';
import Editor        from '$lib/components/Editor.svelte';
import Terminal      from '$lib/components/Terminal.svelte';
import StatusBar     from '$lib/components/StatusBar.svelte';
import VitalsView    from '$lib/components/VitalsView.svelte';
import MemoryVault   from '$lib/components/MemoryVault.svelte';
import SecOps        from '$lib/components/SecOps.svelte';
import AgentLab      from '$lib/components/AgentLab.svelte';
import ModelManifest from '$lib/components/ModelManifest.svelte';
import CommandPalette from '$lib/components/CommandPalette.svelte';

let socket = createNexusSocket('/ws/telemetry');
onDestroy(() => socket.destroy());

let activeNav = $state('ATHENA_OS');

let openInput  = $state('');
let openError  = $state('');

async function openFile(path: string) {
    if (!path?.trim()) return;
    openError = '';
    if (ide.openTabs.some((t: any) => t.path === path)) {
        ide.activeTab = path;
        activeNav = 'IDE';
        return;
    }
    try {
        const r = await fetch(`/api/fs/read?path=${encodeURIComponent(path)}`);
        if (!r.ok) throw new Error(`HTTP ${r.status}`);
        const d = await r.json();
        ide.mountFile(path, d.content ?? '');
        activeNav = 'IDE';
        pushTermLine(`>> [IDE] Opened: ${path}`, 'text-emerald-400');
    } catch(e: any) {
        openError = e.message;
        pushTermLine(`!! [IDE] Open failed: ${e.message}`, 'text-rose-400');
    }
}

async function submitOpenInput(e: Event) {
    e.preventDefault();
    const p = openInput.trim();
    if (p) { await openFile(p); openInput = ''; }
}

async function createFile(path: string) {
    if (!path) return;
    try {
        const r = await fetch('/api/fs/write', {
            method: 'POST',
            headers: { 'Content-Type': 'application/json' },
            body: JSON.stringify({ path, content: `// ${path}\n// Created by NEXUS IDE — ${new Date().toISOString()}\n\n` })
        });
        if (r.ok) {
            pushTermLine(`>> [IDE] Created: ${path}`, 'text-emerald-400');
            fileTreeTrigger.value++;
            await openFile(path);
        } else {
            pushTermLine(`!! [IDE] Create failed: HTTP ${r.status}`, 'text-rose-400');
        }
    } catch(e: any) {
        pushTermLine(`!! [IDE] ${e.message}`, 'text-rose-400');
    }
}

let isSaving     = $state(false);
let saveMsg      = $state('');
let autoSave     = $state(false);
let autoSaveTimer: ReturnType<typeof setTimeout> | undefined;

async function saveFile() {
    const path = ide.activeTab;
    if (!path) return;
    const tab = ide.openTabs.find((t: any) => t.path === path);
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
    } catch(e: any) {
        saveMsg = `!! ${e.message}`;
    } finally {
        isSaving = false;
        setTimeout(() => saveMsg = '', 2500);
    }
}

$effect(() => {
    const path = ide.activeTab;
    if (!autoSave || !path) return;
    const tab = ide.openTabs.find((t: any) => t.path === path);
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
            body: JSON.stringify({ directive, model: cortexState.activeModel })
        });
        if (r.ok) pushTermLine('>> Task queued — watch terminal below.', 'text-emerald-400');
        else       pushTermLine(`!! HTTP ${r.status}`, 'text-rose-400');
    } catch(e: any) {
        pushTermLine(`!! ${e.message}`, 'text-rose-400');
    }
}

let snapshots    = $state<any[]>([]);
let snapsLoading = $state(false);
let snapMsg      = $state('');

async function loadSnaps() {
    snapsLoading = true;
    snapMsg = '';
    try {
        const r = await fetch('/api/lazarus/snapshots');
        if (r.ok) snapshots = [...(await r.json())].reverse();
        else snapshots = [];
    } catch { snapshots = []; }
    finally { snapsLoading = false; }
}

async function restoreSnap(hash: string) {
    snapMsg = `Queuing restore for ${hash.slice(0,8)}...`;
    try {
        await fetch('/api/task', {
            method: 'POST',
            headers: { 'Content-Type': 'application/json' },
            body: JSON.stringify({ directive: `restore snapshot ${hash}` })
        });
        snapMsg = `✓ Restore queued for ${hash.slice(0,8)} — check terminal.`;
    } catch(e: any) {
        snapMsg = `!! ${e.message}`;
    }
    setTimeout(() => snapMsg = '', 5000);
}

$effect(() => { if (activeNav === 'HISTORY') loadSnaps(); });

onMount(() => {
    pushTermLine('>> [ATHENA] AthenaFusionX Runtime Active — NODE 22 SUBSTRATE', 'text-cyan-400');
    pushTermLine('>> [ATHENA] All systems nominal. WebSocket connecting to /ws/telemetry...', 'text-gray-400');
});
</script>

<svelte:window onkeydown={handleGlobalKey} />
<CommandPalette />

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
            {#if activeNav === 'ATHENA_OS'}
                <div class="panel-scroll nexus-os-panel">
                    <div class="os-hero">
                        <div class="os-hero-glyph">◈</div>
                        <div class="os-hero-text">
                            <div class="os-hero-title">ATHENAFUSIONX</div>
                            <div class="os-hero-sub">AUTONOMOUS MULTI-CRATE CORTEX // UNIFIED MODEL SUBSTRATE</div>
                        </div>
                    </div>

                    <div class="os-grid">
                        <div class="os-card os-card--main">
                            <div class="os-card-hdr">ATHENA_SUBSYSTEM_ARCHITECTURE</div>
                            <div class="os-node-grid">
                                {#each [
                                    ['RUNTIME_CORE',     '#22d3ee'],
                                    ['EPISTEMIC_ENGINE', '#34d399'],
                                    ['OUTCOME_VERIFIER', '#a78bfa'],
                                    ['CONFORMANCE_GATE', '#f87171'],
                                    ['ADAPTIVE_MISSION', '#fbbf24'],
                                    ['MUTATION_CRITIC',  '#a78bfa'],
                                    ['REPO_INTEL',       '#22d3ee'],
                                    ['LAZARUS_VAULT',    '#fb923c'],
                                    ['WASM_RUNTIME',     '#34d399'],
                                    ['TOKEN_LEDGER',     '#f87171'],
                                    ['IDE_BACKEND',      '#fb923c'],
                                    ['MEMORY_PALACE',    '#fbbf24'],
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
                                ['ACTIVE_MODEL',   cortexState.activeModel,  '#fbbf24'],
                                ['BACKEND',        'NODE 22 / EXPRESS',      '#fb923c'],
                                ['FRONTEND',       'SVELTE 5 / VITE',        '#f97316'],
                                ['MEMORY_STORE',   'IN-MEMORY PALACE',       '#22d3ee'],
                                ['MANIFEST',       'GOOGLE + NVIDIA MODELS', '#34d399'],
                                ['VERIFIER',       'CONFORMANCE_GATE',       '#34d399'],
                                ['VMO_SUBSTRATE',  'RING HANDLE TABLE',      '#a78bfa'],
                                ['WEBSOCKET',      '/ws/telemetry',          '#818cf8'],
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
                            { label:'OPEN IDE',      color:'#22d3ee', action:()=>activeNav='IDE'       },
                            { label:'MODEL MANIFEST',color:'#38bdf8', action:()=>activeNav='MODELS'    },
                            { label:'WORKSPACE',     color:'#34d399', action:()=>activeNav='WORKSPACE' },
                            { label:'VITALS',        color:'#fb923c', action:()=>activeNav='VITALS'    },
                        ] as btn}
                            <button class="os-quick-btn" style="--bc:{btn.color}" onclick={btn.action}>
                                {btn.label} ›
                            </button>
                        {/each}
                    </div>

                    <div class="vitals-box">
                        <div class="vitals-box-hdr">LIVE VMO TELEMETRY</div>
                        <div class="vitals-box-row">
                            <span>Connected: <strong>{socket.telemetry.connected ? '🟢 LIVE' : '🔴 OFFLINE'}</strong></span>
                            <span>Active VMOs: <strong>{socket.telemetry.active_vmos}</strong></span>
                            <span>Next Handle: <strong>{socket.telemetry.next_handle}</strong></span>
                            <span>Resonance: <strong>{socket.telemetry.resonance.toFixed(2)}</strong></span>
                        </div>
                    </div>

                    <div class="os-term-wrap">
                        <div class="panel-section-hdr" style="color:#22d3ee">SYSTEM_OUTPUT</div>
                        <Terminal />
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
                                    <span class="as-track"></span>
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
                                <div class="iw-title">ATHENAFUSIONX IDE</div>
                                <div class="iw-hints">
                                    <span>← Type a path in OPEN FILE to load any file</span>
                                    <span>← Click a file in the tree</span>
                                    <span>Ctrl+S · save &nbsp;│&nbsp; Ctrl+K · command palette</span>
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
                        <span class="ws-hero-sub">SUBSTRATE PIPELINE // ATHENAFUSIONX</span>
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
                                ['SUBSTRATE CHECK', 'inspect workspace files and report current system health'],
                                ['SNAPSHOT MAIN',   'take a lazarus snapshot of server.ts tagged manual'],
                                ['MEMORY AUDIT',    'list the 10 most recent memory strands'],
                                ['LAZARUS VAULT',   'list all lazarus vault snapshots and their hashes'],
                            ] as [l, d]}
                                <button class="ws-btn" onclick={() => runDirective(d)}>▶ {l}</button>
                            {/each}
                        </div>

                        <div class="ws-group" style="--gc:#a78bfa">
                            <div class="ws-group-title">NEURAL_OPS</div>
                            {#each [
                                ['SECURITY AUDIT', 'audit all workspace source files for security vulnerabilities and hardcoded secrets'],
                                ['SCAN MARKERS',   'search workspace files for TODO FIXME HACK and security markers'],
                                ['MODEL MANIFEST', 'summarize the AthenaFusionX unified model manifest capabilities'],
                                ['VITALS REPORT',  'analyze live CPU, RAM, and thermal substrate metrics'],
                            ] as [l, d]}
                                <button class="ws-btn" onclick={() => runDirective(d)}>▶ {l}</button>
                            {/each}
                        </div>

                        <div class="ws-group" style="--gc:#ef4444">
                            <div class="ws-group-title">HARDWARE_OVERRIDE</div>
                            <button class="ws-btn" onclick={() => socket.send("PULSE_VMO")}>▶ PULSE VMO (ALLOCATE RAM)</button>
                            <button class="ws-btn" onclick={() => socket.send("WAKE_GHOST")}>▶ WAKE GHOST (TRIGGER MOE)</button>
                            <button class="ws-btn" onclick={() => socket.send("RECLAIM_ALL")}>▶ RECLAIM ALL HANDLES</button>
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

            {:else if activeNav === 'MODELS'}
                <div class="fill-panel"><ModelManifest /></div>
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
                                Run WORKSPACE → SNAPSHOT MAIN to begin versioning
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
.main-col { flex: 1; display: flex; flex-direction: column; overflow: hidden; min-width: 0; background: #000; }
.fill-panel { flex: 1; overflow: hidden; display: flex; flex-direction: column; }
.panel-scroll { flex: 1; overflow-y: auto; padding: 18px; display: flex; flex-direction: column; gap: 14px; }

.sidebar-col { width: 224px; flex: none; display: flex; flex-direction: column; border-right: 1px solid rgba(0,255,255,.07); background: #020208; overflow: hidden; }
.open-box { flex: none; padding: 8px; border-bottom: 1px solid rgba(0,255,255,.06); background: #010106; }
.open-label { font-size: 7px; font-weight: 900; letter-spacing: .14em; color: rgba(0,255,255,.25); margin-bottom: 5px; }
.open-row { display: flex; gap: 4px; }
.open-inp { flex: 1; min-width: 0; background: #000; border: 1px solid rgba(0,255,255,.12); color: #22d3ee; font-size: 10px; padding: 4px 7px; outline: none; font-family: 'JetBrains Mono', monospace; }
.open-inp:focus { border-color: rgba(0,255,255,.4); }
.open-go { width: 28px; background: rgba(34,211,238,.1); border: 1px solid rgba(0,255,255,.2); color: #22d3ee; font-size: 12px; cursor: pointer; }
.open-err { font-size: 8px; color: #f87171; margin-top: 4px; }

/* NEXUS OS */
.os-hero { display: flex; align-items: center; gap: 14px; padding: 14px 16px; border: 1px solid rgba(0,255,255,.12); background: linear-gradient(90deg, rgba(0,255,255,.04), transparent); }
.os-hero-glyph { font-size: 28px; color: #00ffff; text-shadow: 0 0 16px rgba(0,255,255,.5); }
.os-hero-title { font-size: 14px; font-weight: 900; letter-spacing: .2em; color: #00ffff; }
.os-hero-sub { font-size: 9px; color: rgba(0,255,255,.4); letter-spacing: .12em; margin-top: 3px; }

.os-grid { display: grid; grid-template-columns: 1.4fr 1fr; gap: 12px; }
.os-card { border: 1px solid rgba(0,255,255,.08); background: #020209; padding: 12px; }
.os-card-hdr { font-size: 8px; font-weight: 900; letter-spacing: .16em; color: rgba(0,255,255,.35); margin-bottom: 10px; }
.os-node-grid { display: grid; grid-template-columns: repeat(3, 1fr); gap: 6px; }
.os-node { display: flex; align-items: center; gap: 6px; padding: 6px 8px; border: 1px solid rgba(255,255,255,.06); background: rgba(0,0,0,.4); }
.os-node-dot { width: 5px; height: 5px; border-radius: 50%; flex: none; }
.os-node-lbl { font-size: 8px; font-weight: 700; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.os-kv { display: flex; justify-content: space-between; align-items: center; padding: 4px 0; border-bottom: 1px solid rgba(255,255,255,.03); font-size: 9px; }
.os-k { color: rgba(255,255,255,.35); }
.os-v { font-weight: 900; }

.os-quick-row { display: grid; grid-template-columns: repeat(4, 1fr); gap: 8px; }
.os-quick-btn { padding: 9px 10px; background: rgba(0,0,0,.5); border: 1px solid color-mix(in srgb, var(--bc) 30%, transparent); color: var(--bc); font-size: 9px; font-weight: 900; letter-spacing: .1em; cursor: pointer; font-family: 'JetBrains Mono', monospace; transition: all .15s; text-align: left; }
.os-quick-btn:hover { background: color-mix(in srgb, var(--bc) 12%, transparent); }

.vitals-box { padding: 12px; border: 1px solid rgba(0,255,255,.2); background: rgba(0,0,0,.4); }
.vitals-box-hdr { color: #22d3ee; font-size: 10px; font-weight: 900; letter-spacing: 1px; margin-bottom: 6px; }
.vitals-box-row { display: grid; grid-template-columns: repeat(4, 1fr); gap: 8px; font-size: 10px; color: #94a3b8; }
.vitals-box-row strong { color: #e2e8f0; }

.os-term-wrap { flex: 1; min-height: 220px; border: 1px solid rgba(0,255,255,.08); display: flex; flex-direction: column; overflow: hidden; }
.panel-section-hdr { padding: 5px 10px; font-size: 8px; font-weight: 900; letter-spacing: .15em; background: #010106; border-bottom: 1px solid rgba(255,255,255,.05); }

/* IDE */
.ide-shell { flex: 1; display: flex; flex-direction: column; overflow: hidden; min-height: 0; }
.tab-bar { flex: none; height: 32px; display: flex; align-items: stretch; background: #020208; border-bottom: 1px solid rgba(0,255,255,.08); overflow-x: auto; }
.ide-tab { display: flex; align-items: center; gap: 6px; padding: 0 12px; background: transparent; border: none; border-right: 1px solid rgba(0,255,255,.06); color: rgba(255,255,255,.35); font-size: 10px; font-family: 'JetBrains Mono', monospace; cursor: pointer; }
.ide-tab.tab-active { background: #000; color: #22d3ee; border-top: 2px solid #22d3ee; }
.tab-dirty { color: #fb923c; font-size: 8px; }
.tab-close { color: rgba(255,255,255,.3); font-size: 13px; margin-left: 2px; }
.tab-close:hover { color: #f87171; }
.tab-empty-hint { display: flex; align-items: center; padding: 0 12px; font-size: 9px; color: rgba(255,255,255,.2); font-style: italic; }
.tab-controls { margin-left: auto; display: flex; align-items: center; gap: 8px; padding: 0 10px; }
.autosave-toggle { display: flex; align-items: center; gap: 4px; cursor: pointer; font-size: 8px; color: rgba(255,255,255,.4); }
.save-status { font-size: 9px; }
.save-ok { color: #34d399; }
.save-err { color: #f87171; }
.save-btn { background: rgba(34,211,238,.12); border: 1px solid rgba(0,255,255,.25); color: #22d3ee; font-size: 8px; font-weight: 900; padding: 3px 10px; cursor: pointer; font-family: 'JetBrains Mono', monospace; }
.editor-pane { flex: 1; min-height: 0; overflow: hidden; }
.ide-welcome { height: 100%; display: flex; flex-direction: column; align-items: center; justify-content: center; gap: 10px; color: rgba(0,255,255,.3); }
.iw-glyph { font-size: 36px; opacity: .4; }
.iw-title { font-size: 13px; font-weight: 900; letter-spacing: .2em; }
.iw-hints { display: flex; flex-direction: column; align-items: center; gap: 4px; font-size: 10px; color: rgba(255,255,255,.25); }
.ide-term-strip { height: 180px; flex: none; border-top: 1px solid rgba(0,255,255,.08); }

/* WORKSPACE */
.ws-hero { display: flex; justify-content: space-between; align-items: center; padding-bottom: 10px; border-bottom: 1px solid rgba(52,211,153,.15); }
.ws-hero-title { font-size: 12px; font-weight: 900; letter-spacing: .16em; color: #34d399; }
.ws-hero-sub { font-size: 9px; color: rgba(52,211,153,.4); }
.ws-grid { display: grid; grid-template-columns: repeat(3, 1fr); gap: 10px; }
.ws-group { border: 1px solid color-mix(in srgb, var(--gc) 20%, transparent); background: #020208; padding: 10px; display: flex; flex-direction: column; gap: 6px; }
.ws-group-title { font-size: 8px; font-weight: 900; letter-spacing: .14em; color: var(--gc); margin-bottom: 4px; }
.ws-btn { text-align: left; padding: 7px 8px; background: rgba(0,0,0,.5); border: 1px solid rgba(255,255,255,.08); color: #cbd5e1; font-size: 9px; cursor: pointer; font-family: 'JetBrains Mono', monospace; transition: all .12s; }
.ws-btn:hover { border-color: var(--gc); color: var(--gc); background: color-mix(in srgb, var(--gc) 8%, transparent); }
.ws-term { flex: 1; min-height: 200px; border: 1px solid rgba(52,211,153,.15); display: flex; flex-direction: column; overflow: hidden; }
.ws-term-log { font-family: 'JetBrains Mono', monospace; font-size: 10px; color: #a78bfa; padding: 10px; overflow-y: auto; flex: 1; background: #000; }

/* HISTORY */
.hist-hdr { display: flex; justify-content: space-between; align-items: center; padding-bottom: 10px; border-bottom: 1px solid rgba(129,140,248,.15); }
.hist-title { font-size: 12px; font-weight: 900; letter-spacing: .16em; color: #818cf8; }
.hist-sub { font-size: 8px; color: rgba(129,140,248,.4); margin-top: 2px; }
.hist-refresh { background: rgba(129,140,248,.1); border: 1px solid rgba(129,140,248,.25); color: #818cf8; font-size: 9px; font-weight: 900; padding: 5px 10px; cursor: pointer; font-family: 'JetBrains Mono', monospace; }
.snap-msg { font-size: 10px; color: #34d399; padding: 6px 10px; border: 1px solid rgba(52,211,153,.2); background: rgba(52,211,153,.05); }
.hist-loading, .hist-empty { padding: 40px; text-align: center; font-size: 10px; color: rgba(255,255,255,.3); }
.snap-list { display: flex; flex-direction: column; gap: 6px; }
.snap-row { display: flex; align-items: center; justify-content: space-between; gap: 10px; padding: 8px 10px; border: 1px solid rgba(129,140,248,.12); background: rgba(129,140,248,.03); }
.snap-path { font-size: 10px; color: #e2e8f0; font-weight: 700; }
.snap-meta { display: flex; gap: 10px; font-size: 8px; color: rgba(255,255,255,.3); margin-top: 3px; }
.snap-hash { color: #818cf8; }
.snap-actions { display: flex; gap: 6px; }
.snap-open, .snap-restore { padding: 4px 10px; font-size: 8px; font-weight: 900; cursor: pointer; font-family: 'JetBrains Mono', monospace; }
.snap-open { background: rgba(34,211,238,.1); border: 1px solid rgba(34,211,238,.25); color: #22d3ee; }
.snap-restore { background: rgba(129,140,248,.1); border: 1px solid rgba(129,140,248,.25); color: #818cf8; }
.panel-placeholder { flex: 1; display: flex; align-items: center; justify-content: center; color: rgba(255,255,255,.2); font-size: 12px; }
</style>
