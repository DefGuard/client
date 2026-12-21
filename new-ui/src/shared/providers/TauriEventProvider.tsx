import { useQueryClient } from '@tanstack/react-query';
import { useNavigate } from '@tanstack/react-router';
import { listen } from '@tauri-apps/api/event';
import { getCurrentWindow } from '@tauri-apps/api/window';
import { debug, error as logError } from '@tauri-apps/plugin-log';
import { Fragment, type PropsWithChildren, useEffect } from 'react';
import { runConfigureFactorsRequest } from '../../pages/full/ConfigureMfaPage/hooks/runConfigureFactorsRequest';
import { mfaMethodToConnectModalView } from '../../pages/full/OverviewPage/components/ConnectModal/hooks/types';
import { useConnectModal } from '../../pages/full/OverviewPage/components/ConnectModal/hooks/useConnectModal';
import {
  handleFullViewConnectError,
  openRouteConflictModal,
  preflightConnect,
  type RouteConflictPayload,
} from '../components/LocationCard/api/connectError';
import { openSystemExtensionModal } from '../components/LocationCard/api/systemExtension';
import { WindowId } from '../consts';
import { useAppData } from '../providers/AppDataContext';
import { api } from '../rust-api/api';
import {
  getInstancesQueryOptions,
  getLatestAppVersionQueryOptions,
  getUpdateStateQueryOptions,
} from '../rust-api/query';
import {
  type ConfigureFactorsPayload,
  ConnectionType,
  type DeadConnectionDroppedPayload,
  type DeadConnectionReconnectedPayload,
  type LocationInfo,
  type NewAppVersionInfo,
  TauriEvent,
  type TunnelsDisabledPayload,
  type UpdateState,
} from '../rust-api/types';
import { useAppStore } from '../store/useAppStore';
import { resolveMfaStepPlan, shouldStartMfa } from '../utils/mfa';
import { Snackbar } from './snackbar/snackbar';

const urlOrigin = (url: string): string => {
  try {
    return new URL(url).origin;
  } catch {
    return '<invalid url>';
  }
};

