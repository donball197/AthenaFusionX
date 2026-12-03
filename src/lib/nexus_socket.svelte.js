import { vmoTelemetry, wsState } from './core/store.svelte.js';
import { WS, connectWS, pushTermLine } from './core/NexusWS.js';

export function createNexusSocket(_urlPath = '/ws/telemetry') {
  const telemetry = $state({
    get connected() {
      return vmoTelemetry.connected || wsState.ready;
    },
    get status() {
      return vmoTelemetry.status;
    },
    get active_vmos() {
      return vmoTelemetry.active_vmos;
    },
    get next_handle() {
      return vmoTelemetry.next_handle;
    },
    get resonance() {
      return vmoTelemetry.resonance;
    },
    get live_logs() {
      return vmoTelemetry.logs;
    },
  });

  function send(msg) {
    const activeWs = WS;
    if (activeWs && activeWs.readyState === WebSocket.OPEN) {
      activeWs.send(typeof msg === 'string' ? msg : JSON.stringify(msg));
      pushTermLine(`>> [OVERRIDE] Sent: ${msg}`, 'text-amber-400');
    } else {
      void connectWS();
      pushTermLine('!! [OVERRIDE] Socket reconnecting — retry command.', 'text-rose-400');
    }
  }

  function destroy() {
    // Shared WS connection lifecycle is managed in root App.svelte
  }

  return { telemetry, send, destroy };
}
