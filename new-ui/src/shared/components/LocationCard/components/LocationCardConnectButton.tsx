import { useMutation } from '@tanstack/react-query';
import { error as logError } from '@tauri-apps/plugin-log';
import { useConfigureFactorsScreen } from '../../../hooks/useConfigureFactorsScreen';
import { api } from '../../../rust-api/api';
import { DeviceStatus } from '../../../rust-api/types';
import { connectConfigureFactorsSource } from '../../../utils/configureFactorsSource';
import { ConnectionAbility, shouldStartMfa } from '../../../utils/mfa';
import { IconKind } from '../../Icon';
import { connectErrorToCard } from '../api/cardError';
import { openRouteConflictInFullView, parseConnectError } from '../api/connectError';
import { showSystemExtensionModal } from '../api/systemExtension';
import { useLocationCardContext } from '../context/context';
import { LocationCardViews } from '../context/types';
import { ConnectButton } from './ConnectButton/ConnectButton';
import { connectButtonTooltip } from './ConnectButton/consts';

export const LocationCardConnectButton = () => {
  const {
    location,
    instance,
    connectionAbility,
    setPostureError,
    setView,
    showError,
    startMfa,
  } = useLocationCardContext();

  const canConfigureMfa = connectionAbility === ConnectionAbility.Configurable;
  const isDeviceBlocked =
    !location.active && instance?.device_status === DeviceStatus.Blocked;
  const isBlocked =
    !location.active && connectionAbility === ConnectionAbility.Unavailable;

  const { mutate: connect, isPending: isConnecting } = useMutation({
    mutationFn: api.connect,
    onSuccess: () => {
      setView(LocationCardViews.Connected);
    },
    onError: (err, variables) => {
      const connectError = parseConnectError(err);

      if (
        location.posture_check_required &&
        connectError?.kind === 'postureCheckFailed'
      ) {
        setPostureError(connectError.message);
        setView(LocationCardViews.PostureCheckFail);
      } else if (connectError?.kind === 'routeConflict') {
        void openRouteConflictInFullView({ location, conflicts: connectError.conflicts });
      } else if (connectError?.kind === 'systemExtensionDisabled') {
        void showSystemExtensionModal();
      } else {
        void logError(`Failed to connect to location ${location.id}: ${err}`);
        showError({
          ...connectErrorToCard(connectError, location),
          onRetry: () => connect(variables),
        });
      }
    },
    meta: {
      invalidate: ['locations'],
    },
  });

  const { mutate: configureMfa, isPending: isOpeningConfiguration } =
    useConfigureFactorsScreen();

  const { mutate: disconnect, isPending: isDisconnecting } = useMutation({
    mutationFn: api.disconnect,
    onSuccess: () => {
      setView(LocationCardViews.Default);
    },
    onError: (err, variables) => {
      void logError(`Failed to disconnect from location ${location.id}: ${err}`);
      showError({
        message: `Failed to disconnect from ${location.name}. Please try again.`,
        icon: IconKind.WarningOutlined,
        onRetry: () => disconnect(variables),
      });
    },
    meta: {
      invalidate: ['locations'],
    },
  });

  const isBusy = isConnecting || isOpeningConfiguration;

  const handleClick = () => {
    if (location.active) {
      disconnect({
        connectionType: location.connection_type,
        locationId: location.id,
      });
    } else if (canConfigureMfa) {
      // Handing over to the backend, so the wizard opens in the full view from either window.
      configureMfa({
        instanceId: location.instance_id,
        methods: [],
        source: connectConfigureFactorsSource(),
        locationId: location.id,
      });
    } else if (shouldStartMfa(location)) {
      startMfa();
    } else {
      connect({
        connectionType: location.connection_type,
        locationId: location.id,
      });
    }
  };

  return (
    <ConnectButton
      icon={canConfigureMfa ? IconKind.ManageKeys : null}
      text={canConfigureMfa ? 'Configure MFA' : null}
      active={location.active}
      onClick={handleClick}
      disabled={isBusy || isBlocked || isDeviceBlocked}
      loading={isDisconnecting}
      tooltip={connectButtonTooltip({ isDeviceBlocked, isBlocked })}
    />
  );
};
