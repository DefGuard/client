import { renderHook } from '@testing-library/react';
import { beforeEach, describe, expect, it, vi } from 'vitest';
import { Snackbar } from '../providers/snackbar/snackbar';
import type { NewAppVersionInfo } from '../rust-api/types';
import { useUpdateAvailable } from './useUpdateAvailable';
import {
  useUpdateNotification,
  useUpdateNotificationStore,
} from './useUpdateNotification';

vi.mock('./useUpdateAvailable', () => ({ useUpdateAvailable: vi.fn() }));

const latest = (version: string): NewAppVersionInfo => ({
  version,
  release_date: '2026-12-01',
  release_notes_url: 'https://defguard.net/blog',
  update_url: 'https://defguard.net/download',
  update_available: true,
});

const mockAvailable = (updateAvailable: boolean, version = '2.4.0') => {
  vi.mocked(useUpdateAvailable).mockReturnValue({
    updateAvailable,
    latest: latest(version),
  });
};

describe('useUpdateNotification', () => {
  beforeEach(() => {
    vi.restoreAllMocks();
    useUpdateNotificationStore.setState({ notified: [] });
  });

  it('shows the snackbar once per version', () => {
    const custom = vi.spyOn(Snackbar, 'custom');
    mockAvailable(true);

    renderHook(() => useUpdateNotification(() => {}));
    renderHook(() => useUpdateNotification(() => {}));
    expect(custom).toHaveBeenCalledTimes(1);

    mockAvailable(true, '2.5.0');
    renderHook(() => useUpdateNotification(() => {}));
    expect(custom).toHaveBeenCalledTimes(2);
  });

  it('stays quiet without an update', () => {
    const custom = vi.spyOn(Snackbar, 'custom');
    mockAvailable(false);

    renderHook(() => useUpdateNotification(() => {}));
    expect(custom).not.toHaveBeenCalled();
  });

  it('runs the callback and closes the snackbar from its action', () => {
    const custom = vi.spyOn(Snackbar, 'custom');
    const onUpdateNow = vi.fn();
    mockAvailable(true);

    renderHook(() => useUpdateNotification(onUpdateNow));
    custom.mock.calls[0][0].action?.onClick?.();
    expect(onUpdateNow).toHaveBeenCalledOnce();
  });
});
