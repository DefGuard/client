import { describe, expect, it } from 'vitest';
import { isActiveUpdate, progressLabel, progressValue } from './updateProgress';

describe('update progress helpers', () => {
  it('treats only running stages as active', () => {
    expect(isActiveUpdate({ stage: 'idle' })).toBe(false);
    expect(isActiveUpdate({ stage: 'failed', message: 'boom' })).toBe(false);
    expect(isActiveUpdate(undefined)).toBe(false);
    expect(isActiveUpdate({ stage: 'checking' })).toBe(true);
  });

  it('reports download progress only when the size is known', () => {
    expect(
      progressValue({
        stage: 'downloading',
        version: '2.4.0',
        downloaded: 25,
        total: 100,
      }),
    ).toBe(0.25);
    expect(
      progressValue({
        stage: 'downloading',
        version: '2.4.0',
        downloaded: 25,
        total: null,
      }),
    ).toBeNull();
    expect(progressValue({ stage: 'verifying', version: '2.4.0' })).toBeNull();
  });

  it('labels each stage', () => {
    expect(
      progressLabel({ stage: 'downloading', version: '2.4.0', downloaded: 0, total: 1 }),
    ).toBe('Downloading updates');
  });
});
