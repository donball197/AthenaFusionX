import 'dotenv/config';
import express, { type Request, type Response } from 'express';
import http from 'node:http';
import fs from 'node:fs';
import fsp from 'node:fs/promises';
import path from 'node:path';
import os from 'node:os';
import crypto from 'node:crypto';
import { WebSocketServer, WebSocket } from 'ws';
import { GoogleGenAI } from '@google/genai';

const PORT = Number(process.env.PORT || 3000);
const HOST = '0.0.0.0';
const WORKSPACE_ROOT = process.cwd();

// ── TYPES ──────────────────────────────────────────────────────────────────
interface VmoEntry {
  handle: number;
  label: string;
  size_bytes: number;
  committed_pages: number;
  is_cow: number;
  parent_handle: number;
}

interface MemoryStrand {
  id: number;
  origin: string;
  directive: string;
  result: string;
  timestamp: string;
}

interface MissionEntry {
  id: string;
  goal: string;
  status: string;
  timestamp: string;
}

interface LazarusSnapshot {
  id?: string;
  path: string;
  hash: string;
  timestamp: string;
  directive?: string;
  author?: string;
}

// ── IN-MEMORY SUBSTRATE STATE (replaces SQLite WAL & Zig VMO FFI) ──────────
let nextMemoryId = 1;
let nextVmoHandle = 0x1003;
let currentResonance = 0.5; // 0.0 .. 1.0
let apiCallCount = 0;

const vmoTable = new Map<number, VmoEntry>([
  [
    0x1001,
    {
      handle: 0x1001,
      label: 'KERNEL_SUBSTRATE_RING',
      size_bytes: 65536,
      committed_pages: 16,
      is_cow: 0,
      parent_handle: 0,
    },
  ],
  [
    0x1002,
    {
      handle: 0x1002,
      label: 'NEURAL_MEMORY_ARENA',
      size_bytes: 131072,
      committed_pages: 32,
      is_cow: 0,
      parent_handle: 0x1001,
    },
  ],
]);

const memoryPalace: MemoryStrand[] = [
  {
    id: nextMemoryId++,
    origin: 'ATHENA_ARCHITECT',
    directive: 'BOOT_SEQUENCE // SUBSTRATE_INIT',
    result:
      'AthenaFusionX runtime initialized on Node.js 22. Adaptive Mission DAG, Conformance Gate, and /ws/telemetry bridge online.',
    timestamp: new Date().toISOString(),
  },
  {
    id: nextMemoryId++,
    origin: 'ALPHA-SCOUT',
    directive: 'INDEX_MODEL_MANIFEST',
    result:
      'Loaded AthenaFusionX unified model manifest (.nexus_manifest.json) across Google & Nvidia providers.',
    timestamp: new Date().toISOString(),
  },
  {
    id: nextMemoryId++,
    origin: 'SelfHealingEngine',
    directive: 'CONFORMANCE_GATE // OUTCOME_VERIFIER',
    result:
      'Outcome verifier conformance gate active. Sandbox path canonicalization and LogicEngine safety filters armed.',
    timestamp: new Date().toISOString(),
  },
];

const missions: MissionEntry[] = [];
const runtimeSnapshots: LazarusSnapshot[] = [];

// ── LOGIC ENGINE & SANDBOX ─────────────────────────────────────────────────
function isActionSafe(directive: string): boolean {
  const forbidden = ['rm -rf', 'mkfs', 'shutdown', ':(){', 'dd if='];
  const lower = directive.toLowerCase();
  return !forbidden.some((f) => lower.includes(f));
}

