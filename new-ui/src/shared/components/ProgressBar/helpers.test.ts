import { describe, expect, it } from 'vitest';
import { clampProgress } from './helpers';

describe('clampProgress', () => {
  it('keeps values between 0 and 1', () => {
    expect(clampProgress(-0.5)).toBe(0);
    expect(clampProgress(0.4)).toBe(0.4);
    expect(clampProgress(1.7)).toBe(1);
  });

  it('treats a missing value as unknown', () => {
    expect(clampProgress(null)).toBeNull();
    expect(clampProgress(Number.NaN)).toBeNull();
  });
});