export const TauriEventProvider = ({ children }: PropsWithChildren) => {
  const navigate = useNavigate();
  const queryClient = useQueryClient();
  const { setViewSelection } = useAppData();

  useEffect(() => {
    const openPendingAddInstance = async () => {
      if (getCurrentWindow().label !== WindowId.FullView) return;

      try {
        const pendingAddInstance = await api.takePendingAddInstance();
        if (!pendingAddInstance) return;
        void debug(
          `Opening pending add-instance deep link (${urlOrigin(pendingAddInstance.url)})`,
        );
        void navigate({
          to: '/full/add/instance',
          search: {
            token: pendingAddInstance.token,
            url: pendingAddInstance.url,
          },
        });
      } catch (err) {
        void logError(`Failed to retrieve pending add-instance deep link: ${err}`);
      }
    };

    const showUpdateResult = async () => {
      if (getCurrentWindow().label !== WindowId.FullView) return;
      try {
        const result = await api.takeUpdateResult();
        if (!result) return;
        if (result.succeeded) {
          Snackbar.success(
            `The application has been successfully updated to version ${result.version}.`,
          );
        } else {
          Snackbar.error(result.message || 'The update did not complete.');
        }
      } catch (err) {
        void logError(`Failed to read the update result: ${err}`);
      }
    };

    const openMfaModal = async (location: LocationInfo) => {
      const appConfig = await api.getAppConfig();
      // A failed refresh keeps the cached instances. With none, the plan uses
      // the steps' own flags, which beats dropping the prompt.
      let instances = queryClient.getQueryData(getInstancesQueryOptions.queryKey);
      try {
        instances = await queryClient.fetchQuery(getInstancesQueryOptions);
      } catch (err) {
        void logError(`MFA prompt: failed to load instances: ${err}`);
      }
      const instance = instances?.find(({ id }) => id === location.instance_id);
      const stepPlan = resolveMfaStepPlan(location, [], instance);

      await navigate({ to: '/full/overview' });
      useConnectModal.getState().open({
        view: mfaMethodToConnectModalView(stepPlan[0]),
        location,
        stepPlan,
        autoStartOpenId: appConfig.auto_start_openid_mfa,
        mfaMethod: stepPlan[0],
      });
    };
    const openMfaModalOrLog = (location: LocationInfo) => {
      void openMfaModal(location).catch((err) => {
        void logError(`Failed to open the MFA prompt: ${err}`);
      });
    };

    const unlisteners = Promise.all([
      listen(TauriEvent.AddInstance, () => void openPendingAddInstance()),
      // Backend requests the MFA flow (e.g. connecting to an MFA location from the
      // tray or system settings). The location is emitted as the payload directly.
      listen<Omit<LocationInfo, 'connection_type' | 'active'>>(
        TauriEvent.MfaTrigger,
        (event) => {
          void debug(`UI Received event MfaTrigger: ${JSON.stringify(event.payload)}`);
          const windowLabel = getCurrentWindow().label;

          if (windowLabel === WindowId.CompactView) {
            const { id: locationId, instance_id: instanceId } = event.payload;
            setViewSelection({ kind: 'instance', id: instanceId });
            useAppStore.setState({
              expandedLocation: locationId,
              mfaAutoStartLocationId: locationId,
            });
            return;
          }

          if (windowLabel === WindowId.FullView) {
            const location: LocationInfo = {
              ...event.payload,
              connection_type: ConnectionType.Location,
              active: false,
            };
            void preflightConnect(location).then((conflicts) => {
              if (!conflicts) return;
              if (conflicts.length > 0) {
                openRouteConflictModal(location, conflicts, () =>
                  openMfaModalOrLog(location),
                );
              } else {
                openMfaModalOrLog(location);
              }
            });
          }
        },
        // `listen` defaults to every target, so without this the hidden window also starts
        // the flow and a second OpenID sign-in opens.
        { target: getCurrentWindow().label },
      ),

      // Backend asks the full view to open the Configure MFA screen, from either window.
      listen<ConfigureFactorsPayload>(TauriEvent.ConfigureFactorsTrigger, (event) => {
        void debug(
          `UI Received event ConfigureFactorsTrigger: ${JSON.stringify(event.payload)}`,
        );
        if (getCurrentWindow().label !== WindowId.FullView) return;
        void runConfigureFactorsRequest(event.payload, { navigate });
      }),

      listen(TauriEvent.SystemExtensionRequired, () => {
        if (getCurrentWindow().label !== WindowId.FullView) return;
        void navigate({ to: '/full/overview' }).then(openSystemExtensionModal);
      }),

      listen<RouteConflictPayload>(TauriEvent.RouteConflict, (event) => {
        if (getCurrentWindow().label !== WindowId.FullView) return;
        const { location, conflicts } = event.payload;
        if (shouldStartMfa(location)) {
          openRouteConflictModal(location, conflicts, () => openMfaModalOrLog(location));
          return;
        }
        // The connect is not awaited, so the confirm modal closes before a new error can reopen it.
        const connect = () => {
          void api
            .connect({
              connectionType: location.connection_type,
              locationId: location.id,
            })
            .catch(async (err: unknown) => {
              await navigate({ to: '/full/overview' });
              handleFullViewConnectError(location, err, connect);
            });
        };
        openRouteConflictModal(location, conflicts, connect);
      }),

      listen(TauriEvent.ConnectionChanged, (event) => {
        void debug(
          `UI Received event ConnectionChanged: ${JSON.stringify(event.payload)}`,
        );
        void queryClient.invalidateQueries({ queryKey: ['alive-connection'] });
        void queryClient.invalidateQueries({ queryKey: ['active-connection'] });
        void queryClient.invalidateQueries({ queryKey: ['locations'] });
        void queryClient.invalidateQueries({ queryKey: ['instances'] });
        void queryClient.invalidateQueries({ queryKey: ['location-details'] });
        void queryClient.invalidateQueries({ queryKey: ['last-connection'] });
        void queryClient.invalidateQueries({ queryKey: ['tunnels'] });
        void queryClient.invalidateQueries({ queryKey: ['tunnel-details'] });
      }),

      listen(TauriEvent.InstanceUpdate, (event) => {
        void debug(`UI Received event InstanceUpdate: ${JSON.stringify(event.payload)}`);
        void queryClient.invalidateQueries({ queryKey: ['instances'] });
        void queryClient.invalidateQueries({ queryKey: ['locations'] });
        void queryClient.invalidateQueries({ queryKey: ['has-any-visible-locations'] });
      }),

      listen(TauriEvent.LocationUpdate, (event) => {
        void debug(`UI Received event LocationUpdate: ${JSON.stringify(event.payload)}`);
        void queryClient.invalidateQueries({ queryKey: ['locations'] });
        void queryClient.invalidateQueries({ queryKey: ['location-details'] });
        void queryClient.invalidateQueries({ queryKey: ['has-any-visible-locations'] });
        void queryClient.invalidateQueries({ queryKey: ['tunnels'] });
        void queryClient.invalidateQueries({ queryKey: ['tunnel-details'] });
      }),

      listen<NewAppVersionInfo>(TauriEvent.AppVersionFetch, (event) => {
        void debug(`UI Received event AppVersionFetch: ${JSON.stringify(event.payload)}`);
        queryClient.setQueryData(getLatestAppVersionQueryOptions.queryKey, event.payload);
      }),

      listen(TauriEvent.ConfigChanged, (event) => {
        void debug(`UI Received event ConfigChanged: ${JSON.stringify(event.payload)}`);
        void queryClient.invalidateQueries({ queryKey: ['settings'] });
        void queryClient.invalidateQueries({ queryKey: ['provisioning-config'] });
        void queryClient.invalidateQueries({ queryKey: ['instances'] });
        void queryClient.invalidateQueries({ queryKey: ['has-any-visible-locations'] });
      }),

      listen<DeadConnectionDroppedPayload>(TauriEvent.DeadConnectionDropped, (event) => {
        void debug(
          `UI Received event DeadConnectionDropped: ${JSON.stringify(event.payload)}`,
        );
        void queryClient.invalidateQueries({ queryKey: ['alive-connection'] });
        void queryClient.invalidateQueries({ queryKey: ['active-connection'] });
        void queryClient.invalidateQueries({ queryKey: ['locations'] });
        void queryClient.invalidateQueries({ queryKey: ['instances'] });
      }),

      listen<DeadConnectionReconnectedPayload>(
        TauriEvent.DeadConnectionReconnected,
        (event) => {
          void debug(
            `UI Received event DeadConnectionReconnected: ${JSON.stringify(event.payload)}`,
          );
          void queryClient.invalidateQueries({ queryKey: ['alive-connection'] });
          void queryClient.invalidateQueries({ queryKey: ['active-connection'] });
          void queryClient.invalidateQueries({ queryKey: ['locations'] });
          void queryClient.invalidateQueries({ queryKey: ['instances'] });
        },
      ),

      listen(TauriEvent.ApplicationConfigChanged, (event) => {
        void debug(
          `UI Received event ApplicationConfigChanged: ${JSON.stringify(event.payload)}`,
        );
        void queryClient.invalidateQueries({ queryKey: ['settings'] });
      }),

      listen(TauriEvent.UuidMismatch, (event) => {
        void debug(`UI Received event UuidMismatch: ${JSON.stringify(event.payload)}`);
        void queryClient.invalidateQueries({ queryKey: ['instances'] });
      }),

      listen(TauriEvent.SessionStateChanged, () => {
        void queryClient.invalidateQueries({ queryKey: ['session-state'] });
      }),

      listen<TunnelsDisabledPayload>(TauriEvent.TunnelsDisabled, (event) => {
        void debug(`UI Received event TunnelsDisabled: ${JSON.stringify(event.payload)}`);
        void queryClient.invalidateQueries({ queryKey: ['instances'] });
        void queryClient.invalidateQueries({ queryKey: ['tunnels'] });
      }),

      listen(TauriEvent.TunnelsEnabled, () => {
        void debug('UI Received event TunnelsEnabled');
        void queryClient.invalidateQueries({ queryKey: ['instances'] });
        void queryClient.invalidateQueries({ queryKey: ['tunnels'] });
      }),

      listen<UpdateState>(TauriEvent.UpdateStateChanged, (event) => {
        queryClient.setQueryData(getUpdateStateQueryOptions.queryKey, event.payload);
        const failure = event.payload.phase === 'failed' ? event.payload : null;
        // the service may have picked a release this window hasn't heard of yet
        if (
          failure &&
          failure.version !==
            queryClient.getQueryData(getLatestAppVersionQueryOptions.queryKey)?.version
        ) {
          void queryClient.invalidateQueries({
            queryKey: getLatestAppVersionQueryOptions.queryKey,
          });
        }
        if (failure && getCurrentWindow().label === WindowId.FullView) {
          Snackbar.error(`Couldn't install the update: ${failure.message}`);
        }
      }),

      listen(TauriEvent.OpenUpdatePage, () => {
        if (getCurrentWindow().label !== WindowId.FullView) return;
        void navigate({ to: '/full/update' });
      }),

      listen(TauriEvent.UpdateFinished, () => void showUpdateResult()),
    ]);
    // A link stored before the listener existed sent its event to nobody.
    void unlisteners.then(() => openPendingAddInstance());
    void unlisteners.then(() => showUpdateResult());

    return () => {
      void unlisteners.then((fns) => fns.forEach((fn) => void fn()));
    };
  }, [queryClient, navigate, setViewSelection]);

  return <Fragment>{children}</Fragment>;
};
