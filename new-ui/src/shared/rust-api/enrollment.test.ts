import { invoke } from '@tauri-apps/api/core';
import { beforeEach, describe, expect, it, vi } from 'vitest';
import {
  enrollmentAddInstance,
  enrollmentCreateDevice,
  enrollmentUpdateInstance,
} from './enrollment';

vi.mock('@tauri-apps/api/core', () => ({ invoke: vi.fn() }));

const nativeInvoke = vi.mocked(invoke);
const deviceResponse = {
  device: { id: 701 },
  configs: [],
  instance: { id: 'core-uuid' },
};

describe('enrollmentCreateDevice', () => {
  beforeEach(() => {
    nativeInvoke.mockReset();
  });

  it('delegates registration and persistence to one Rust command', async () => {
    nativeInvoke.mockResolvedValueOnce(undefined);
    expect(await enrollmentCreateDevice('local-session', 'laptop')).toEqual({});
    expect(nativeInvoke.mock.calls).toEqual([
      [
        'enrollment_create_device',
        {
          sessionId: 'local-session',
          name: 'laptop',
          pubkey: expect.any(String),
          privateKey: expect.any(String),
        },
      ],
    ]);
  });

  it('reports a registration or persistence error from Rust', async () => {
    nativeInvoke.mockRejectedValueOnce(new Error('configuration save failed'));
    expect(await enrollmentCreateDevice('local-session', 'laptop')).toEqual({
      error: 'configuration save failed',
    });
    expect(nativeInvoke).toHaveBeenCalledTimes(1);
  });

  it('does not attest an imported existing device', async () => {
    nativeInvoke.mockImplementation(async (command) => {
      switch (command) {
        case 'enrollment_start':
          return {
            session_id: 'local-session',
            instance: { id: 'core-uuid' },
            user: { enrolled: true },
          };
        case 'all_instances':
          return [{ id: 42, uuid: 'core-uuid', pubkey: 'existing-wg-key' }];
        case 'enrollment_network_info':
          return deviceResponse;
        case 'update_instance':
        case 'enrollment_finish':
          return undefined;
        default:
          throw new Error(`Unexpected command: ${command}`);
      }
    });
    expect(
      await enrollmentAddInstance({
        url: 'https://proxy.example',
        token: 'enrollment-token',
        name: 'laptop',
      }),
    ).toEqual({});
    expect(nativeInvoke.mock.calls.map(([command]) => command)).toEqual([
      'enrollment_start',
      'all_instances',
      'enrollment_network_info',
      'update_instance',
      'enrollment_finish',
    ]);
  });
});

describe('re-enrollment of a saved instance', () => {
  const addInstance = () =>
    enrollmentAddInstance({
      url: 'https://proxy.example',
      token: 'enrollment-token',
      name: 'laptop',
    });
  const updateInstance = () =>
    enrollmentUpdateInstance({
      instanceId: 42,
      url: 'https://proxy.example',
      token: 'enrollment-token',
    });

  const mockCommands = (enrolled: boolean) => {
    const startResponse = {
      session_id: 'local-session',
      instance: { id: 'core-uuid' },
      user: { enrolled, device_names: ['laptop'] },
    };
    nativeInvoke.mockImplementation(async (command) => {
      switch (command) {
        case 'enrollment_start':
          return startResponse;
        case 'all_instances':
          return [{ id: 42, uuid: 'core-uuid', pubkey: 'existing-wg-key' }];
        case 'enrollment_network_info':
          return deviceResponse;
        case 'update_instance':
        case 'enrollment_finish':
          return undefined;
        default:
          throw new Error(`Unexpected command: ${command}`);
      }
    });
    return startResponse;
  };
  const calledCommands = () => nativeInvoke.mock.calls.map(([command]) => command);

  beforeEach(() => {
    nativeInvoke.mockReset();
  });

  it('add instance keeps the session open for a user who has to enroll', async () => {
    const startResponse = mockCommands(false);

    expect(await addInstance()).toEqual({
      startResponse,
      session_id: 'local-session',
      deviceExists: true,
    });
    expect(calledCommands()).toContain('update_instance');
    expect(calledCommands()).not.toContain('enrollment_finish');
  });

  it('update instance keeps the session open for a user who has to enroll', async () => {
    const startResponse = mockCommands(false);

    expect(await updateInstance()).toEqual({
      startResponse,
      session_id: 'local-session',
    });
    expect(calledCommands()).toContain('update_instance');
    expect(calledCommands()).not.toContain('enrollment_finish');
  });

  it.each([
    ['add instance', addInstance],
    ['update instance', updateInstance],
  ])('%s closes the session for an enrolled user', async (_, run) => {
    mockCommands(true);

    expect(await run()).toEqual({});
    expect(calledCommands()).toContain('update_instance');
    expect(calledCommands().at(-1)).toBe('enrollment_finish');
  });
});
