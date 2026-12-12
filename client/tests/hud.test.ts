import { describe, expect, it } from 'vitest';

import type { SkillEntry } from '../src/protocol/types';
import {
  SKILL_ORDER,
  defaultWsUrl,
  formatSkillValue,
  maxSlopeForDigging,
  orderSkills,
} from '../src/ui/hud';

describe('HUD helpers', () => {
  it('derives default WebSocket URL cleanly for HTTP, HTTPS, Vite dev, and file protocols', () => {
    expect(defaultWsUrl({ protocol: 'http:', host: '127.0.0.1:7770', port: '7770' })).toBe(
      'ws://127.0.0.1:7770/ws',
    );
    expect(defaultWsUrl({ protocol: 'https:', host: 'birdu.example.com', port: '' })).toBe(
      'wss://birdu.example.com/ws',
    );
    expect(defaultWsUrl({ protocol: 'http:', host: 'localhost:5173', port: '5173' })).toBe(
      'ws://127.0.0.1:7770/ws',
    );
    expect(defaultWsUrl({ protocol: 'file:', host: '', port: '' })).toBe(
      'ws://127.0.0.1:7770/ws',
    );
  });

  it('formats skill values to exactly 5 decimal places', () => {
    expect(formatSkillValue(1)).toBe('1.00000');
    expect(formatSkillValue(12.3456789)).toBe('12.34568');
    expect(formatSkillValue(100)).toBe('100.00000');
    expect(formatSkillValue(Number.NaN)).toBe('1.00000');
  });

  it('orders all 8 canonical skills and normalizes formatted 5-decimal strings', () => {
    const unordered: SkillEntry[] = [
      { id: 'Digging', name: 'Digging', value: 14.5, formatted: '14.5' },
      { id: 'BodyStrength', name: 'BodyStrength', value: 2.123456, formatted: '2.12346' },
    ];

    const ordered = orderSkills(unordered);
    expect(ordered).toHaveLength(8);
    expect(ordered.map((s) => s.id)).toEqual([...SKILL_ORDER]);
    expect(ordered[0].formatted).toBe('2.12346');
    expect(ordered[7].formatted).toBe('14.50000');
    expect(ordered[1].formatted).toBe('1.00000');
  });

  it('computes maxSlopeForDigging matching server skill curve bounds (2..=15)', () => {
    expect(maxSlopeForDigging(1.0)).toBe(2);
    expect(maxSlopeForDigging(50.5)).toBe(8);
    expect(maxSlopeForDigging(100.0)).toBe(15);
    expect(maxSlopeForDigging(0.0)).toBe(2);
    expect(maxSlopeForDigging(200.0)).toBe(15);
  });
});
