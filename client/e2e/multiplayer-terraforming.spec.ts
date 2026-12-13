import { type ChildProcess, spawn } from 'node:child_process';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { chromium, expect, type Page, test } from '@playwright/test';

interface SkillSnapshot {
  id: string;
  name: string;
  value: number;
  formatted: string;
}

interface BirduDebugState {
  connected: boolean;
  playerId: string | null;
  nickname: string | null;
  position: { x: number; y: number; z: number };
  yaw: number;
  stamina: number;
  maxStamina: number;
  dirtCount: number;
  dirtAvgQl: number;
  carryCapacity: number;
  shovelQl: number;
  skills: SkillSnapshot[];
  loadedChunks: number;
  remotePlayers: number;
  activeAction: {
    kind: 'Dig' | 'Drop' | 'Flatten';
    target: { kind: 'Corner' | 'Tile'; x: number; z: number };
    remainingSecs: number;
    totalSecs: number;
  } | null;
  target: {
    kind: 'Dig' | 'Drop' | 'Flatten';
    corner: { x: number; z: number };
    tile: { x: number; z: number };
    surface: 'Grass' | 'Dirt' | 'Rock' | null;
    slope: number;
    resultingSlope: number;
    distanceM: number;
    valid: boolean;
    reason: string | null;
  } | null;
  feedbackLog: string[];
  preset: 'standard' | 'lightweight';
  firstPerson: boolean;
  gridVisible: boolean;
}

interface CornerDeltaPayload {
  type: 'CornerDelta';
  x: number;
  z: number;
  new_soil: number;
  delta: number;
  surface_updates: { x: number; z: number; surface: 'Grass' | 'Dirt' | 'Rock' }[];
}

interface RunningServer {
  process: ChildProcess;
  baseUrl: string;
  port: number;
}

const __filename = fileURLToPath(import.meta.url);
const __dirname = path.dirname(__filename);
const CLIENT_DIR = path.resolve(__dirname, '..');
const REPO_ROOT = path.resolve(CLIENT_DIR, '..');
const STATIC_DIR = path.resolve(CLIENT_DIR, 'dist');

function resolveServerBinary(): string {
  const fromEnv = process.env.BIRDU_SERVER_BIN?.trim();
  if (fromEnv && fs.existsSync(fromEnv)) {
    return fromEnv;
  }

  const exeName = process.platform === 'win32' ? 'birdu-server.exe' : 'birdu-server';
  const candidates = [
    path.join(REPO_ROOT, 'server', 'target', 'debug', exeName),
    path.join(REPO_ROOT, 'server', 'target', 'release', exeName),
  ];

  for (const candidate of candidates) {
    if (fs.existsSync(candidate)) {
      return candidate;
    }
  }

  throw new Error(
    `Could not locate ${exeName}. Run "cargo build --manifest-path server/Cargo.toml --bin birdu-server" first.`,
  );
}

async function startServer(dbPath: string, seed = 42): Promise<RunningServer> {
  const binPath = resolveServerBinary();
  if (!fs.existsSync(path.join(STATIC_DIR, 'index.html'))) {
    throw new Error(
      `Missing built frontend at ${STATIC_DIR}. Run "npm --prefix client run build" first.`,
    );
  }

  const child = spawn(
    binPath,
    [
      '--port',
      '0',
      '--db',
      dbPath,
      '--static-dir',
      STATIC_DIR,
      '--seed',
      String(seed),
      '--dev-commands',
    ],
    {
      cwd: REPO_ROOT,
      stdio: ['ignore', 'pipe', 'pipe'],
    },
  );

  return await new Promise<RunningServer>((resolve, reject) => {
    let stdoutBuf = '';
    let stderrBuf = '';
    let settled = false;

    const timeout = setTimeout(() => {
      if (!settled) {
        settled = true;
        child.kill();
        reject(
          new Error(
            `Timed out waiting for birdu-server readiness.\nstdout:\n${stdoutBuf}\nstderr:\n${stderrBuf}`,
          ),
        );
      }
    }, 15_000);

    const onStdout = (chunk: Buffer) => {
      const text = chunk.toString('utf8');
      stdoutBuf += text;
      const match = stdoutBuf.match(/Listening on (http:\/\/127\.0\.0\.1:(\d+))/);
      if (match && !settled) {
        settled = true;
        clearTimeout(timeout);
        resolve({
          process: child,
          baseUrl: match[1],
          port: Number(match[2]),
        });
      }
    };

    const onStderr = (chunk: Buffer) => {
      const text = chunk.toString('utf8');
      stderrBuf += text;
      console.error(`[birdu-server stderr] ${text.trimEnd()}`);
    };

    child.stdout?.on('data', onStdout);
    child.stderr?.on('data', onStderr);

    child.once('error', (err) => {
      if (!settled) {
        settled = true;
        clearTimeout(timeout);
        reject(err);
      }
    });

    child.once('exit', (code, signal) => {
      if (!settled) {
        settled = true;
        clearTimeout(timeout);
        reject(
          new Error(
            `birdu-server exited early (code=${code}, signal=${signal}).\nstdout:\n${stdoutBuf}\nstderr:\n${stderrBuf}`,
          ),
        );
      }
    });
  });
}

