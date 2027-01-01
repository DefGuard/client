import { act, fireEvent, render, screen, waitFor } from '@testing-library/react';
import { beforeEach, describe, expect, it, vi } from 'vitest';
import { openModal } from '../../../../../shared/hooks/modalControls/modalsSubjects';
import { ModalName } from '../../../../../shared/hooks/modalControls/modalTypes';
import { Snackbar } from '../../../../../shared/providers/snackbar/snackbar';
import { useEnrollmentStore } from '../../../EnrollmentPage/hooks/useEnrollmentStore';
import { UpdateInstanceModal } from './UpdateInstanceModal';

const mocks = vi.hoisted(() => {
  document.body.innerHTML = '<div id="root"></div><div id="modals-root"></div>';
  return { invoke: vi.fn(), navigate: vi.fn() };
});

vi.mock('@tauri-apps/api/core', () => ({ invoke: mocks.invoke }));
vi.mock('@tauri-apps/plugin-log', () => ({ error: vi.fn(), info: vi.fn() }));
vi.mock('@tanstack/react-router', () => ({ useNavigate: () => mocks.navigate }));

const mockCommands = (enrolled: boolean) => {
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
        return [{ id: 42, uuid: 'core-uuid', pubkey: 'existing-wg-key' }];
      default:
        return undefined;
    }
  });
};

const submit = () => {
  render(<UpdateInstanceModal />);
  act(() => {
    openModal(ModalName.UpdateInstance, { instanceId: 42, url: 'https://proxy.example' });
  });
  fireEvent.change(screen.getByLabelText(/Token/), {
    target: { value: 'enrollment-token' },
  });
  fireEvent.click(screen.getByRole('button', { name: 'Update' }));
};

describe('UpdateInstanceModal', () => {
  beforeEach(() => {
    vi.clearAllMocks();
    useEnrollmentStore.setState(useEnrollmentStore.getInitialState());
  });

  it('opens the wizard for a user who has to enroll', async () => {
    mockCommands(false);
    submit();

    await waitFor(() =>
      expect(mocks.navigate).toHaveBeenCalledWith({
        to: '/full/enrollment',
        replace: true,
      }),
    );
    expect(useEnrollmentStore.getState().sessionId).toBe('local-session');
  });

  it('stays on the overview for an enrolled user', async () => {
    const snackbar = vi.spyOn(Snackbar, 'default');
    mockCommands(true);
    submit();

    await waitFor(() => expect(snackbar).toHaveBeenCalledWith('Instance updated.'));
    expect(mocks.navigate).not.toHaveBeenCalled();
  });
});
