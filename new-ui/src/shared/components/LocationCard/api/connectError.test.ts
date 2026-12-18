import { describe, expect, it, vi } from 'vitest';
import { preflightConnect } from './connectError';

const mocks = vi.hoisted(() => ({
  checkCanConnect: vi.fn(),
  showSystemExtensionModal: vi.fn(),
}));

vi.mock('./systemExtension', () => ({
  openSystemExtensionModal: vi.fn(),
  showSystemExtensionModal: mocks.showSystemExtensionModal,
}));
vi.mock('../../../rust-api/api', () => ({
  api: { checkCanConnect: mocks.checkCanConnect },
}));

describe('preflightConnect', () => {
  it('allows connecting after a successful check or another error', async () => {
    mocks.checkCanConnect.mockResolvedValueOnce(undefined);
    await expect(preflightConnect()).resolves.toBe(true);
    expect(mocks.checkCanConnect).toHaveBeenCalledWith();

    mocks.checkCanConnect.mockRejectedValueOnce({ kind: 'other', message: 'error' });
    await expect(preflightConnect()).resolves.toBe(true);
  });

  it('shows the system extension modal and blocks when the extension is disabled', async () => {
    mocks.checkCanConnect.mockRejectedValueOnce({
      kind: 'systemExtensionDisabled',
      message: 'disabled',
    });
    await expect(preflightConnect()).resolves.toBe(false);
    expect(mocks.showSystemExtensionModal).toHaveBeenCalledOnce();
  });
});
