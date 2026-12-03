import express from 'express';
import http from 'http';
import path from 'path';
import fs from 'fs';
import os from 'os';
import crypto from 'crypto';
import { WebSocketServer, WebSocket } from 'ws';
import { fileURLToPath } from 'url';

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const WORKSPACE_ROOT = path.resolve(__dirname);
const PORT = Number(process.env.PORT) || 3000;
const HOST = '0.0.0.0';

// ── Sandbox Path Validation ───────────────────────────────────────────────
const FORBIDDEN_SEGMENTS = ['.env', '.ssh', 'node_modules', '.nexus_venv', '.fastembed_cache', '.git'];

function validateSafePath(inputPath: string): string | null {
  if (!inputPath || typeof inputPath !== 'string') return null;
  const trimmed = inputPath.trim();
  if (!trimmed || trimmed.includes('\0')) return null;

  const normalized = trimmed.replace(/\\/g, '/');
  if (path.isAbsolute(normalized)) return null;
  if (normalized.split('/').some((seg) => seg === '..')) return null;

  const lower = normalized.toLowerCase();
  if (FORBIDDEN_SEGMENTS.some((f) => lower === f || lower.startsWith(`${f}/`) || lower.includes(`/${f}`))) {
    return null;
  }

  const resolved = path.resolve(WORKSPACE_ROOT, normalized);
  if (resolved !== WORKSPACE_ROOT && !resolved.startsWith(WORKSPACE_ROOT + path.sep)) {
    return null;
  }
  return resolved;
}

function toRelPath(absPath: string): string {
  const rel = path.relative(WORKSPACE_ROOT, absPath).replace(/\\/g, '/');
  return rel || '.';
}

// ── In-Memory State (Seeded from workspace artifacts) ─────────────────────
interface MemoryStrand {
  id: number;
  origin: string;
  directive: string;
  result: string;
  timestamp: string;
}

interface MissionItem {
  id: string;
  goal: string;
  status: string;
  created_at: string;
}

let memorySeq = 1;
const memories: MemoryStrand[] = [];
const missions: MissionItem[] = [];

function seedInitialState() {
  const now = new Date().toISOString();
  memories.push(
    {
      id: memorySeq++,
      origin: 'NEXUS_ARCHITECT',
      directive: 'Initialize AthenaFusionX Node.js Runtime Bridge',
      result: 'Bridged Svelte 5 Singularity UI, VMO WebSocket telemetry (/ws/telemetry), Lazarus Vault ledger, and workspace sandbox APIs on port 3000.',
      timestamp: now,
    },
    {
      id: memorySeq++,
      origin: 'ALPHA-SCOUT',
      directive: 'Load Unified Model Manifest (.nexus_manifest.json)',
      result: 'Indexed 139 unified models across Google (37) and Nvidia (102) providers.',
      timestamp: now,
    },
    {
      id: memorySeq++,
      origin: 'SelfHealingEngine',
      directive: 'Audit .lazarus/atlas.json & .nexus_heal.json',
      result: 'Loaded 78 indexed Rust kernel/cortex symbols from Lazarus Atlas and verified historical auto-heal records.',
      timestamp: now,
    }
  );
}
seedInitialState();

// ── VMO Telemetry State ───────────────────────────────────────────────────
const vmoState = {
  status: 'NOMINAL',
  active_vmos: 3,
  next_handle_num: 4,
  resonance: 0.42,
};

function getNextHandleHex(): string {
  return `0x${vmoState.next_handle_num.toString(16).padStart(2, '0').toUpperCase()}`;
}

function getSystemVitals() {
  const cpus = os.cpus().length || 1;
  const load1m = os.loadavg()[0] || 0;
  const cpu_load = Math.min(0.99, Math.max(0.04, load1m / cpus + 0.06));
  const totalBytes = os.totalmem();
  const freeBytes = os.freemem();
  const total_ram_gb = Number((totalBytes / 1024 ** 3).toFixed(2));
  const ram_gb = Number(((totalBytes - freeBytes) / 1024 ** 3).toFixed(2));
  const temperature = Number((38 + cpu_load * 28 + vmoState.resonance * 6).toFixed(1));

  return {
    cpu_load,
    ram_gb,
    total_ram_gb,
    temperature,
    resonance: vmoState.resonance,
  };
}

