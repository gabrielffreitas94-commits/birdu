import type {
  ActionKind,
  ActionProgressMsg,
  ActionTarget,
  PlayerPrivateState,
  SkillEntry,
  SkillId,
  SurfaceType,
} from '../protocol/types';
import type { TargetInspection } from '../render/cursorOverlay';
import type { RenderPreset } from '../render/sceneRenderer';

const MIN_SKILL = 1.0;
const MAX_SKILL = 100.0;
const MIN_DIG_SLOPE = 2;
const MAX_DIG_SLOPE = 15;
const MAX_FEEDBACK_ITEMS = 25;

/** Canonical ordered list of all eight character characteristics and skills. */
export const SKILL_ORDER: readonly SkillId[] = [
  'BodyStrength',
  'BodyStamina',
  'BodyControl',
  'MindLogic',
  'MindSpeed',
  'SoulStrength',
  'SoulDepth',
  'Digging',
];

export type FeedbackKind = 'info' | 'success' | 'warn' | 'error';

/** Read-only debug state snapshot exposed on `window.__BIRDU_STATE__`. */
export interface BirduDebugState {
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
  skills: { id: SkillId; name: string; value: number; formatted: string }[];
  loadedChunks: number;
  remotePlayers: number;
  activeAction: {
    kind: ActionKind;
    target: ActionTarget;
    remainingSecs: number;
    totalSecs: number;
  } | null;
  target: {
    kind: ActionKind;
    corner: { x: number; z: number };
    tile: { x: number; z: number };
    surface: SurfaceType | null;
    slope: number;
    resultingSlope: number;
    distanceM: number;
    valid: boolean;
    reason: string | null;
  } | null;
  feedbackLog: string[];
  preset: RenderPreset;
  firstPerson: boolean;
  gridVisible: boolean;
}

export interface HudCallbacks {
  onConnect: (nickname: string, wsUrl: string) => void;
  onSelectAndTriggerAction: (kind: ActionKind) => void;
  onCancelAction: () => void;
  onToggleSkills: () => void;
  onToggleGrid: () => void;
  onToggleCamera: () => void;
  onTogglePreset: () => void;
  onSendDevCommand: (command: string) => void;
}

/**
 * Derives the default WebSocket server URL from the current browser location,
 * falling back to `ws://127.0.0.1:7770/ws` for `file:` and Vite dev (`5173`).
 */
export function defaultWsUrl(loc?: {
  protocol: string;
  host: string;
  port?: string;
}): string {
  const resolved =
    loc ??
    (typeof window !== 'undefined'
      ? {
          protocol: window.location.protocol,
          host: window.location.host,
          port: window.location.port,
        }
      : { protocol: 'file:', host: '', port: '' });

  if (
    resolved.protocol === 'file:' ||
    resolved.port === '5173' ||
    resolved.host.length === 0
  ) {
    return 'ws://127.0.0.1:7770/ws';
  }

  const wsProto = resolved.protocol === 'https:' ? 'wss' : 'ws';
  return `${wsProto}://${resolved.host}/ws`;
}

/** Formats any skill or characteristic value to exactly 5 decimal places. */
export function formatSkillValue(value: number): string {
  if (!Number.isFinite(value)) {
    return MIN_SKILL.toFixed(5);
  }
  return value.toFixed(5);
}

/**
 * Computes maximum diggable terrain slope in height steps (`2..=15`) matching
 * `birdu::skills::SkillSet::max_slope_for_digging`.
 */
export function maxSlopeForDigging(diggingSkill: number): number {
  const clamped = Number.isFinite(diggingSkill)
    ? Math.min(Math.max(diggingSkill, MIN_SKILL), MAX_SKILL)
    : MIN_SKILL;
  const progress = (clamped - MIN_SKILL) / (MAX_SKILL - MIN_SKILL);
  const span = MAX_DIG_SLOPE - MIN_DIG_SLOPE;
  return Math.min(
    Math.max(MIN_DIG_SLOPE + Math.floor(progress * span), MIN_DIG_SLOPE),
    MAX_DIG_SLOPE,
  );
}

