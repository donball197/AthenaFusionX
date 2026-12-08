const playTone = (freq, type, duration, volume) => {
    try {
        const AudioCtx = window.AudioContext || window.webkitAudioContext;
        if (!AudioCtx) return;
        const ctx = new AudioCtx();
        const osc = ctx.createOscillator();
        const gain = ctx.createGain();
        osc.type = type;
        osc.frequency.setValueAtTime(freq, ctx.currentTime);
        gain.gain.setValueAtTime(volume, ctx.currentTime);
        gain.gain.exponentialRampToValueAtTime(0.0001, ctx.currentTime + duration);
        osc.connect(gain);
        gain.connect(ctx.destination);
        osc.start();
        osc.stop(ctx.currentTime + duration);
    } catch {}
};

export default {
    click: () => playTone(800, 'sine', 0.1, 0.08),
    processing: () => playTone(440, 'square', 0.05, 0.04),
    success: () => {
        playTone(1000, 'sine', 0.2, 0.08);
        setTimeout(() => playTone(1200, 'sine', 0.3, 0.08), 100);
    },
    error: () => playTone(150, 'sawtooth', 0.5, 0.15),
};
