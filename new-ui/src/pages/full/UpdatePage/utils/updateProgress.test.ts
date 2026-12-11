import { describe, expect, it } from 'vitest';
import {
  failureMessage,
  isStaleFailure,
  progressLabel,
  progressValue,
} from './updateProgress';

describe('update progress helpers', () => {
  it('reports download progress only when the size is known', () => {
    expect(
      progressValue({
        phase: 'active',
        stage: 'downloading',
        version: '2.4.0',
        downloaded: 25,
        total: 100,
      }),
    ).toBe(0.25);
    expect(
      progressValue({
        phase: 'active',
        stage: 'downloading',
        version: '2.4.0',
        downloaded: 25,
        total: null,
      }),
    ).toBeNull();
    expect(
      progressValue({ phase: 'active', stage: 'verifying', version: '2.4.0' }),
    ).toBeNull();
  });

  it('labels each stage', () => {
    expect(
      progressLabel({
        phase: 'active',
        stage: 'downloading',
        version: '2.4.0',
        downloaded: 0,
        total: 1,
      }),
    ).toBe('Downloading updates');
  });

  it('asks to retry transient failures and explains final ones', () => {
    expect(
      failureMessage({
        phase: 'failed',
        version: '2.4.0',
        message: 'download failed',
        retryable: true,
      }),
    ).toBe('Please try again.');
    expect(
      failureMessage({
        phase: 'failed',
        version: '2.4.0',
        message: 'installer signature rejected',
        retryable: false,
      }),
    ).toBe('installer signature rejected');
  });
});

describe('isStaleFailure', () => {
  const failure = {
    phase: 'failed',
    version: '2.4.0',
    message: 'installer signature rejected',
    retryable: false,
  } as const;

  it('ignores a failure recorded for an older release', () => {
    expect(isStaleFailure(failure, '2.4.1')).toBe(true);
  });

  it('keeps a failure for the release on offer', () => {
    expect(isStaleFailure(failure, '2.4.0')).toBe(false);
  });

  it('never hides an update in progress', () => {
    expect(isStaleFailure({ phase: 'active', stage: 'checking' }, '2.4.1')).toBe(false);
  });
});