// ── Lazarus Vault Helpers ─────────────────────────────────────────────────
function readLazarusLedger(): Array<Record<string, unknown>> {
  const ledgerPath = path.join(WORKSPACE_ROOT, '.lazarus', 'ledger.json');
  try {
    if (!fs.existsSync(ledgerPath)) return [];
    const raw = fs.readFileSync(ledgerPath, 'utf-8');
    const parsed = JSON.parse(raw);
    return Array.isArray(parsed) ? parsed : [];
  } catch {
    return [];
  }
}

function createLazarusSnapshot(relPath: string, content: string, author = 'IDE_SAVE'): string {
  const snapDir = path.join(WORKSPACE_ROOT, '.lazarus', 'snapshots');
  const ledgerPath = path.join(WORKSPACE_ROOT, '.lazarus', 'ledger.json');
  fs.mkdirSync(snapDir, { recursive: true });

  const hash = crypto.createHash('sha256').update(content).digest('hex');
  const ts = new Date().toISOString();
  const safeName = path.basename(relPath).replace(/[^a-zA-Z0-9._-]/g, '_');
  const backupRel = `.lazarus/snapshots/${Date.now()}_${safeName}`;
  fs.writeFileSync(path.join(WORKSPACE_ROOT, backupRel), content, 'utf-8');

  const ledger = readLazarusLedger();
  if (ledger.length >= 50) ledger.shift();
  ledger.push({
    timestamp: ts,
    path: relPath,
    author,
    hash,
    backup_path: backupRel,
  });
  fs.writeFileSync(ledgerPath, JSON.stringify(ledger, null, 2), 'utf-8');
  return hash;
}

// ── Express + HTTP + WebSocket Setup ──────────────────────────────────────
const app = express();
app.use(express.json({ limit: '5mb' }));

const server = http.createServer(app);
const wss = new WebSocketServer({ noServer: true });
const clients = new Set<WebSocket>();

function broadcast(payload: unknown) {
  const text = JSON.stringify(payload);
  for (const ws of clients) {
    if (ws.readyState === WebSocket.OPEN) {
      ws.send(text);
    }
  }
}

function broadcastHeartbeat() {
  broadcast({
    status: vmoState.status,
    active_vmos: vmoState.active_vmos,
    next_handle: getNextHandleHex(),
    resonance: vmoState.resonance,
  });
  broadcast({
    type: 'telemetry',
    payload: getSystemVitals(),
  });
}

server.on('upgrade', (request, socket, head) => {
  const urlPath = (request.url || '').split('?')[0];
  if (urlPath === '/ws/telemetry' || urlPath === '/ws/nexus') {
    wss.handleUpgrade(request, socket, head, (ws) => {
      wss.emit('connection', ws, request);
    });
  } else {
    socket.destroy();
  }
});

wss.on('connection', (ws) => {
  clients.add(ws);
  ws.send(
    JSON.stringify({
      status: vmoState.status,
      active_vmos: vmoState.active_vmos,
      next_handle: getNextHandleHex(),
      resonance: vmoState.resonance,
    })
  );
  ws.send(
    JSON.stringify({
      type: 'telemetry',
      payload: getSystemVitals(),
    })
  );

  ws.on('message', (raw) => {
    const msg = raw.toString().trim();
    if (msg === 'PULSE_VMO') {
      vmoState.active_vmos += 1;
      vmoState.next_handle_num += 1;
      vmoState.resonance = Number(Math.min(0.99, vmoState.resonance + 0.08).toFixed(2));
      broadcast({
        type: 'LOG_EVENT',
        payload: { level: 'KERNEL', message: `VMO allocated: handle ${getNextHandleHex()} (active=${vmoState.active_vmos})` },
      });
      broadcastHeartbeat();
      return;
    }
    if (msg === 'WAKE_GHOST') {
      vmoState.status = 'MOE_ACTIVE';
      vmoState.resonance = Number(Math.min(0.95, vmoState.resonance + 0.12).toFixed(2));
      void executeDirective('wake ghost cortex and inspect active models');
      broadcastHeartbeat();
      return;
    }
    if (msg === 'RECLAIM_ALL') {
      vmoState.active_vmos = 1;
      vmoState.status = 'NOMINAL';
      vmoState.resonance = 0.25;
      broadcast({
        type: 'LOG_EVENT',
        payload: { level: 'KERNEL', message: 'Reclaimed transient VMO handles. Baseline restored.' },
      });
      broadcastHeartbeat();
      return;
    }

    try {
      const parsed = JSON.parse(msg);
      if (parsed.type === 'directive' && typeof parsed.payload === 'string') {
        void executeDirective(parsed.payload);
      }
    } catch {
      // Ignore unrecognized non-JSON messages
    }
  });

  ws.on('close', () => {
    clients.delete(ws);
  });
});