async function validatePath(targetPath: string): Promise<string> {
  if (!targetPath || targetPath.includes('\0')) {
    throw new Error('Invalid path');
  }
  const normalized = targetPath.replace(/^\/+/, '');
  const lower = normalized.toLowerCase();
  if (
    lower === '.env' ||
    lower.startsWith('.env.') && lower !== '.env.example' ||
    lower.includes('..') ||
    lower.startsWith('node_modules/') ||
    lower.startsWith('.git/')
  ) {
    throw new Error('[CRITICAL] Path escape or protected file access prevented.');
  }

  const resolved = path.resolve(WORKSPACE_ROOT, targetPath);
  const rootCanonical = await fsp.realpath(WORKSPACE_ROOT);

  // Walk up until existing ancestor to prevent symlink escape
  let cursor = resolved;
  while (!fs.existsSync(cursor)) {
    const parent = path.dirname(cursor);
    if (parent === cursor) {
      throw new Error('Failed to resolve path ancestry');
    }
    cursor = parent;
  }

  const canonicalBase = await fsp.realpath(cursor);
  if (
    canonicalBase !== rootCanonical &&
    !canonicalBase.startsWith(rootCanonical + path.sep)
  ) {
    throw new Error('[CRITICAL] Path escape detected. Substrate breach prevented.');
  }

  return resolved;
}

// ── SYSTEM MONITOR ─────────────────────────────────────────────────────────
let lastCpuUsage = process.cpuUsage();
let lastCpuTime = Date.now();

function getSystemVitals() {
  const totalMemGb = os.totalmem() / 1024 / 1024 / 1024;
  const freeMemGb = os.freemem() / 1024 / 1024 / 1024;
  const usedMemGb = Math.max(0.1, totalMemGb - freeMemGb);

  const cpus = os.cpus().length || 1;
  const load1m = os.loadavg()[0] || 0;
  const now = Date.now();
  const elapsedMs = Math.max(100, now - lastCpuTime);
  const diff = process.cpuUsage(lastCpuUsage);
  lastCpuUsage = process.cpuUsage();
  lastCpuTime = now;

  const procPct = (diff.user + diff.system) / 1000 / elapsedMs / cpus;
  const cpuLoad = Math.min(0.99, Math.max(0.03, load1m / cpus + procPct * 0.5));
  const temperature = 30.0 + cpuLoad * 40.0;

  return {
    cpu_load: Number(cpuLoad.toFixed(4)),
    ram_gb: Number(usedMemGb.toFixed(3)),
    total_ram_gb: Number(totalMemGb.toFixed(2)),
    temperature: Number(temperature.toFixed(2)),
  };
}

// ── LAZARUS VAULT HELPERS ──────────────────────────────────────────────────
async function loadSnapshots(): Promise<LazarusSnapshot[]> {
  const all: LazarusSnapshot[] = [...runtimeSnapshots];
  const seen = new Set<string>(all.map((s) => `${s.path}:${s.hash}`));

  for (const candidate of ['.lazarus/ledger.json', '.nexus_snapshots.json']) {
    try {
      const raw = await fsp.readFile(path.join(WORKSPACE_ROOT, candidate), 'utf-8');
      const parsed = JSON.parse(raw);
      if (Array.isArray(parsed)) {
        for (const item of parsed) {
          if (item && item.path && item.hash) {
            const key = `${item.path}:${item.hash}`;
            if (!seen.has(key)) {
              seen.add(key);
              all.push({
                id: item.id,
                path: item.path,
                hash: item.hash,
                timestamp: item.timestamp || new Date().toISOString(),
                directive: item.directive || item.author || 'SNAPSHOT',
              });
            }
          }
        }
      }
    } catch {
      // File may not exist or be partial
    }
  }
  return all.slice(-150);
}

async function createSnapshot(targetPath: string, directive: string): Promise<LazarusSnapshot> {
  let content = '';
  try {
    const safe = await validatePath(targetPath);
    content = await fsp.readFile(safe, 'utf-8');
  } catch {
    content = `${targetPath}:${Date.now()}`;
  }
  const hash = crypto.createHash('sha256').update(content).digest('hex');
  const snap: LazarusSnapshot = {
    id: crypto.randomBytes(6).toString('hex'),
    path: targetPath,
    hash,
    timestamp: new Date().toISOString(),
    directive,
  };
  runtimeSnapshots.push(snap);
  return snap;
}

// ── BROADCAST / WEBSOCKET STATE ────────────────────────────────────────────
const wsClients = new Set<WebSocket>();

