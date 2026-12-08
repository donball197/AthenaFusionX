import { vmoTelemetry } from '$lib/core/store.svelte.js';
import { sendWSCommand, pushTermLine } from '$lib/core/NexusWS.js';

export function createNexusSocket(_url = '/ws/telemetry') {
    const telemetry = {
        get connected()   { return vmoTelemetry.connected; },
        get status()      { return vmoTelemetry.status; },
        get active_vmos() { return vmoTelemetry.active_vmos; },
        get next_handle() { return vmoTelemetry.next_handle; },
        get resonance()   { return vmoTelemetry.resonance; },
        get live_logs()   { return vmoTelemetry.logs; },
    };

    return {
        telemetry,
        send(cmd) {
            pushTermLine(`>> [OVERRIDE] Sending command: ${cmd}`, 'text-amber-400');
            sendWSCommand(cmd);
        },
        destroy() {},
    };
}