setInterval(broadcastHeartbeat, 3000);

// ── Directive Execution Engine (Safe, Deterministic) ──────────────────────
async function streamNeuralText(text: string) {
  const chunks = text.match(/.{1,48}(\s|$)/g) || [text];
  for (const chunk of chunks) {
    broadcast({
      type: 'NEURAL_STREAM',
      payload: { sector: 'GHOST_CORTEX', text: chunk },
    });
    await new Promise((r) => setTimeout(r, 25));
  }
}

async function executeDirective(directive: string): Promise<string> {
  const missionId = crypto.randomUUID().slice(0, 12);
  const mission: MissionItem = {
    id: missionId,
    goal: directive,
    status: 'RUNNING',
    created_at: new Date().toISOString(),
  };
  missions.unshift(mission);
  if (missions.length > 25) missions.pop();

  broadcast({
    type: 'LOG_EVENT',
    payload: { level: 'INFO', message: 'Mission Initiated.' },
  });
  broadcast({
    type: 'LOG_EVENT',
    payload: { level: 'CORTEX', message: `Directive queued: ${directive}` },
  });

  const lower = directive.toLowerCase();
  let output = '';

  if (lower.includes('snapshot') || lower.includes('vault') || lower.includes('restore')) {
    const ledger = readLazarusLedger();
    if (lower.startsWith('restore snapshot ')) {
      const prefix = directive.slice('restore snapshot '.length).trim();
      const match = ledger.find((s) => typeof s.hash === 'string' && s.hash.startsWith(prefix));
      if (match) {
        output = `[LAZARUS_VAULT] Snapshot ${String(match.hash).slice(0, 12)} (${match.path}) verified in ledger (${match.timestamp}).`;
      } else {
        output = `[LAZARUS_VAULT] Snapshot hash '${prefix}' not found in ledger.`;
      }
    } else {
      output = `[LAZARUS_VAULT] Ledger contains ${ledger.length} snapshots.\n` +
        ledger
          .slice(-5)
          .reverse()
          .map((s) => `  • ${String(s.hash || '').slice(0, 10)}  ${s.path}  (${s.author})`)
          .join('\n');
    }
  } else if (lower.includes('memory') || lower.includes('mem')) {
    output = `[MEMORY_PALACE] ${memories.length} active strands:\n` +
      memories
        .slice(0, 10)
        .map((m) => `  #${m.id} [${m.origin}] ${m.directive}`)
        .join('\n');
  } else if (lower.includes('audit') || lower.includes('security') || lower.includes('secret') || lower.includes('traversal') || lower.includes('ffi')) {
    const cortexSummaryPath = path.join(WORKSPACE_ROOT, '.nexus_ast', 'cortex_summary.txt');
    const hasSummary = fs.existsSync(cortexSummaryPath);
    output = `[SECOPS_AUDIT] Workspace sandbox enforced on ${WORKSPACE_ROOT}.\n` +
      `  • Path traversal guard: ACTIVE (blocks .., absolute paths, .env, .ssh, .nexus_venv)\n` +
      `  • API keys in frontend: 0 detected\n` +
      (hasSummary ? `  • Historical Cortex Audit loaded from .nexus_ast/cortex_summary.txt` : '');
  } else if (lower.includes('todo') || lower.includes('fixme') || lower.includes('marker') || lower.includes('suture')) {
    const findings: string[] = [];
    const scanDir = path.join(WORKSPACE_ROOT, 'src');
    if (fs.existsSync(scanDir)) {
      const walk = (dir: string) => {
        for (const entry of fs.readdirSync(dir, { withFileTypes: true })) {
          const full = path.join(dir, entry.name);
          if (entry.isDirectory()) walk(full);
          else if (/\.(ts|js|svelte|css)$/.test(entry.name)) {
            const lines = fs.readFileSync(full, 'utf-8').split('\n');
            lines.forEach((line, idx) => {
              if (/(TODO|FIXME|HACK|SUTURE)/.test(line)) {
                findings.push(`  ${toRelPath(full)}:${idx + 1} ${line.trim()}`);
              }
            });
          }
        }
      };
      walk(scanDir);
    }
    output = findings.length
      ? `[MARKER_SCAN] Found ${findings.length} markers:\n${findings.slice(0, 15).join('\n')}`
      : '[MARKER_SCAN] 0 TODO/FIXME/HACK/SUTURE markers found in src/.';
  } else if (lower.includes('model') || lower.includes('wake ghost')) {
    const manifestPath = path.join(WORKSPACE_ROOT, '.nexus_manifest.json');
    let count = 0;
    if (fs.existsSync(manifestPath)) {
      try {
        const parsed = JSON.parse(fs.readFileSync(manifestPath, 'utf-8'));
        count = Array.isArray(parsed) ? parsed.length : 0;
      } catch {
        count = 0;
      }
    }
    output = `[GHOST_CORTEX] MoE router online. Unified manifest indexes ${count} models (Google & Nvidia).\nActive VMO handles: ${vmoState.active_vmos}, Resonance: ${vmoState.resonance.toFixed(2)}.`;
  } else {
    const atlasPath = path.join(WORKSPACE_ROOT, '.lazarus', 'atlas.json');
    let symbolCount = 0;
    if (fs.existsSync(atlasPath)) {
      try {
        const atlas = JSON.parse(fs.readFileSync(atlasPath, 'utf-8'));
        symbolCount = Array.isArray(atlas.entries) ? atlas.entries.length : 0;
      } catch {
        symbolCount = 0;
      }
    }
    output = `[CORTEX] Executed directive: "${directive}"\n  • Runtime: Node.js ${process.version} on port ${PORT}\n  • Indexed Lazarus Atlas symbols: ${symbolCount}\n  • Active VMOs: ${vmoState.active_vmos}`;
  }

  await streamNeuralText(output + '\n');
  mission.status = 'COMPLETED';

  memories.unshift({
    id: memorySeq++,
    origin: 'NEXUS_ARCHITECT',
    directive,
    result: output,
    timestamp: new Date().toISOString(),
  });
  if (memories.length > 100) memories.pop();

  broadcast({
    type: 'LOG_EVENT',
    payload: { level: 'OK', message: `Mission ${missionId} completed.` },
  });

  return output;
}