/** Orders all 8 skills canonically and enforces 5-decimal formatting. */
export function orderSkills(entries: readonly SkillEntry[]): SkillEntry[] {
  const byId = new Map<SkillId, SkillEntry>();
  for (const entry of entries) {
    byId.set(entry.id, entry);
  }

  return SKILL_ORDER.map((id) => {
    const existing = byId.get(id);
    const value = existing && Number.isFinite(existing.value) ? existing.value : MIN_SKILL;
    return {
      id,
      name: existing?.name || id,
      value,
      formatted: formatSkillValue(value),
    };
  });
}

function el<K extends keyof HTMLElementTagNameMap>(
  tag: K,
  className?: string,
  text?: string,
): HTMLElementTagNameMap[K] {
  const node = document.createElement(tag);
  if (className) {
    node.className = className;
  }
  if (text !== undefined) {
    node.textContent = text;
  }
  return node;
}

function createStatRow(label: string, initialValue: string): {
  row: HTMLDivElement;
  valueEl: HTMLSpanElement;
} {
  const row = el('div', 'stat-row');
  const labelEl = el('span', 'stat-label', label);
  const valueEl = el('span', 'mono', initialValue);
  row.append(labelEl, valueEl);
  return { row, valueEl };
}

/** Minimalist 100% English HUD controller and connect overlay manager. */
export class HudController {
  private readonly connectOverlay: HTMLDivElement;
  private readonly nicknameInput: HTMLInputElement;
  private readonly wsUrlInput: HTMLInputElement;
  private readonly connectBtn: HTMLButtonElement;
  private readonly connectError: HTMLDivElement;

  private readonly hudRoot: HTMLDivElement;
  private readonly playerNameEl: HTMLSpanElement;
  private readonly playerCoordsEl: HTMLSpanElement;
  private readonly chunksCountEl: HTMLSpanElement;
  private readonly remoteCountEl: HTMLSpanElement;
  private readonly staminaTextEl: HTMLSpanElement;
  private readonly staminaFillEl: HTMLDivElement;
  private readonly dirtCountEl: HTMLSpanElement;
  private readonly dirtQlEl: HTMLSpanElement;
  private readonly shovelQlEl: HTMLSpanElement;

  private readonly btnSkills: HTMLButtonElement;
  private readonly btnGrid: HTMLButtonElement;
  private readonly btnCamera: HTMLButtonElement;
  private readonly btnPreset: HTMLButtonElement;
  private readonly skillsPanel: HTMLElement;
  private readonly skillValueEls = new Map<SkillId, HTMLSpanElement>();

  private readonly targetActionEl: HTMLSpanElement;
  private readonly targetCornerEl: HTMLSpanElement;
  private readonly targetTileEl: HTMLSpanElement;
  private readonly targetSurfaceEl: HTMLSpanElement;
  private readonly targetSlopeEl: HTMLSpanElement;
  private readonly targetStatusEl: HTMLSpanElement;

  private readonly actionProgressPanel: HTMLDivElement;
  private readonly actionProgressLabel: HTMLDivElement;
  private readonly actionProgressFill: HTMLDivElement;
  private readonly btnDig: HTMLButtonElement;
  private readonly btnDrop: HTMLButtonElement;
  private readonly btnFlatten: HTMLButtonElement;
  private readonly btnCancel: HTMLButtonElement;

  private readonly feedbackLogEl: HTMLDivElement;
  private readonly devCommandInput: HTMLInputElement;

  private currentActionKind: ActionKind = 'Dig';