async function stopServer(server: RunningServer): Promise<void> {
  const child = server.process;
  if (child.exitCode !== null || child.signalCode !== null) {
    return;
  }

  await new Promise<void>((resolve) => {
    const forceTimer = setTimeout(() => {
      try {
        child.kill('SIGKILL');
      } catch {
        // Process already exited.
      }
      resolve();
    }, 5_000);

    child.once('exit', () => {
      clearTimeout(forceTimer);
      resolve();
    });

    if (process.platform === 'win32') {
      child.kill();
    } else {
      child.kill('SIGINT');
    }
  });
}

function attachWsRecorder(page: Page): {
  cornerDeltas: CornerDeltaPayload[];
  cornerSoilMap: Map<string, number>;
} {
  const cornerDeltas: CornerDeltaPayload[] = [];
  const cornerSoilMap = new Map<string, number>();

  page.on('websocket', (ws) => {
    ws.on('framereceived', ({ payload }) => {
      if (typeof payload !== 'string') {
        return;
      }
      try {
        const parsed = JSON.parse(payload) as { type?: string };
        if (parsed.type === 'CornerDelta') {
          const delta = parsed as CornerDeltaPayload;
          cornerDeltas.push(delta);
          cornerSoilMap.set(`${delta.x},${delta.z}`, delta.new_soil);
        }
      } catch {
        // Ignore non-JSON frames.
      }
    });
  });

  return { cornerDeltas, cornerSoilMap };
}

async function getState(page: Page): Promise<BirduDebugState> {
  return await page.evaluate(
    () => (window as unknown as { __BIRDU_STATE__: BirduDebugState }).__BIRDU_STATE__,
  );
}

async function connectClient(page: Page, baseUrl: string, nickname: string): Promise<void> {
  await page.goto(baseUrl);
  await expect(page.locator('#connect-overlay')).toBeVisible();

  const expectedWsUrl = `${baseUrl.replace('http://', 'ws://')}/ws`;
  await expect(page.locator('#ws-url-input')).toHaveValue(expectedWsUrl);

  await page.fill('#nickname-input', nickname);
  await page.click('#connect-btn');

  await expect(page.locator('#hud-root')).toBeVisible();
  await page.waitForFunction(() => {
    const state = (window as unknown as { __BIRDU_STATE__?: BirduDebugState }).__BIRDU_STATE__;
    return Boolean(state?.connected && state.loadedChunks === 64);
  });
  await expect(page.locator('#hud-chunks-count')).toHaveText('Chunks 64/64');
}

async function sendDevCommand(page: Page, command: string): Promise<void> {
  await page.fill('#dev-command-input', command);
  await page.click('#dev-command-send');
}

async function teleportAndWait(page: Page, x: number, z: number): Promise<BirduDebugState> {
  await sendDevCommand(page, `/tp ${x} ${z}`);
  await page.waitForFunction(
    ([tx, tz]) => {
      const state = (window as unknown as { __BIRDU_STATE__?: BirduDebugState }).__BIRDU_STATE__;
      if (!state) {
        return false;
      }
      return Math.hypot(state.position.x - tx, state.position.z - tz) < 0.05;
    },
    [x, z] as const,
  );
  return await getState(page);
}