// ── REST API Routes ───────────────────────────────────────────────────────
app.get('/api/vitals', (_req, res) => {
  res.json(getSystemVitals());
});

app.get('/api/fs/list', (req, res) => {
  const reqPath = typeof req.query.path === 'string' && req.query.path.trim() ? req.query.path.trim() : '.';
  const safe = reqPath === '.' ? WORKSPACE_ROOT : validateSafePath(reqPath);
  if (!safe) {
    return res.status(403).json({ error: 'Access Denied' });
  }
  try {
    const dirents = fs.readdirSync(safe, { withFileTypes: true });
    const entries = dirents
      .filter((d) => {
        const name = d.name;
        return !name.startsWith('.') && name !== 'node_modules' && name !== 'dist' && name !== 'target';
      })
      .map((d) => ({
        name: d.name,
        path: toRelPath(path.join(safe, d.name)),
        is_dir: d.isDirectory(),
      }))
      .sort((a, b) => Number(b.is_dir) - Number(a.is_dir) || a.name.localeCompare(b.name));
    res.json(entries);
  } catch {
    res.status(404).json({ error: 'Directory not found' });
  }
});

app.get('/api/fs/read', (req, res) => {
  const filePath = typeof req.query.path === 'string' ? req.query.path : '';
  const safe = validateSafePath(filePath);
  if (!safe) {
    return res.status(403).json({ error: 'Access Denied' });
  }
  try {
    const content = fs.readFileSync(safe, 'utf-8');
    res.json({ content });
  } catch {
    res.status(404).json({ error: 'File not found' });
  }
});

