import { invoke } from '@tauri-apps/api/core';
import { beforeEach, describe, expect, it, vi } from 'vitest';
import { enrollmentAddInstance, enrollmentCreateDevice } from './enrollment';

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
          return { session_id: 'local-session', instance: { id: 'core-uuid' } };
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
