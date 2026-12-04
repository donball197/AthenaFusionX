// ════════════════════════════════════════════════════════════════
//  NEXUS SINGULARITY — WebSocket Manager v6.1.0
// ════════════════════════════════════════════════════════════════

import { terminalState, wsState, systemVitals, vmoTelemetry } from './store.svelte.js';

export let WS = null;
let ghostTypingTimer = null;

export function pushTermLine(message, cls = 'text-gray-400') {
    if (!terminalState.logs) terminalState.logs = [];
    terminalState.logs.push({
        message,
        cls,
        timestamp: new Date().toLocaleTimeString('en-US', { hour12: false }),
    });
    if (terminalState.logs.length > 200) terminalState.logs.shift();
}

export function sendWSCommand(cmd) {
    if (WS && WS.readyState === WebSocket.OPEN) {
        WS.send(cmd);
    }
}

export async function connectWS() {
    if (typeof window === 'undefined') return null;
    if (WS && (WS.readyState === WebSocket.OPEN || WS.readyState === WebSocket.CONNECTING)) {
        return WS;
    }

    const protocol = window.location.protocol === 'https:' ? 'wss:' : 'ws:';
    WS = new WebSocket(`${protocol}//${window.location.host}/ws/telemetry`);

    WS.onopen = () => {
        wsState.ready = true;
        vmoTelemetry.connected = true;
        pushTermLine('>> [UPLINK] Neural connection established.', 'text-emerald-500');
    };

    WS.onclose = () => {
        wsState.ready = false;
        vmoTelemetry.connected = false;
        vmoTelemetry.status = 'DISCONNECTED';
        WS = null;
        pushTermLine('!! [OFFLINE] Neural link severed — reconnecting...', 'text-rose-500');
        setTimeout(connectWS, 3000);
    };

    WS.onerror = () => {
        wsState.ready = false;
    };

    WS.onmessage = (event) => {
        let data;
        try { data = JSON.parse(event.data); } catch { return; }

        if (data.status && typeof data.active_vmos !== 'undefined') {
            vmoTelemetry.connected   = true;
            vmoTelemetry.status      = data.status      ?? vmoTelemetry.status;
            vmoTelemetry.active_vmos = data.active_vmos ?? vmoTelemetry.active_vmos;
            vmoTelemetry.next_handle = data.next_handle ?? vmoTelemetry.next_handle;
            vmoTelemetry.resonance   = data.resonance   ?? vmoTelemetry.resonance;
            systemVitals.resonance   = data.resonance   ?? systemVitals.resonance;
            if (typeof data.cpu_load === 'number') systemVitals.cpu_load = data.cpu_load;
            if (typeof data.ram_gb === 'number') systemVitals.ram_gb = data.ram_gb;
            if (typeof data.total_ram_gb === 'number') systemVitals.total_ram_gb = data.total_ram_gb;
            if (typeof data.temperature === 'number') systemVitals.temperature = data.temperature;
            return;
        }

        switch (data.type) {
            case 'NEURAL_STREAM': {
                terminalState.isGhostTyping = true;
                clearTimeout(ghostTypingTimer);
                ghostTypingTimer = setTimeout(() => {
                    terminalState.isGhostTyping = false;
                }, 1500);

                const sector = data.payload?.sector ?? 'GHOST_CORTEX';
                const text   = data.payload?.text
                            ?? (typeof data.payload === 'string' ? data.payload : '');
                if (!terminalState.buffers[sector]) terminalState.buffers[sector] = '';
                terminalState.buffers[sector] += text;

                if (text) {
                    vmoTelemetry.logs = [...vmoTelemetry.logs.slice(-59), text];
                }
                break;
            }

            case 'telemetry':
                systemVitals.cpu_load    = data.payload?.cpu_load    ?? 0;
                systemVitals.ram_gb      = data.payload?.ram_gb      ?? 0;
                systemVitals.temperature = data.payload?.temperature ?? 0;
                systemVitals.resonance   = data.payload?.resonance   ?? 0;
                terminalState.isGhostTyping = false;
                clearTimeout(ghostTypingTimer);
                break;

            case 'LOG_EVENT':
                if (data.payload?.message === 'Mission Initiated.') {
                    terminalState.buffers.GHOST_CORTEX = '';
                }
                pushTermLine(
                    `[${data.payload?.level ?? 'INFO'}] ${data.payload?.message ?? ''}`,
                    'text-sky-400'
                );
                break;
        }
    };

    return WS;
}
