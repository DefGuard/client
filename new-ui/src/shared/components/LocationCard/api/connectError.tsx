import z from 'zod';
import { ConnectModalView } from '../../../../pages/full/OverviewPage/components/ConnectModal/hooks/types';
import { useConnectModal } from '../../../../pages/full/OverviewPage/components/ConnectModal/hooks/useConnectModal';
import { api } from '../../../rust-api/api';
import type { LocationInfo } from '../../../rust-api/types';
import { openSystemExtensionModal, showSystemExtensionModal } from './systemExtension';

export const DEFAULT_CONNECTION_ERROR =
  'One or more external services are unavailable or unreachable. This may be caused by a network issue or a temporary service outage. Please try again later.';

const connectErrorSchema = z.object({
  kind: z.enum([
    'postureCheckFailed',
    'serviceUnavailable',
    'systemExtensionDisabled',
    'other',
  ]),
  message: z.string(),
});

export type ConnectError = z.infer<typeof connectErrorSchema>;

export const parseConnectError = (err: unknown): ConnectError | null => {
  const result = connectErrorSchema.safeParse(err);
  return result.success ? result.data : null;
};

export const preflightConnect = async (): Promise<boolean> => {
  try {
    await api.checkCanConnect();
    return true;
  } catch (err) {
    if (parseConnectError(err)?.kind === 'systemExtensionDisabled') {
      await showSystemExtensionModal();
      return false;
    }
    return true;
  }
};

export const handleFullViewConnectError = (location: LocationInfo, err: unknown) => {
  const connectError = parseConnectError(err);
  if (location.posture_check_required && connectError?.kind === 'postureCheckFailed') {
    useConnectModal.getState().open({
      location,
      view: ConnectModalView.PostureCheckFail,
      postureError: connectError.message,
    });
  } else if (connectError?.kind === 'systemExtensionDisabled') {
    openSystemExtensionModal();
  } else if (connectError?.kind === 'serviceUnavailable') {
    useConnectModal.getState().open({
      location,
      view: ConnectModalView.ConnectionError,
    });
  }
};