async function aimDownUntilValidTarget(
  page: Page,
  kind: 'Dig' | 'Drop' | 'Flatten',
  stopOnTerrainError = false,
): Promise<BirduDebugState> {
  const isAcceptable = (state: BirduDebugState): boolean =>
    Boolean(
      state.target &&
        state.target.kind === kind &&
        state.target.distanceM <= 3.0 &&
        (state.target.valid ||
          (stopOnTerrainError && /slope|bedrock/i.test(state.target.reason ?? ''))),
    );

  const initial = await getState(page);
  if (isAcceptable(initial)) {
    return initial;
  }

  for (let i = 0; i < 18; i += 1) {
    await page.keyboard.down('ArrowDown');
    await page.waitForTimeout(80);
    await page.keyboard.up('ArrowDown');
    await page.waitForTimeout(40);
    const state = await getState(page);
    if (isAcceptable(state)) {
      return state;
    }
  }

  for (let i = 0; i < 18; i += 1) {
    await page.keyboard.down('ArrowUp');
    await page.waitForTimeout(80);
    await page.keyboard.up('ArrowUp');
    await page.waitForTimeout(40);
    const state = await getState(page);
    if (isAcceptable(state)) {
      return state;
    }
  }

  return await getState(page);
}

async function triggerActionAndWaitResult(
  page: Page,
  buttonSelector: string,
  expectedKind: 'Dig' | 'Drop' | 'Flatten',
): Promise<{
  minStamina: number;
  maxStamina: number;
  prevLogCount: number;
  state: BirduDebugState;
}> {
  const before = await getState(page);
  const prevLogCount = before.feedbackLog.length;

  await page.click(buttonSelector);
  await page.waitForFunction(
    (kind) => {
      const state = (window as unknown as { __BIRDU_STATE__?: BirduDebugState }).__BIRDU_STATE__;
      return state?.activeAction?.kind === kind;
    },
    expectedKind,
  );
  await expect(page.locator('#action-progress-panel')).not.toHaveClass(/hidden/);

  let minStamina = before.stamina;
  for (let i = 0; i < 80; i += 1) {
    const snap = await getState(page);
    if (snap.stamina < minStamina) {
      minStamina = snap.stamina;
    }
    if (snap.activeAction === null && snap.feedbackLog.length > prevLogCount) {
      return {
        minStamina,
        maxStamina: snap.maxStamina,
        prevLogCount,
        state: snap,
      };
    }
    await page.waitForTimeout(100);
  }

  throw new Error(`Timed out waiting for ${expectedKind} action completion`);
}

async function waitForStaminaAtLeast(page: Page, minStamina: number): Promise<void> {
  await page.waitForFunction((target) => {
    const state = (window as unknown as { __BIRDU_STATE__?: BirduDebugState }).__BIRDU_STATE__;
    return Boolean(state && state.stamina >= target);
  }, minStamina);
}