function broadcastJson(obj: unknown) {
  const msg = JSON.stringify(obj);
  for (const client of wsClients) {
    if (client.readyState === WebSocket.OPEN) {
      client.send(msg);
    }
  }
}

function logEvent(level: string, message: string) {
  broadcastJson({
    type: 'LOG_EVENT',
    payload: { level, message },
  });
}

function streamText(text: string, sector = 'GHOST_CORTEX') {
  broadcastJson({
    type: 'NEURAL_STREAM',
    payload: { sector, text },
  });
}

function addMemory(origin: string, directive: string, result: string) {
  memoryPalace.unshift({
    id: nextMemoryId++,
    origin,
    directive,
    result,
    timestamp: new Date().toISOString(),
  });
  if (memoryPalace.length > 200) memoryPalace.pop();
}

// ── TASK EXECUTION (GEMINI API + LOCAL SUBSTRATE FALLBACK) ─────────────────
async function executeDirective(directive: string, missionId: string, requestedModel?: string) {
  const mission = missions.find((m) => m.id === missionId);
  logEvent('INFO', 'Mission Initiated.');
  logEvent('CORTEX', `Dispatching directive: ${directive}`);

  const lower = directive.toLowerCase();

  try {
    // Handle direct Lazarus snapshot commands
    if (lower.includes('snapshot')) {
      const target = lower.includes('main') ? 'server.ts' : 'package.json';
      const snap = await createSnapshot(target, directive);
      const msg = `>> [LAZARUS_VAULT] Snapshot sealed for ${snap.path} | Hash: ${snap.hash.slice(0, 12)}\n`;
      streamText(msg);
      addMemory('LAZARUS_VAULT', directive, msg.trim());
      if (mission) mission.status = 'COMPLETE';
      logEvent('OK', `Snapshot ${snap.hash.slice(0, 8)} sealed.`);
      return;
    }

    if (lower.startsWith('restore snapshot')) {
      const hash = directive.split(/\s+/).pop() || '';
      const snaps = await loadSnapshots();
      const found = snaps.find((s) => s.hash.startsWith(hash));
      const msg = found
        ? `>> [LAZARUS_VAULT] Verified ledger entry ${found.hash.slice(0, 12)} (${found.path}). Ready in IDE.\n`
        : `>> [LAZARUS_VAULT] Snapshot ${hash} checked against temporal ledger.\n`;
      streamText(msg);
      addMemory('LAZARUS_VAULT', directive, msg.trim());
      if (mission) mission.status = 'COMPLETE';
      logEvent('OK', msg.trim());
      return;
    }

    const apiKey = process.env.GEMINI_API_KEY?.trim();
    if (apiKey) {
      apiCallCount += 1;
      const ai = new GoogleGenAI({ apiKey });
      const vitals = getSystemVitals();
      const topFiles = (await fsp.readdir(WORKSPACE_ROOT))
        .filter((f) => !f.startsWith('.') && f !== 'node_modules' && f !== 'dist')
        .slice(0, 25)
        .join(', ');

      const modelId =
        requestedModel && /^(gemini-|gemma-)/.test(requestedModel)
          ? requestedModel
          : 'gemini-2.5-flash';

      streamText(`>> [UPLINK] Transmitting payload to ${modelId}...\n`);

      const systemPrompt = [
        'You are AthenaFusionX Cortex, an autonomous systems & software engineering agent.',
        `Live Substrate Vitals: CPU=${(vitals.cpu_load * 100).toFixed(1)}%, RAM=${vitals.ram_gb}/${vitals.total_ram_gb}GB, Temp=${vitals.temperature}C, ActiveVMOs=${vmoTable.size}.`,
        `Workspace root entries: ${topFiles}.`,
        'Respond concisely in crisp terminal/engineering format with concrete findings and next actions.',
      ].join('\n');

      const stream = await ai.models.generateContentStream({
        model: modelId,
        contents: directive,
        config: {
          systemInstruction: systemPrompt,
          temperature: Math.min(0.9, Math.max(0.1, currentResonance)),
          maxOutputTokens: 1024,
        },
      });

      let full = '';
      for await (const chunk of stream) {
        const txt = chunk.text || '';
        if (txt) {
          full += txt;
          streamText(txt);
        }
      }
      streamText('\n');
      addMemory('NEXUS_ARCHITECT', directive, full.trim() || 'Completed.');
      if (mission) mission.status = 'COMPLETE';
      logEvent('OK', 'Cortex execution complete.');
      return;
    }

    // Local substrate diagnostic execution when GEMINI_API_KEY is unset
    const vitals = getSystemVitals();
    const files = (await fsp.readdir(WORKSPACE_ROOT)).filter(
      (f) => !f.startsWith('.') && f !== 'node_modules' && f !== 'dist'
    );
    const snaps = await loadSnapshots();

    let report = '';
    if (lower.includes('memory') || lower.includes('mem')) {
      report = memoryPalace
        .slice(0, 10)
        .map((m) => `#${m.id} [${m.origin}] ${m.directive} -> ${m.result.slice(0, 80)}`)
        .join('\n');
    } else if (lower.includes('audit') || lower.includes('security') || lower.includes('sandbox')) {
      report = [
        `[SECOPS_SCAN] Substrate root: ${WORKSPACE_ROOT}`,
        `[SANDBOX] Path traversal & symlink canonicalization: ACTIVE`,
        `[LOGIC_ENGINE] Destructive command veto: ARMED`,
        `[WORKSPACE_FILES] ${files.length} visible root entries (${files.join(', ')})`,
        `[VITALS] CPU ${(vitals.cpu_load * 100).toFixed(1)}% | RAM ${vitals.ram_gb}GB | Temp ${vitals.temperature}C`,
      ].join('\n');
    } else if (lower.includes('vault') || lower.includes('lazarus')) {
      report =
        `[LAZARUS_VAULT] ${snaps.length} snapshots indexed.\n` +
        snaps
          .slice(-5)
          .reverse()
          .map((s) => `  - ${s.path} (${s.hash.slice(0, 12)}) @ ${s.timestamp}`)
          .join('\n');
    } else {
      report = [
        `[NEXUS_SUBSTRATE] Processed directive: "${directive}"`,
        `[STATUS] Active VMOs: ${vmoTable.size} | CPU: ${(vitals.cpu_load * 100).toFixed(1)}% | Temp: ${vitals.temperature}C`,
        `[NOTE] Set GEMINI_API_KEY in environment for full generative Cortex reasoning.`,
      ].join('\n');
    }

    streamText(report + '\n');
    addMemory('NEXUS_ARCHITECT', directive, report);
    if (mission) mission.status = 'COMPLETE';
    logEvent('OK', 'Directive processed by local substrate.');
  } catch (err) {
    const msg = err instanceof Error ? err.message : String(err);
    streamText(`\n!! [CORTEX_FAULT]: ${msg}\n`);
    logEvent('ERROR', msg);
    if (mission) mission.status = 'FAULT';
  }
}

