import { fireEvent, render, screen, waitFor } from '@testing-library/react';
import { beforeEach, describe, expect, it, vi } from 'vitest';
import { useEnrollmentStore } from '../EnrollmentPage/hooks/useEnrollmentStore';
import { AddInstancePage } from './AddInstancePage';

const mocks = vi.hoisted(() => ({ invoke: vi.fn(), navigate: vi.fn() }));

vi.mock('@tauri-apps/api/core', () => ({ invoke: mocks.invoke }));
vi.mock('@tauri-apps/plugin-log', () => ({ error: vi.fn(), info: vi.fn() }));
vi.mock('@tauri-apps/plugin-os', () => ({ platform: () => 'linux' }));
vi.mock('@tanstack/react-router', () => ({
  useLoaderData: () => ({ deviceName: 'laptop' }),
  useNavigate: () => mocks.navigate,
  useSearch: () => ({ url: 'https://proxy.example', token: 'enrollment-token' }),
}));

const savedInstance = { id: 42, uuid: 'core-uuid', pubkey: 'existing-wg-key' };

const mockCommands = (enrolled: boolean, instances: unknown[]) => {
  mocks.invoke.mockImplementation(async (command: string) => {
    switch (command) {
      case 'enrollment_start':
        return {
          session_id: 'local-session',
          instance: { id: 'core-uuid' },
          user: { enrolled, device_names: [], password_management_disabled: false },
          settings: { smtp_configured: false, mfa_required: false },
          deadline_timestamp: 2_000_000_000,
        };
      case 'all_instances':
        return instances;
      default:
        return undefined;
    }
  });
};

const submit = () => {
  render(<AddInstancePage />);
  fireEvent.click(screen.getByRole('button', { name: 'Add Instance' }));
};
const calledCommands = () => mocks.invoke.mock.calls.map(([command]) => command);

describe('AddInstancePage', () => {
  beforeEach(() => {
    vi.clearAllMocks();
    useEnrollmentStore.setState(useEnrollmentStore.getInitialState());
  });

  it('opens the wizard for a saved instance without adding another device', async () => {
    mockCommands(false, [savedInstance]);
    submit();

    await waitFor(() => expect(mocks.navigate).toHaveBeenCalled());
    expect(mocks.navigate).toHaveBeenCalledWith({
      to: '/full/enrollment',
      replace: true,
    });
    expect(useEnrollmentStore.getState().sessionId).toBe('local-session');
    expect(calledCommands()).not.toContain('enrollment_create_device');
  });

  it('opens the overview for a saved instance of an enrolled user', async () => {
    mockCommands(true, [savedInstance]);
    submit();

    await waitFor(() => expect(mocks.navigate).toHaveBeenCalled());
    expect(mocks.navigate).toHaveBeenCalledWith({ to: '/full/overview', replace: true });
    expect(calledCommands()).not.toContain('enrollment_create_device');
  });

  it('creates a device before the wizard for a new instance', async () => {
    mockCommands(false, []);
    submit();

    await waitFor(() => expect(mocks.navigate).toHaveBeenCalled());
    expect(mocks.navigate).toHaveBeenCalledWith({
      to: '/full/enrollment',
      replace: true,
    });
    expect(calledCommands()).toContain('enrollment_create_device');
  });
});