  constructor(container: HTMLElement, callbacks: HudCallbacks) {
    // --- Connect Overlay ---
    this.connectOverlay = el('div', '');
    this.connectOverlay.id = 'connect-overlay';

    const card = el('div', 'connect-card');
    const title = el('h1', 'connect-title', 'Birdu');
    const subtitle = el('p', 'connect-subtitle', '3D Terraforming Proof of Concept');

    const form = el('form');
    form.id = 'connect-form';

    const nickGroup = el('div', 'field-group');
    const nickLabel = el('label', '', 'Nickname');
    nickLabel.htmlFor = 'nickname-input';
    this.nicknameInput = el('input');
    this.nicknameInput.id = 'nickname-input';
    this.nicknameInput.type = 'text';
    this.nicknameInput.maxLength = 24;
    this.nicknameInput.placeholder = 'Pioneer';
    this.nicknameInput.value = 'Pioneer';
    this.nicknameInput.autocomplete = 'off';
    nickGroup.append(nickLabel, this.nicknameInput);

    const urlGroup = el('div', 'field-group');
    const urlLabel = el('label', '', 'Server WebSocket URL');
    urlLabel.htmlFor = 'ws-url-input';
    this.wsUrlInput = el('input');
    this.wsUrlInput.id = 'ws-url-input';
    this.wsUrlInput.type = 'text';
    this.wsUrlInput.value = defaultWsUrl();
    this.wsUrlInput.autocomplete = 'off';
    urlGroup.append(urlLabel, this.wsUrlInput);

    this.connectBtn = el('button', 'primary-btn', 'Connect');
    this.connectBtn.id = 'connect-btn';
    this.connectBtn.type = 'submit';

    this.connectError = el('div', 'connect-error hidden');
    this.connectError.id = 'connect-error';

    form.append(nickGroup, urlGroup, this.connectBtn, this.connectError);
    card.append(title, subtitle, form);
    this.connectOverlay.append(card);

    form.addEventListener('submit', (event) => {
      event.preventDefault();
      const nick = this.nicknameInput.value.trim();
      const url = this.wsUrlInput.value.trim();
      if (!nick) {
        this.setConnectError('Please enter a nickname.');
        return;
      }
      if (!url) {
        this.setConnectError('Please enter a WebSocket URL.');
        return;
      }
      this.setConnectError(null);
      this.setConnecting(true);
      callbacks.onConnect(nick, url);
    });

    // --- Main HUD Root ---
    this.hudRoot = el('div', 'hidden');
    this.hudRoot.id = 'hud-root';

    const crosshair = el('div');
    crosshair.id = 'crosshair';

    // Top-Left: Status + Stamina + Inventory
    const topLeft = el('section', 'hud-panel hud-top-left');
    const statusHeader = el('div', 'panel-header');
    this.playerNameEl = el('span', 'player-name', 'Pioneer');
    this.playerNameEl.id = 'hud-player-name';
    this.remoteCountEl = el('span', 'mono', 'Online: 1');
    this.remoteCountEl.id = 'hud-remote-count';
    statusHeader.append(this.playerNameEl, this.remoteCountEl);

    const metaRow = el('div', 'meta-row');
    this.playerCoordsEl = el('span', 'mono', 'X 128.0 · Y 0.0 · Z 128.0');
    this.playerCoordsEl.id = 'hud-player-coords';
    this.chunksCountEl = el('span', 'mono', 'Chunks 0/64');
    this.chunksCountEl.id = 'hud-chunks-count';
    metaRow.append(this.playerCoordsEl, this.chunksCountEl);

    const staminaGroup = el('div', 'bar-group');
    const staminaLabels = el('div', 'bar-label-row');
    const staminaTitle = el('span', 'stat-label', 'Stamina');
    this.staminaTextEl = el('span', 'mono', '102.0 / 102.0');
    this.staminaTextEl.id = 'hud-stamina-text';
    staminaLabels.append(staminaTitle, this.staminaTextEl);

    const staminaTrack = el('div', 'bar-track');
    this.staminaFillEl = el('div', 'bar-fill');
    this.staminaFillEl.id = 'hud-stamina-fill';
    staminaTrack.append(this.staminaFillEl);
    staminaGroup.append(staminaLabels, staminaTrack);

    const dirtRow = createStatRow('Dirt', '0 / 21');
    this.dirtCountEl = dirtRow.valueEl;
    this.dirtCountEl.id = 'hud-dirt-count';

    const qlRow = createStatRow('Dirt Avg QL', '0.00');
    this.dirtQlEl = qlRow.valueEl;
    this.dirtQlEl.id = 'hud-dirt-ql';

    const shovelRow = createStatRow('Shovel QL', '10.00');
    this.shovelQlEl = shovelRow.valueEl;
    this.shovelQlEl.id = 'hud-shovel-ql';

    topLeft.append(
      statusHeader,
      metaRow,
      staminaGroup,
      dirtRow.row,
      qlRow.row,
      shovelRow.row,
    );

    // Top-Right: Toolbar + Collapsible Skills & Characteristics
    const topRight = el('div', 'hud-panel hud-top-right');
    topRight.style.background = 'transparent';
    topRight.style.border = 'none';
    topRight.style.padding = '0';
    topRight.style.backdropFilter = 'none';

    const toolbar = el('div', 'hud-toolbar');
    this.btnSkills = el('button', 'hud-btn', 'Skills [K]');
    this.btnSkills.id = 'btn-skills';
    this.btnSkills.type = 'button';
    this.btnSkills.setAttribute('aria-expanded', 'false');

    this.btnGrid = el('button', 'hud-btn', 'Grid [G]');
    this.btnGrid.id = 'btn-grid';
    this.btnGrid.type = 'button';
    this.btnGrid.setAttribute('aria-pressed', 'false');

    this.btnCamera = el('button', 'hud-btn', 'Camera [V]: 1st');
    this.btnCamera.id = 'btn-camera';
    this.btnCamera.type = 'button';

    this.btnPreset = el('button', 'hud-btn', 'Preset: Standard');
    this.btnPreset.id = 'btn-preset';
    this.btnPreset.type = 'button';

    toolbar.append(this.btnSkills, this.btnGrid, this.btnCamera, this.btnPreset);

    this.skillsPanel = el('section', 'hud-panel skills-panel hidden');
    this.skillsPanel.id = 'skills-panel';
    const skillsHeader = el('div', 'panel-header');
    skillsHeader.append(
      el('span', '', 'Skills & Characteristics'),
      el('span', 'mono', 'K'),
    );
    const skillsList = el('div', 'skills-list');
    skillsList.id = 'skills-list';

    for (const skillId of SKILL_ORDER) {
      const row = el('div', 'skill-row');
      row.dataset.skillId = skillId;
      const nameEl = el('span', 'stat-label', skillId);
      const valEl = el('span', 'mono', formatSkillValue(MIN_SKILL));
      valEl.id = `skill-val-${skillId}`;
      row.append(nameEl, valEl);
      skillsList.append(row);
      this.skillValueEls.set(skillId, valEl);
    }

    this.skillsPanel.append(skillsHeader, skillsList);
    topRight.append(toolbar, this.skillsPanel);

    this.btnSkills.addEventListener('click', () => callbacks.onToggleSkills());
    this.btnGrid.addEventListener('click', () => callbacks.onToggleGrid());
    this.btnCamera.addEventListener('click', () => callbacks.onToggleCamera());
    this.btnPreset.addEventListener('click', () => callbacks.onTogglePreset());

    // Bottom-Left: Target Inspector
    const bottomLeft = el('section', 'hud-panel hud-bottom-left');
    bottomLeft.id = 'target-inspector';
    const targetHeader = el('div', 'panel-header');
    targetHeader.append(el('span', '', 'Target Inspector'));

    const actionRow = createStatRow('Tool', 'Dig');
    this.targetActionEl = actionRow.valueEl;
    this.targetActionEl.id = 'target-action';

    const cornerRow = createStatRow('Corner', '--');
    this.targetCornerEl = cornerRow.valueEl;
    this.targetCornerEl.id = 'target-corner';

    const tileRow = createStatRow('Tile', '--');
    this.targetTileEl = tileRow.valueEl;
    this.targetTileEl.id = 'target-tile';

    const surfaceRow = createStatRow('Surface', '--');
    this.targetSurfaceEl = surfaceRow.valueEl;
    this.targetSurfaceEl.id = 'target-surface';

    const slopeRow = createStatRow('Slope', '--');
    this.targetSlopeEl = slopeRow.valueEl;
    this.targetSlopeEl.id = 'target-slope';

    const statusRow = createStatRow('Status', 'Aim at terrain');
    this.targetStatusEl = statusRow.valueEl;
    this.targetStatusEl.id = 'target-status';

    bottomLeft.append(
      targetHeader,
      actionRow.row,
      cornerRow.row,
      tileRow.row,
      surfaceRow.row,
      slopeRow.row,
      statusRow.row,
    );

    // Bottom-Center: Action Progress + Action Hotbar
    const bottomCenter = el('div', 'hud-bottom-center');

    this.actionProgressPanel = el('div', 'hud-panel action-progress-panel hidden');
    this.actionProgressPanel.id = 'action-progress-panel';
    this.actionProgressLabel = el('div', 'bar-label-row', 'Channeling...');
    this.actionProgressLabel.id = 'action-progress-label';
    const actionTrack = el('div', 'bar-track');
    this.actionProgressFill = el('div', 'bar-fill bar-fill-action');
    this.actionProgressFill.id = 'action-progress-fill';
    actionTrack.append(this.actionProgressFill);
    const cancelNotice = el(
      'div',
      'action-cancel-notice',
      'Move > 0.35m or press Esc to cancel',
    );
    this.actionProgressPanel.append(
      this.actionProgressLabel,
      actionTrack,
      cancelNotice,
    );

    const actionBar = el('div', 'hud-action-bar');
    this.btnDig = el('button', 'hud-btn active', 'Dig [1]');
    this.btnDig.id = 'btn-action-dig';
    this.btnDig.type = 'button';

    this.btnDrop = el('button', 'hud-btn', 'Drop [2]');
    this.btnDrop.id = 'btn-action-drop';
    this.btnDrop.type = 'button';

    this.btnFlatten = el('button', 'hud-btn', 'Flatten [3]');
    this.btnFlatten.id = 'btn-action-flatten';
    this.btnFlatten.type = 'button';

    this.btnCancel = el('button', 'hud-btn', 'Cancel [Esc]');
    this.btnCancel.id = 'btn-action-cancel';
    this.btnCancel.type = 'button';
    this.btnCancel.disabled = true;

    actionBar.append(this.btnDig, this.btnDrop, this.btnFlatten, this.btnCancel);
    bottomCenter.append(this.actionProgressPanel, actionBar);

    this.btnDig.addEventListener('click', () => callbacks.onSelectAndTriggerAction('Dig'));
    this.btnDrop.addEventListener('click', () => callbacks.onSelectAndTriggerAction('Drop'));
    this.btnFlatten.addEventListener('click', () =>
      callbacks.onSelectAndTriggerAction('Flatten'),
    );
    this.btnCancel.addEventListener('click', () => callbacks.onCancelAction());

    // Bottom-Right: Feedback Log + Dev Command
    const bottomRight = el('section', 'hud-panel hud-bottom-right');
    const logHeader = el('div', 'panel-header');
    logHeader.append(el('span', '', 'Event Log'));

    this.feedbackLogEl = el('div', 'feedback-log');
    this.feedbackLogEl.id = 'feedback-log';

    const devForm = el('form', 'dev-command-form');
    devForm.id = 'dev-command-form';
    this.devCommandInput = el('input');
    this.devCommandInput.id = 'dev-command-input';
    this.devCommandInput.type = 'text';
    this.devCommandInput.placeholder = 'Dev command (e.g. help)';
    this.devCommandInput.autocomplete = 'off';

    const devBtn = el('button', 'hud-btn', 'Run');
    devBtn.id = 'dev-command-send';
    devBtn.type = 'submit';
    devForm.append(this.devCommandInput, devBtn);

    devForm.addEventListener('submit', (event) => {
      event.preventDefault();
      const cmd = this.devCommandInput.value.trim();
      if (!cmd) {
        return;
      }
      callbacks.onSendDevCommand(cmd);
      this.devCommandInput.value = '';
      this.devCommandInput.blur();
    });

    bottomRight.append(logHeader, this.feedbackLogEl, devForm);

    const controlsHint = el(
      'div',
      'hud-controls-hint',
      'WASD Move · Shift Sprint · Drag Look · Click / 1-3 Action · G Grid · V Camera · K Skills',
    );

    this.hudRoot.append(
      crosshair,
      topLeft,
      topRight,
      bottomLeft,
      bottomCenter,
      bottomRight,
      controlsHint,
    );

    container.append(this.connectOverlay, this.hudRoot);
  }