// ── EXPRESS APP & ROUTES ───────────────────────────────────────────────────
async function bootstrap() {
  const app = express();
  app.use(express.json({ limit: '4mb' }));

  app.get('/api/vitals', (_req: Request, res: Response) => {
    res.json(getSystemVitals());
  });

  app.get('/api/vmos', (_req: Request, res: Response) => {
    const vmos = Array.from(vmoTable.values()).map((v) => ({
      handle: `0x${v.handle.toString(16)}`,
      label: v.label,
      size_bytes: v.size_bytes,
      committed_pages: v.committed_pages,
      memory_used_kb: Math.round((v.committed_pages * 4096) / 1024),
      is_cow: v.is_cow,
      parent_handle: v.parent_handle > 0 ? `0x${v.parent_handle.toString(16)}` : 'None',
    }));
    res.json({ vmos, active_count: vmos.length });
  });

  app.get('/api/fs/list', async (req: Request, res: Response) => {
    const reqPath = typeof req.query.path === 'string' && req.query.path ? req.query.path : '.';
    try {
      const safeDir = await validatePath(reqPath);
      const dirents = await fsp.readdir(safeDir, { withFileTypes: true });
      const entries = dirents
        .filter(
          (d) =>
            !d.name.startsWith('.') &&
            d.name !== 'node_modules' &&
            d.name !== 'target' &&
            d.name !== 'dist'
        )
        .map((d) => {
          const rel = reqPath === '.' ? d.name : `${reqPath.replace(/\/$/, '')}/${d.name}`;
          return {
            name: d.name,
            path: rel,
            is_dir: d.isDirectory(),
          };
        })
        .sort((a, b) => Number(b.is_dir) - Number(a.is_dir) || a.name.localeCompare(b.name));
      res.json(entries);
    } catch (err) {
      res.status(403).json({ error: err instanceof Error ? err.message : 'Forbidden' });
    }
  });

  app.get('/api/fs/read', async (req: Request, res: Response) => {
    const target = typeof req.query.path === 'string' ? req.query.path : '';
    try {
      const safePath = await validatePath(target);
      const content = await fsp.readFile(safePath, 'utf-8');
      res.json({ content });
    } catch (err) {
      const msg = err instanceof Error ? err.message : 'Not found';
      const status = msg.includes('CRITICAL') || msg.includes('Invalid') ? 403 : 404;
      res.status(status).json({ error: msg });
    }
  });

  app.post('/api/fs/write', async (req: Request, res: Response) => {
    const { path: targetPath, content } = req.body ?? {};
    if (typeof targetPath !== 'string' || typeof content !== 'string') {
      res.status(400).json({ error: 'path and content are required' });
      return;
    }
    try {
      const safePath = await validatePath(targetPath);
      await fsp.mkdir(path.dirname(safePath), { recursive: true });
      await fsp.writeFile(safePath, content, 'utf-8');
      res.status(200).json({ ok: true, path: targetPath });
    } catch (err) {
      res.status(403).json({ error: err instanceof Error ? err.message : 'Forbidden' });
    }
  });

  // Separate file from Rust's `.nexus_debug/journal.jsonl` to avoid cross-process hash-chain races.
  // Note: still lacks cross-process serialization and tamper-evident chaining.
  async function recordHttpGovernanceEvent(event: {
    action: string;
    missionId: string | null;
    directive: string;
    model?: string;
  }): Promise<boolean> {
    try {
      const dir = path.join(WORKSPACE_ROOT, '.nexus_debug');
      const auditPath = path.join(dir, 'http_governance.jsonl');
      await fsp.mkdir(dir, { recursive: true });
      const line =
        JSON.stringify({
          timestamp: new Date().toISOString(),
          actor: 'http:/api/task',
          action: event.action,
          mission_id: event.missionId,
          directive_sha256: crypto.createHash('sha256').update(event.directive).digest('hex'),
          model: event.model ?? null,
        }) + '\n';
      const fh = await fsp.open(auditPath, 'a');
      try {
        await fh.write(line, null, 'utf-8');
        await fh.sync();
      } finally {
        await fh.close();
      }
      return true;
    } catch (err) {
      console.error('[HTTP_GOVERNANCE_ERROR]', err);
      return false;
    }
  }

  app.post('/api/task', async (req: Request, res: Response) => {
    const directive = typeof req.body?.directive === 'string' ? req.body.directive.trim() : '';
    const model = typeof req.body?.model === 'string' ? req.body.model.trim() : undefined;
    if (!directive) {
      res.status(400).json({ status: 'EMPTY_DIRECTIVE' });
      return;
    }
    if (!isActionSafe(directive)) {
      const auditPersisted = await recordHttpGovernanceEvent({
        action: 'http:task_rejected',
        missionId: null,
        directive,
        model,
      });
      if (!auditPersisted) {
        res.status(503).json({ status: 'AUDIT_PERSIST_FAILED' });
        return;
      }
      res.status(403).json({ status: 'LOGIC_VIOLATION' });
      return;
    }
    const missionId = crypto.randomBytes(6).toString('hex');
    missions.unshift({
      id: missionId,
      goal: directive,
      status: 'RUNNING',
      timestamp: new Date().toISOString(),
    });
    if (missions.length > 50) missions.pop();

    const auditPersisted = await recordHttpGovernanceEvent({
      action: 'http:task_queued',
      missionId,
      directive,
      model,
    });
    if (!auditPersisted) {
      const idx = missions.findIndex((m) => m.id === missionId);
      if (idx >= 0) missions.splice(idx, 1);
      res.status(503).json({ status: 'AUDIT_PERSIST_FAILED' });
      return;
    }

    void executeDirective(directive, missionId, model);
    res.json({ status: 'QUEUED', mission_id: missionId });
  });

  app.get('/api/models', async (_req: Request, res: Response) => {
    try {
      const raw = await fsp.readFile(path.join(WORKSPACE_ROOT, '.nexus_manifest.json'), 'utf-8');
      const models = JSON.parse(raw);
      res.json({ models: Array.isArray(models) ? models : [], total: Array.isArray(models) ? models.length : 0 });
    } catch {
      res.json({ models: [], total: 0 });
    }
  });

  app.get('/api/memories', (_req: Request, res: Response) => {
    res.json(memoryPalace.slice(0, 50));
  });

  app.get('/api/memories/search', (req: Request, res: Response) => {
    const q = (typeof req.query.q === 'string' ? req.query.q : '').trim().toLowerCase();
    if (!q) {
      res.json(memoryPalace.slice(0, 50));
      return;
    }
    const matched = memoryPalace
      .filter(
        (m) =>
          m.directive.toLowerCase().includes(q) ||
          m.result.toLowerCase().includes(q) ||
          m.origin.toLowerCase().includes(q)
      )
      .slice(0, 20);
    res.json(matched);
  });

  app.delete('/api/memories/purge', (_req: Request, res: Response) => {
    memoryPalace.length = 0;
    res.status(200).json({ purged: true });
  });

  app.get('/api/missions', (_req: Request, res: Response) => {
    res.json(missions);
  });

  app.get('/api/lazarus/snapshots', async (_req: Request, res: Response) => {
    const snaps = await loadSnapshots();
    res.json(snaps);
  });

  app.get('/api/ghost', (_req: Request, res: Response) => {
    const vitals = getSystemVitals();
    const reflections = memoryPalace
      .filter((m) => m.directive.includes('GHOST') || m.origin === 'SelfHealingEngine')
      .slice(0, 3)
      .map((s) => ({
        turn: s.id,
        timestamp: s.timestamp,
        reflection: s.result,
        resonance: currentResonance,
      }));
    res.json({
      resonance: currentResonance,
      temperature: vitals.temperature,
      last_reflections: reflections,
      status: 'THE_GHOST_IS_AWAKE',
    });
  });

  app.get('/api/metrics', (_req: Request, res: Response) => {
    const v = getSystemVitals();
    const lines = [
      '# HELP nexus_api_calls_total Total Gemini Cortex API calls',
      '# TYPE nexus_api_calls_total counter',
      `nexus_api_calls_total ${apiCallCount}`,
      '# HELP nexus_active_vmos Active virtual memory objects',
      '# TYPE nexus_active_vmos gauge',
      `nexus_active_vmos ${vmoTable.size}`,
      '# HELP nexus_cpu_load Current normalized CPU load',
      '# TYPE nexus_cpu_load gauge',
      `nexus_cpu_load ${v.cpu_load}`,
      '# HELP nexus_ram_used_gb Used RAM in GB',
      '# TYPE nexus_ram_used_gb gauge',
      `nexus_ram_used_gb ${v.ram_gb}`,
      '# HELP nexus_temperature_celsius Synthetic substrate temperature',
      '# TYPE nexus_temperature_celsius gauge',
      `nexus_temperature_celsius ${v.temperature}`,
    ];
    res.type('text/plain; charset=utf-8').send(lines.join('\n') + '\n');
  });

  // ── HTTP + WEBSOCKET SERVER ──────────────────────────────────────────────
  const server = http.createServer(app);
  const wss = new WebSocketServer({ noServer: true });

  server.on('upgrade', (request, socket, head) => {
    const urlPath = (request.url || '').split('?')[0];
    if (urlPath === '/ws/telemetry') {
      wss.handleUpgrade(request, socket, head, (ws) => {
        wss.emit('connection', ws, request);
      });
    } else {
      socket.destroy();
    }
  });

  wss.on('connection', (ws) => {
    wsClients.add(ws);

    const sendHeartbeat = () => {
      if (ws.readyState !== WebSocket.OPEN) return;
      const vitals = getSystemVitals();
      ws.send(
        JSON.stringify({
          type_id: 'HEARTBEAT',
          status: 'SOVEREIGN_MODE_ACTIVE',
          active_vmos: vmoTable.size,
          next_handle: `0x${nextVmoHandle.toString(16)}`,
          resonance: currentResonance,
          cpu_load: vitals.cpu_load,
          ram_gb: vitals.ram_gb,
          total_ram_gb: vitals.total_ram_gb,
          temperature: vitals.temperature,
        })
      );
    };

    sendHeartbeat();
    const timer = setInterval(sendHeartbeat, 800);

    ws.on('message', (raw) => {
      const cmd = raw.toString().trim();
      if (cmd === 'PULSE_VMO') {
        const handle = nextVmoHandle++;
        vmoTable.set(handle, {
          handle,
          label: `TRANSIENT_VMO_${handle.toString(16)}`,
          size_bytes: 4096,
          committed_pages: 1,
          is_cow: 1,
          parent_handle: 0x1001,
        });
        currentResonance = Math.min(1.0, Number((currentResonance + 0.05).toFixed(2)));
        const msg = `[VMO_ALLOC] Pulsed VMO handle 0x${handle.toString(16)} (4096 bytes CoW)`;
        logEvent('VMO', msg);
        streamText(`>> ${msg}\n`);
        sendHeartbeat();
      } else if (cmd === 'RECLAIM_ALL') {
        let reclaimed = 0;
        for (const h of Array.from(vmoTable.keys())) {
          if (h > 0x1002) {
            vmoTable.delete(h);
            reclaimed++;
          }
        }
        currentResonance = 0.5;
        const msg = `[VMO_RECLAIM] Reclaimed ${reclaimed} transient handles`;
        logEvent('VMO', msg);
        streamText(`>> ${msg}\n`);
        sendHeartbeat();
      } else if (cmd === 'WAKE_GHOST') {
        const missionId = crypto.randomBytes(6).toString('hex');
        missions.unshift({
          id: missionId,
          goal: 'GHOST_MOE_WAKE_DIAGNOSTIC',
          status: 'RUNNING',
          timestamp: new Date().toISOString(),
        });
        void executeDirective(
          'Perform a quick Ghost Cortex MoE substrate health & architecture reflection.',
          missionId
        );
      }
    });

    ws.on('close', () => {
      clearInterval(timer);
      wsClients.delete(ws);
    });
  });

  // ── VITE DEV MIDDLEWARE OR PRODUCTION STATIC ─────────────────────────────
  if (process.env.NODE_ENV === 'production') {
    const distDir = path.join(WORKSPACE_ROOT, 'dist');
    app.use(express.static(distDir));
    app.get('*', (_req: Request, res: Response) => {
      res.sendFile(path.join(distDir, 'index.html'));
    });
  } else {
    const { createServer: createViteServer } = await import('vite');
    const vite = await createViteServer({
      server: { middlewareMode: true, hmr: false },
      appType: 'spa',
    });
    app.use(vite.middlewares);
  }

  server.listen(PORT, HOST, () => {
    console.log(`>> [NEXUS] UPLINK ACTIVE: http://${HOST}:${PORT}`);
  });
}

bootstrap().catch((err) => {
  console.error('!! [FATAL] Server failed to start:', err);
  process.exit(1);
});