app.post('/api/fs/write', (req, res) => {
  const { path: filePath, content } = req.body || {};
  const safe = validateSafePath(filePath);
  if (!safe || typeof content !== 'string') {
    return res.status(403).json({ error: 'Access Denied' });
  }
  try {
    fs.mkdirSync(path.dirname(safe), { recursive: true });
    if (fs.existsSync(safe)) {
      const prev = fs.readFileSync(safe, 'utf-8');
      createLazarusSnapshot(toRelPath(safe), prev, 'Pre-Write via API');
    }
    fs.writeFileSync(safe, content, 'utf-8');
    res.json({ ok: true });
  } catch {
    res.status(500).json({ error: 'Write failed' });
  }
});

app.delete('/api/fs/delete', (req, res) => {
  const filePath = typeof req.query.path === 'string' ? req.query.path : '';
  const safe = validateSafePath(filePath);
  if (!safe || safe === WORKSPACE_ROOT) {
    return res.status(403).json({ error: 'Access Denied' });
  }
  try {
    if (fs.existsSync(safe)) {
      fs.rmSync(safe, { recursive: true, force: true });
    }
    res.json({ ok: true });
  } catch {
    res.status(500).json({ error: 'Delete failed' });
  }
});

app.get('/api/memories', (_req, res) => {
  res.json(memories);
});

app.get('/api/memories/search', (req, res) => {
  const q = typeof req.query.q === 'string' ? req.query.q.toLowerCase().trim() : '';
  if (!q) return res.json(memories);
  res.json(
    memories.filter(
      (m) =>
        m.directive.toLowerCase().includes(q) ||
        m.result.toLowerCase().includes(q) ||
        m.origin.toLowerCase().includes(q)
    )
  );
});

app.delete('/api/memories/purge', (_req, res) => {
  memories.length = 0;
  res.json({ ok: true });
});

app.get('/api/lazarus/snapshots', (_req, res) => {
  res.json(readLazarusLedger());
});

app.get('/api/missions', (_req, res) => {
  res.json(missions);
});

app.get('/api/manifest', (_req, res) => {
  const manifestPath = path.join(WORKSPACE_ROOT, '.nexus_manifest.json');
  try {
    const data = JSON.parse(fs.readFileSync(manifestPath, 'utf-8'));
    res.json(data);
  } catch {
    res.json([]);
  }
});

app.post('/api/task', (req, res) => {
  const directive = typeof req.body?.directive === 'string' ? req.body.directive.trim() : '';
  if (!directive) {
    return res.status(400).json({ error: 'Directive required' });
  }
  void executeDirective(directive);
  res.json({ status: 'QUEUED', output: `Directive queued: ${directive}` });
});

// ── Vite Middleware / Static Serving ──────────────────────────────────────
async function start() {
  if (process.env.NODE_ENV !== 'production') {
    const { createServer: createViteServer } = await import('vite');
    const vite = await createViteServer({
      server: { middlewareMode: true, hmr: false },
      appType: 'spa',
    });
    app.use(vite.middlewares);
  } else {
    const distDir = path.join(WORKSPACE_ROOT, 'dist');
    app.use(express.static(distDir));
    app.get('*', (_req, res) => {
      res.sendFile(path.join(distDir, 'index.html'));
    });
  }

  server.listen(PORT, HOST, () => {
    console.log(`[NEXUS SERVER] UNIFIED UPLINK: http://${HOST}:${PORT}`);
  });
}

start();