  /** Shows or hides the connect overlay vs active in-game HUD. */
  setConnected(connected: boolean, nickname?: string): void {
    if (connected) {
      this.connectOverlay.classList.add('hidden');
      this.hudRoot.classList.remove('hidden');
      this.setConnecting(false);
      this.setConnectError(null);
      if (nickname) {
        this.playerNameEl.textContent = nickname;
      }
    } else {
      this.hudRoot.classList.add('hidden');
      this.connectOverlay.classList.remove('hidden');
      this.setConnecting(false);
    }
  }

  /** Toggles connecting state on the Connect button. */
  setConnecting(connecting: boolean): void {
    this.connectBtn.disabled = connecting;
    this.connectBtn.textContent = connecting ? 'Connecting...' : 'Connect';
  }

  /** Displays or clears an error message inside the connect overlay. */
  setConnectError(message: string | null): void {
    if (!message) {
      this.connectError.textContent = '';
      this.connectError.classList.add('hidden');
    } else {
      this.connectError.textContent = message;
      this.connectError.classList.remove('hidden');
    }
  }

  /** Updates local player world coordinates and chunk/player counts. */
  updateWorldStatus(
    pos: { x: number; y: number; z: number },
    loadedChunks: number,
    totalPlayers: number,
  ): void {
    this.playerCoordsEl.textContent = `X ${pos.x.toFixed(1)} · Y ${pos.y.toFixed(1)} · Z ${pos.z.toFixed(1)}`;
    this.chunksCountEl.textContent = `Chunks ${loadedChunks}/64`;
    this.remoteCountEl.textContent = `Online: ${totalPlayers}`;
  }