test('two-client multiplayer terraforming, cancellation, validation, and SQLite persistence', async ({
  browser,
}, testInfo) => {
  const tempDir = fs.mkdtempSync(path.join(os.tmpdir(), 'birdu-e2e-'));
  const dbPath = path.join(tempDir, 'world.db');

  let server1: RunningServer | null = null;
  let server2: RunningServer | null = null;

  try {
    server1 = await startServer(dbPath, 42);

    const aliceContext1 = await browser.newContext();
    const bobContext1 = await browser.newContext();
    const alicePage = await aliceContext1.newPage();
    const bobPage = await bobContext1.newPage();

    const bobWs = attachWsRecorder(bobPage);

    await connectClient(alicePage, server1.baseUrl, 'Alice');
    await connectClient(bobPage, server1.baseUrl, 'Bob');

    await alicePage.waitForFunction(() => {
      const s = (window as unknown as { __BIRDU_STATE__?: BirduDebugState }).__BIRDU_STATE__;
      return s?.remotePlayers === 1;
    });
    await bobPage.waitForFunction(() => {
      const s = (window as unknown as { __BIRDU_STATE__?: BirduDebugState }).__BIRDU_STATE__;
      return s?.remotePlayers === 1;
    });
    await expect(alicePage.locator('#hud-remote-count')).toHaveText('Online: 2');
    await expect(bobPage.locator('#hud-remote-count')).toHaveText('Online: 2');

    // Open Alice's Skills panel and verify 5-decimal skill formatting starts at 1.00000
    await alicePage.keyboard.press('KeyK');
    await expect(alicePage.locator('#skills-panel')).not.toHaveClass(/hidden/);
    await expect(alicePage.locator('#skill-val-Digging')).toHaveText('1.00000');

    const initialAlice = await getState(alicePage);
    expect(initialAlice.skills).toHaveLength(8);
    for (const skill of initialAlice.skills) {
      expect(skill.formatted).toMatch(/^\d+\.\d{5}$/);
    }

    // Alice walks forward and aims down at a nearby Grass corner
    await alicePage.keyboard.down('KeyW');
    await alicePage.waitForTimeout(300);
    await alicePage.keyboard.up('KeyW');
    await alicePage.waitForTimeout(100);

    const walkedAlice = await aimDownUntilValidTarget(alicePage, 'Dig');
    expect(
      Math.hypot(
        walkedAlice.position.x - initialAlice.position.x,
        walkedAlice.position.z - initialAlice.position.z,
      ),
    ).toBeGreaterThan(0.5);
    expect(walkedAlice.target).not.toBeNull();
    expect(walkedAlice.target?.valid).toBe(true);

    const digCorner = walkedAlice.target!.corner;
    const digTile = walkedAlice.target!.tile;

    // Position Bob directly on digCorner so Bob's Y directly reflects corner soil * 0.1
    const bobBeforeDig = await teleportAndWait(bobPage, digCorner.x, digCorner.z);
    const initialCornerY = bobBeforeDig.position.y;
    const initialCornerSoil = Math.round(initialCornerY / 0.1);

    // Alice triggers Dig until a skill roll succeeds (starting from Digging 1.00000)
    let digCompleted = false;
    for (let attempt = 0; attempt < 6; attempt += 1) {
      await waitForStaminaAtLeast(alicePage, 14);
      const res = await triggerActionAndWaitResult(alicePage, '#btn-action-dig', 'Dig');
      expect(res.minStamina).toBeLessThan(res.maxStamina);
      if (res.state.dirtCount >= 1) {
        digCompleted = true;
        break;
      }
    }
    expect(digCompleted).toBe(true);

    const afterDigAlice = await getState(alicePage);
    expect(afterDigAlice.dirtCount).toBe(1);
    await expect(alicePage.locator('#hud-dirt-count')).toHaveText(
      `1 / ${afterDigAlice.carryCapacity}`,
    );

    const diggingAfterDig = afterDigAlice.skills.find((s) => s.id === 'Digging');
    expect(diggingAfterDig).toBeDefined();
    expect(diggingAfterDig!.value).toBeGreaterThan(1.0);
    expect(diggingAfterDig!.formatted).toMatch(/^\d+\.\d{5}$/);
    expect(diggingAfterDig!.formatted).not.toBe('1.00000');
    await expect(alicePage.locator('#skill-val-Digging')).toHaveText(diggingAfterDig!.formatted);

    // Verify Bob received CornerDelta lowering digCorner and updating tile surfaces to Dirt
    await expect
      .poll(() =>
        bobWs.cornerDeltas.some(
          (d) =>
            d.x === digCorner.x &&
            d.z === digCorner.z &&
            d.delta === -1 &&
            d.new_soil === initialCornerSoil - 1,
        ),
      )
      .toBe(true);

    const digDelta = bobWs.cornerDeltas.find(
      (d) => d.x === digCorner.x && d.z === digCorner.z && d.delta === -1,
    )!;
    expect(digDelta.surface_updates.some((u) => u.x === digTile.x && u.z === digTile.z && u.surface === 'Dirt')).toBe(
      true,
    );

    await alicePage.waitForTimeout(100);
    await bobPage.waitForFunction(
      (expectedY) => {
        const s = (window as unknown as { __BIRDU_STATE__?: BirduDebugState }).__BIRDU_STATE__;
        return Boolean(s && Math.abs(s.position.y - expectedY) < 0.015);
      },
      (initialCornerSoil - 1) * 0.1,
    );

    // Alice triggers Drop onto the same corner (1 -> 0 dirt, corner rises +1)
    let dropCompleted = false;
    const deltasBeforeDrop = bobWs.cornerDeltas.length;
    for (let attempt = 0; attempt < 6; attempt += 1) {
      await waitForStaminaAtLeast(alicePage, 12);
      const res = await triggerActionAndWaitResult(alicePage, '#btn-action-drop', 'Drop');
      if (res.state.dirtCount === 0) {
        dropCompleted = true;
        break;
      }
    }
    expect(dropCompleted).toBe(true);

    await expect
      .poll(() =>
        bobWs.cornerDeltas
          .slice(deltasBeforeDrop)
          .some((d) => d.x === digCorner.x && d.z === digCorner.z && d.delta === 1),
      )
      .toBe(true);
    await bobPage.waitForFunction(
      (expectedY) => {
        const s = (window as unknown as { __BIRDU_STATE__?: BirduDebugState }).__BIRDU_STATE__;
        return Boolean(s && Math.abs(s.position.y - expectedY) < 0.015);
      },
      initialCornerSoil * 0.1,
    );

    // Dig digCorner again (so Alice holds 1 dirt and digTile is non-flat for Flatten)
    let secondDigDone = false;
    for (let attempt = 0; attempt < 6; attempt += 1) {
      await waitForStaminaAtLeast(alicePage, 14);
      const res = await triggerActionAndWaitResult(alicePage, '#btn-action-dig', 'Dig');
      if (res.state.dirtCount >= 1) {
        secondDigDone = true;
        break;
      }
    }
    expect(secondDigDone).toBe(true);

    // If digTile happened to become flat after that dig, dig one more time so Flatten has work
    await waitForStaminaAtLeast(alicePage, 13);
    const preFlatLogCount = (await getState(alicePage)).feedbackLog.length;
    let deltasBeforeFlatten = bobWs.cornerDeltas.length;
    await alicePage.click('#btn-action-flatten');
    await alicePage.waitForTimeout(150);
    const maybeFlatState = await getState(alicePage);
    if (
      maybeFlatState.activeAction === null &&
      maybeFlatState.feedbackLog
        .slice(preFlatLogCount)
        .some((line) => /already flat/i.test(line))
    ) {
      let fallbackDigDone = false;
      for (let attempt = 0; attempt < 6; attempt += 1) {
        await waitForStaminaAtLeast(alicePage, 14);
        const beforeCount = bobWs.cornerDeltas.length;
        await triggerActionAndWaitResult(alicePage, '#btn-action-dig', 'Dig');
        if (bobWs.cornerDeltas.length > beforeCount) {
          fallbackDigDone = true;
          break;
        }
      }
      expect(fallbackDigDone).toBe(true);
      deltasBeforeFlatten = bobWs.cornerDeltas.length;
    }

    // Complete Flatten and verify Bob receives the CornerDelta and mirrors the height
    let flattenCompleted = false;
    for (let attempt = 0; attempt < 6; attempt += 1) {
      const current = await getState(alicePage);
      if (bobWs.cornerDeltas.length > deltasBeforeFlatten) {
        flattenCompleted = true;
        break;
      }
      if (current.activeAction === null) {
        await waitForStaminaAtLeast(alicePage, 13);
        await triggerActionAndWaitResult(alicePage, '#btn-action-flatten', 'Flatten');
      } else {
        await alicePage.waitForFunction(() => {
          const s = (window as unknown as { __BIRDU_STATE__?: BirduDebugState }).__BIRDU_STATE__;
          return s?.activeAction === null;
        });
      }
      if (bobWs.cornerDeltas.length > deltasBeforeFlatten) {
        flattenCompleted = true;
        break;
      }
    }
    expect(flattenCompleted).toBe(true);

    const flattenDelta = bobWs.cornerDeltas[bobWs.cornerDeltas.length - 1];
    expect(Math.abs(flattenDelta.delta)).toBe(1);
    await teleportAndWait(bobPage, flattenDelta.x, flattenDelta.z);
    await bobPage.waitForFunction(
      (expectedY) => {
        const s = (window as unknown as { __BIRDU_STATE__?: BirduDebugState }).__BIRDU_STATE__;
        return Boolean(s && Math.abs(s.position.y - expectedY) < 0.015);
      },
      flattenDelta.new_soil * 0.1,
    );

    // Have Bob inspect the modified tile and verify surface is Dirt
    await teleportAndWait(bobPage, digTile.x + 0.5, digTile.z + 0.5);
    for (let i = 0; i < 24; i += 1) {
      const s = await getState(bobPage);
      if (s.target && s.target.tile.x === digTile.x && s.target.tile.z === digTile.z) {
        break;
      }
      await bobPage.keyboard.down('ArrowDown');
      await bobPage.waitForTimeout(80);
      await bobPage.keyboard.up('ArrowDown');
      await bobPage.waitForTimeout(40);
    }
    const bobInspectState = await getState(bobPage);
    expect(bobInspectState.target?.tile).toEqual(digTile);
    expect(bobInspectState.target?.surface).toBe('Dirt');

    // Movement cancellation (>0.35m cancels active dig without changing height)
    await teleportAndWait(alicePage, 124.5, 128.5);
    // Look up to clear ground target, switch active tool back to Dig, then aim down at terrain
    for (let i = 0; i < 18; i += 1) {
      const s = await getState(alicePage);
      if (s.target === null) {
        break;
      }
      await alicePage.keyboard.down('ArrowUp');
      await alicePage.waitForTimeout(80);
      await alicePage.keyboard.up('ArrowUp');
      await alicePage.waitForTimeout(30);
    }
    await alicePage.click('#btn-action-dig');
    const cancelAimState = await aimDownUntilValidTarget(alicePage, 'Dig');
    expect(cancelAimState.target?.valid).toBe(true);
    await waitForStaminaAtLeast(alicePage, 14);
    const deltasBeforeCancel = bobWs.cornerDeltas.length;
    const cancelStartState = await getState(alicePage);

    await alicePage.click('#btn-action-dig');
    await alicePage.waitForFunction(() => {
      const s = (window as unknown as { __BIRDU_STATE__?: BirduDebugState }).__BIRDU_STATE__;
      return s?.activeAction?.kind === 'Dig';
    });

    await alicePage.keyboard.down('KeyS');
    await alicePage.waitForFunction(
      ([sx, sz]) => {
        const s = (window as unknown as { __BIRDU_STATE__?: BirduDebugState }).__BIRDU_STATE__;
        return Boolean(s && Math.hypot(s.position.x - sx, s.position.z - sz) >= 0.5);
      },
      [cancelStartState.position.x, cancelStartState.position.z] as const,
    );
    await alicePage.keyboard.up('KeyS');

    await alicePage.waitForFunction(() => {
      const s = (window as unknown as { __BIRDU_STATE__?: BirduDebugState }).__BIRDU_STATE__;
      return s?.activeAction === null;
    });
    const afterCancelAlice = await getState(alicePage);
    expect(afterCancelAlice.feedbackLog.some((msg) => /moved too far/i.test(msg))).toBe(true);
    expect(bobWs.cornerDeltas.length).toBe(deltasBeforeCancel);

    // Slope / rock error feedback: dig a corner until slope limit blocks further digging
    await teleportAndWait(alicePage, 122.35, 128.15);
    let slopeBlocked = false;
    for (let step = 0; step < 12; step += 1) {
      const cur = await aimDownUntilValidTarget(alicePage, 'Dig', true);
      if (cur.target && !cur.target.valid && /slope|bedrock/i.test(cur.target.reason ?? '')) {
        slopeBlocked = true;
        break;
      }
      await waitForStaminaAtLeast(alicePage, 14);
      const preLog = cur.feedbackLog.length;
      await alicePage.click('#btn-action-dig');
      await alicePage.waitForTimeout(150);
      const afterClick = await getState(alicePage);
      if (
        afterClick.activeAction === null &&
        afterClick.feedbackLog
          .slice(preLog)
          .some((m) => /too steep|bedrock/i.test(m))
      ) {
        slopeBlocked = true;
        break;
      }
      if (afterClick.activeAction !== null) {
        await alicePage.waitForFunction(() => {
          const s = (window as unknown as { __BIRDU_STATE__?: BirduDebugState }).__BIRDU_STATE__;
          return s?.activeAction === null;
        });
      }
    }
    expect(slopeBlocked).toBe(true);

    const blockedTargetState = await getState(alicePage);
    expect(blockedTargetState.target?.valid).toBe(false);
    await expect(alicePage.locator('#target-status')).toContainText('Blocked:');

    const preErrLogCount = blockedTargetState.feedbackLog.length;
    await alicePage.click('#btn-action-dig');
    await alicePage.waitForFunction(
      (prevLen) => {
        const s = (window as unknown as { __BIRDU_STATE__?: BirduDebugState }).__BIRDU_STATE__;
        return Boolean(s && s.feedbackLog.length > prevLen);
      },
      preErrLogCount,
    );
    const afterErrAlice = await getState(alicePage);
    expect(
      afterErrAlice.feedbackLog
        .slice(preErrLogCount)
        .some((m) => /too steep|bedrock/i.test(m)),
    ).toBe(true);

    // Stand both Alice and Bob on the sculpted digCorner before shutdown so reconnect verifies exact height
    const finalSculptedSoil =
      bobWs.cornerSoilMap.get(`${digCorner.x},${digCorner.z}`) ?? initialCornerSoil;
    await teleportAndWait(alicePage, digCorner.x, digCorner.z);
    await teleportAndWait(bobPage, digCorner.x, digCorner.z);
    await alicePage.waitForTimeout(150);

    const preRestartAlice = await getState(alicePage);
    const savedDirtCount = preRestartAlice.dirtCount;
    const savedDirtAvgQl = preRestartAlice.dirtAvgQl;
    const savedSkills = preRestartAlice.skills.map((s) => ({
      id: s.id,
      formatted: s.formatted,
    }));
    const expectedSculptedY = finalSculptedSoil * 0.1;

    // Close Alice first and verify Bob observes disconnect flush, then close Bob and stop server #1
    await aliceContext1.close();
    await bobPage.waitForFunction(() => {
      const s = (window as unknown as { __BIRDU_STATE__?: BirduDebugState }).__BIRDU_STATE__;
      return s?.remotePlayers === 0;
    });
    await bobContext1.close();
    await new Promise((resolve) => setTimeout(resolve, 400));

    await stopServer(server1);
    server1 = null;

    // Restart server #2 against the SAME world.db (with a different seed to prove DB persistence)
    server2 = await startServer(dbPath, 999);

    const browser2 = await chromium.launch({
      headless: testInfo.project.use.headless ?? true,
      ...testInfo.project.use.launchOptions,
    });

    try {
      const aliceContext2 = await browser2.newContext();
      const bobContext2 = await browser2.newContext();
      const alicePage2 = await aliceContext2.newPage();
      const bobPage2 = await bobContext2.newPage();

      await connectClient(alicePage2, server2.baseUrl, 'Alice');
      await connectClient(bobPage2, server2.baseUrl, 'Bob');

      await alicePage2.waitForFunction(() => {
        const s = (window as unknown as { __BIRDU_STATE__?: BirduDebugState }).__BIRDU_STATE__;
        return s?.remotePlayers === 1;
      });
      await bobPage2.waitForFunction(() => {
        const s = (window as unknown as { __BIRDU_STATE__?: BirduDebugState }).__BIRDU_STATE__;
        return s?.remotePlayers === 1;
      });

      await alicePage2.keyboard.press('KeyK');
      await expect(alicePage2.locator('#skills-panel')).not.toHaveClass(/hidden/);

      const postRestartAlice = await getState(alicePage2);
      const postRestartBob = await getState(bobPage2);

      expect(postRestartAlice.dirtCount).toBe(savedDirtCount);
      expect(postRestartAlice.dirtAvgQl).toBeCloseTo(savedDirtAvgQl, 5);
      expect(postRestartAlice.position.y).toBeCloseTo(expectedSculptedY, 2);
      expect(postRestartBob.position.y).toBeCloseTo(expectedSculptedY, 2);

      for (const savedSkill of savedSkills) {
        const restored = postRestartAlice.skills.find((s) => s.id === savedSkill.id);
        expect(restored?.formatted).toBe(savedSkill.formatted);
      }
      const savedDigging = savedSkills.find((s) => s.id === 'Digging')!;
      await expect(alicePage2.locator('#skill-val-Digging')).toHaveText(savedDigging.formatted);

      await aliceContext2.close();
      await bobContext2.close();
    } finally {
      await browser2.close();
    }
    await stopServer(server2);
    server2 = null;
  } finally {
    if (server1) {
      await stopServer(server1);
    }
    if (server2) {
      await stopServer(server2);
    }
    fs.rmSync(tempDir, { recursive: true, force: true });
  }
});