  /** Updates stamina, dirt inventory, shovel QL, and the 8-entry 5-decimal skill panel. */
  updatePrivateState(state: PlayerPrivateState): void {
    const maxStam = Math.max(state.max_stamina, 1);
    const pct = Math.min(Math.max((state.stamina / maxStam) * 100, 0), 100);
    this.staminaTextEl.textContent = `${state.stamina.toFixed(1)} / ${state.max_stamina.toFixed(1)}`;
    this.staminaFillEl.style.width = `${pct.toFixed(1)}%`;

    this.dirtCountEl.textContent = `${state.dirt_count} / ${state.carry_capacity}`;
    this.dirtQlEl.textContent = state.dirt_avg_ql.toFixed(2);
    this.shovelQlEl.textContent = state.shovel_ql.toFixed(2);

    const ordered = orderSkills(state.skills);
    for (const entry of ordered) {
      const valueEl = this.skillValueEls.get(entry.id);
      if (valueEl) {
        valueEl.textContent = formatSkillValue(entry.value);
      }
    }
  }

  /** Highlights the active terraforming tool (`Dig`, `Drop`, or `Flatten`). */
  setActionKind(kind: ActionKind): void {
    this.currentActionKind = kind;
    this.btnDig.classList.toggle('active', kind === 'Dig');
    this.btnDrop.classList.toggle('active', kind === 'Drop');
    this.btnFlatten.classList.toggle('active', kind === 'Flatten');
    this.targetActionEl.textContent = kind;
  }

  /** Updates the active terraforming action progress bar and cancel button. */
  updateActionProgress(progress: ActionProgressMsg | null): void {
    if (!progress) {
      this.actionProgressPanel.classList.add('hidden');
      this.actionProgressFill.style.width = '0%';
      this.btnCancel.disabled = true;
      return;
    }

    this.actionProgressPanel.classList.remove('hidden');
    this.btnCancel.disabled = false;

    const total = Math.max(progress.total_secs, 0.01);
    const ratio = Math.min(Math.max(1 - progress.remaining_secs / total, 0), 1);
    this.actionProgressFill.style.width = `${(ratio * 100).toFixed(1)}%`;

    const coordLabel =
      progress.target.kind === 'Tile'
        ? `tile (${progress.target.x}, ${progress.target.z})`
        : `corner (${progress.target.x}, ${progress.target.z})`;
    this.actionProgressLabel.textContent = `${progress.kind} ${coordLabel} — ${progress.remaining_secs.toFixed(1)}s`;
  }

  /** Updates target inspector values from the latest `CursorOverlay` inspection. */
  updateTarget(
    inspection: TargetInspection | null,
    surface: SurfaceType | null,
  ): void {
    if (!inspection) {
      this.targetActionEl.textContent = this.currentActionKind;
      this.targetCornerEl.textContent = '--';
      this.targetTileEl.textContent = '--';
      this.targetSurfaceEl.textContent = '--';
      this.targetSlopeEl.textContent = '--';
      this.targetStatusEl.textContent = 'No terrain target';
      this.targetStatusEl.className = 'mono';
      return;
    }

    this.targetActionEl.textContent = inspection.kind;
    this.targetCornerEl.textContent = `(${inspection.corner.x}, ${inspection.corner.z})`;
    this.targetTileEl.textContent = `(${inspection.tile.x}, ${inspection.tile.z})`;
    this.targetSurfaceEl.textContent = surface ?? '--';
    this.targetSlopeEl.textContent = `${inspection.cornerSlope} -> ${inspection.resultingSlope}`;

    if (inspection.valid) {
      this.targetStatusEl.textContent = `Ready (${inspection.distanceM.toFixed(1)}m)`;
      this.targetStatusEl.className = 'mono status-valid';
    } else {
      this.targetStatusEl.textContent = `Blocked: ${inspection.reason ?? 'Invalid'}`;
      this.targetStatusEl.className = 'mono status-blocked';
    }
  }

  /** Sets visibility of the collapsible `Skills & Characteristics` panel. */
  setSkillsVisible(visible: boolean): void {
    this.skillsPanel.classList.toggle('hidden', !visible);
    this.btnSkills.classList.toggle('active', visible);
    this.btnSkills.setAttribute('aria-expanded', visible ? 'true' : 'false');
  }

  /** Updates the `Grid [G]` button active state. */
  setGridVisible(visible: boolean): void {
    this.btnGrid.classList.toggle('active', visible);
    this.btnGrid.setAttribute('aria-pressed', visible ? 'true' : 'false');
  }

  /** Updates the `Camera [V]` button label. */
  setCameraMode(firstPerson: boolean): void {
    this.btnCamera.textContent = firstPerson ? 'Camera [V]: 1st' : 'Camera [V]: 3rd';
  }

  /** Updates the `Preset` button label. */
  setPreset(preset: RenderPreset): void {
    this.btnPreset.textContent =
      preset === 'standard' ? 'Preset: Standard' : 'Preset: Lightweight';
  }

  /** Appends a message to the short feedback log and trims old lines. */
  pushFeedback(message: string, kind: FeedbackKind = 'info'): void {
    const entry = el('div', `feedback-entry ${kind}`, message);
    this.feedbackLogEl.append(entry);
    while (this.feedbackLogEl.childElementCount > MAX_FEEDBACK_ITEMS) {
      this.feedbackLogEl.firstElementChild?.remove();
    }
    this.feedbackLogEl.scrollTop = this.feedbackLogEl.scrollHeight;
  }

  /** Clears all feedback log entries. */
  clearFeedback(): void {
    this.feedbackLogEl.replaceChildren();
  }
}
