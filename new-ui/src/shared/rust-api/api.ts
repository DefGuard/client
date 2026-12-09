import { invoke } from '@tauri-apps/api/core';
import { mfaToApi } from '../utils/mfa';
import type {
  ActiveConnectionSummary,
  AddInstanceEventPayload,
  AppConfig,
  AppConfigPatch,
  AutoConnectDisabled,
  Connection,
  ConnectionArgs,
  CreateDeviceResponse,
  DeviceVerificationCode,
  DeviceVerificationInfo,
  EnrollmentStartResult,
  InitiateConfigureFactorScreenArgs,
  InstanceInfo,
  LocationDetails,
  LocationDetailsArgs,
  LocationInfo,
  LocationStats,
  MfaBeginStepResult,
  MfaConfigAuthorizeResult,
  MfaConfigStartResult,
  MfaMethodValue,
  MfaSetupFinishResult,
  MfaSetupStartResult,
  NewAppVersionInfo,
  ProvisioningConfig,
  RoutingArgs,
  SaveConfigArgs,
  SaveDeviceConfigResponse,
  SessionState,
  SessionStatePatch,
  SetLocationAutoConnectArgs,
  SetLocationMfaStepPlanArgs,
  StatsArgs,
  TunnelInfo,
  TunnelRequest,
  UpdateCapability,
  UpdateInstanceArgs,
  UpdateResult,
  UpdateState,
  UpdateTunnelRequest,
  UpdateWindowState,
} from './types';
import { TauriCommand } from './types';

const getInstances = (): Promise<InstanceInfo[]> => invoke(TauriCommand.AllInstances);

const deleteInstance = (instanceId: number): Promise<void> =>
  invoke(TauriCommand.DeleteInstance, { instanceId });

const updateInstance = (args: UpdateInstanceArgs): Promise<void> =>
  invoke(TauriCommand.UpdateInstance, args);

const saveDeviceConfig = (args: SaveConfigArgs): Promise<SaveDeviceConfigResponse> =>
  invoke(TauriCommand.SaveDeviceConfig, args);

const getLocations = (instanceId: number): Promise<LocationInfo[]> =>
  invoke(TauriCommand.AllLocations, { instanceId });

const hasAnyVisibleLocations = (): Promise<boolean> =>
  invoke(TauriCommand.HasAnyVisibleLocations);

const getLocationDetails = (args: LocationDetailsArgs): Promise<LocationDetails> =>
  invoke(TauriCommand.LocationInterfaceDetails, args);

const updateLocationRouting = (args: RoutingArgs): Promise<AutoConnectDisabled> =>
  invoke(TauriCommand.UpdateLocationRouting, args);

const setLocationMfaStepPlan = (args: SetLocationMfaStepPlanArgs): Promise<void> =>
  invoke(TauriCommand.SetLocationMfaStepPlan, args);

const setLocationAutoConnect = (args: SetLocationAutoConnectArgs): Promise<void> =>
  invoke(TauriCommand.SetLocationAutoConnect, args);

const connect = (args: ConnectionArgs): Promise<void> =>
  invoke(TauriCommand.Connect, args);

const checkCanConnect = (locationId: number): Promise<void> =>
  invoke(TauriCommand.CheckCanConnect, { locationId });

const openSystemExtensionSettings = (): Promise<void> =>
  invoke(TauriCommand.OpenSystemExtensionSettings);

const disconnect = (args: ConnectionArgs): Promise<void> =>
  invoke(TauriCommand.Disconnect, args);

const getLastConnection = (args: ConnectionArgs): Promise<Connection> =>
  invoke(TauriCommand.LastConnection, args);

const getConnectionHistory = (args: ConnectionArgs): Promise<Connection[]> =>
  invoke(TauriCommand.AllConnections, args);

const getActiveConnection = (args: ConnectionArgs): Promise<Connection> =>
  invoke(TauriCommand.ActiveConnection, args);

const getLocationStats = (args: StatsArgs): Promise<LocationStats[]> =>
  invoke(TauriCommand.LocationStats, args);

const getTunnels = (): Promise<LocationInfo[]> => invoke(TauriCommand.AllTunnels);

const getTunnelDetails = (tunnelId: number): Promise<TunnelInfo> =>
  invoke(TauriCommand.TunnelDetails, { tunnelId });

const parseTunnelConfig = (data: {
  filename: string;
  config: string;
}): Promise<Partial<TunnelRequest>> => invoke(TauriCommand.ParseTunnelConfig, data);

const saveTunnel = (tunnel: TunnelRequest): Promise<void> =>
  invoke(TauriCommand.SaveTunnel, { tunnel });

const updateTunnel = (tunnel: UpdateTunnelRequest): Promise<void> =>
  invoke(TauriCommand.UpdateTunnel, { tunnel });

const deleteTunnel = (tunnelId: number): Promise<void> =>
  invoke(TauriCommand.DeleteTunnel, { tunnelId });

const getAppConfig = (): Promise<AppConfig> => invoke(TauriCommand.GetAppConfig);

const setAppConfig = (
  configPatch: AppConfigPatch,
  emitEvent: boolean,
): Promise<AppConfig> => invoke(TauriCommand.SetAppConfig, { configPatch, emitEvent });

const getAutostartEnabled = (): Promise<boolean> =>
  invoke(TauriCommand.GetAutostartEnabled);

const setAutostartEnabled = (enabled: boolean): Promise<void> =>
  invoke(TauriCommand.SetAutostartEnabled, { enabled });

const getProvisioningConfig = (): Promise<ProvisioningConfig | null> =>
  invoke(TauriCommand.GetProvisioningConfig);

const takePendingAddInstance = (): Promise<AddInstanceEventPayload | null> =>
  invoke(TauriCommand.TakePendingAddInstance);

const getPlatformHeader = (): Promise<string> => invoke(TauriCommand.GetPlatformHeader);

const getLatestAppVersion = (): Promise<NewAppVersionInfo> =>
  invoke(TauriCommand.GetLatestAppVersion);

const startUpdate = (): Promise<void> => invoke(TauriCommand.StartUpdate);

const cancelUpdate = (): Promise<void> => invoke(TauriCommand.CancelUpdate);

const getUpdateState = (): Promise<UpdateState> => invoke(TauriCommand.GetUpdateState);

const getUpdateCapability = (): Promise<UpdateCapability> =>
  invoke(TauriCommand.GetUpdateCapability);

const takeUpdateResult = (): Promise<UpdateResult | null> =>
  invoke(TauriCommand.TakeUpdateResult);

/** Surfaces the full view on the update page. Callable from either window. */
const openUpdatePage = (): Promise<void> => invoke(TauriCommand.OpenUpdatePage);

const getUpdateWindowState = (): Promise<UpdateWindowState> =>
  invoke(TauriCommand.GetUpdateWindowState);

const restartFromUpdateWindow = (): Promise<void> =>
  invoke(TauriCommand.RestartFromUpdateWindow);

const getClientBuildVersion = (): Promise<string> =>
  invoke(TauriCommand.GetClientBuildVersion);

const openLink = (link: string): Promise<void> => invoke(TauriCommand.OpenLink, { link });

const startGlobalLogWatcher = (): Promise<void> =>
  invoke(TauriCommand.StartGlobalLogWatcher);

const stopGlobalLogWatcher = (): Promise<void> =>
  invoke(TauriCommand.StopGlobalLogWatcher);

const getAllActiveConnections = (): Promise<ActiveConnectionSummary[]> =>
  invoke(TauriCommand.AllActiveConnections);

const disconnectLocations = (locationIds: number[]): Promise<void> =>
  invoke(TauriCommand.DisconnectLocations, { locationIds });

const getPostureData = async (): Promise<unknown> => invoke(TauriCommand.GetPostureData);

const swapToFullView = async () => invoke(TauriCommand.SwapToFullView);

/** Surfaces the full view and asks it to open the Configure MFA screen. Callable from either
 *  window, which is why it goes through the backend instead of navigating. */
const initiateConfigureFactorScreen = (
  args: InitiateConfigureFactorScreenArgs,
): Promise<void> => invoke(TauriCommand.InitiateConfigureFactorScreen, args);

const swapToTray = async () => invoke(TauriCommand.SwapToTray);

const closeTrayWindow = async () => invoke(TauriCommand.CloseTrayWindow);

const closeWelcomeWindow = async () => invoke(TauriCommand.CloseWelcomeWindow);

const getSessionState = (): Promise<SessionState> => invoke(TauriCommand.GetSessionState);

const patchSessionState = (patch: SessionStatePatch): Promise<SessionState> =>
  invoke(TauriCommand.PatchSessionState, { patch });

// Enrollment

const enrollmentStart = (
  proxyUrl: string,
  token: string,
): Promise<EnrollmentStartResult> =>
  invoke(TauriCommand.EnrollmentStart, { proxyUrl, token });

const enrollmentCreateDevice = (
  sessionId: string,
  name: string,
  pubkey: string,
  privateKey: string,
): Promise<void> =>
  invoke(TauriCommand.EnrollmentCreateDevice, { sessionId, name, pubkey, privateKey });

const enrollmentActivateUser = (
  sessionId: string,
  password?: string | null,
  phoneNumber?: string | null,
): Promise<void> =>
  invoke(TauriCommand.EnrollmentActivateUser, { sessionId, password, phoneNumber });

const enrollmentRegisterMfaStart = (
  sessionId: string,
  method: MfaMethodValue,
): Promise<MfaSetupStartResult> =>
  invoke(TauriCommand.EnrollmentRegisterMfaStart, {
    sessionId,
    method: mfaToApi(method),
  });

const enrollmentRegisterMfaFinish = (
  sessionId: string,
  code: string,
  method: MfaMethodValue,
): Promise<MfaSetupFinishResult> =>
  invoke(TauriCommand.EnrollmentRegisterMfaFinish, {
    sessionId,
    code,
    method: mfaToApi(method),
  });

const enrollmentNetworkInfo = (
  sessionId: string,
  pubkey: string,
): Promise<CreateDeviceResponse> =>
  invoke(TauriCommand.EnrollmentNetworkInfo, { sessionId, pubkey });

const enrollmentFinish = (sessionId: string): Promise<void> =>
  invoke(TauriCommand.EnrollmentFinish, { sessionId });

// MFA (connect-time)

const mfaFinishCode = (
  instanceId: number,
  locationId: number,
  token: string,
  code: string,
  stepAttemptId: string | null,
): Promise<number | null> =>
  invoke(TauriCommand.MfaFinishCode, {
    instanceId,
    locationId,
    token,
    code,
    stepAttemptId,
  });

const mfaPollOpenId = (
  instanceId: number,
  locationId: number,
  token: string,
  stepAttemptId: string | null,
): Promise<string> =>
  invoke(TauriCommand.MfaPollOpenId, { instanceId, locationId, token, stepAttemptId });

const mfaConnectMobileApprove = (
  instanceId: number,
  locationId: number,
  token: string,
): Promise<string> =>
  invoke(TauriCommand.MfaConnectMobileApprove, { instanceId, locationId, token });

// Starts FIDO2 verification in the background. The result arrives as an
// MfaFido2Complete, MfaFido2StepAdvanced, or MfaFido2Error event.
const mfaFido2Pin = (
  instanceId: number,
  locationId: number,
  methods: MfaMethodValue[],
  token: string | null,
  // null where the platform collects the PIN itself, see fido2CollectsPinInApp
  pin: string | null,
): Promise<string> =>
  invoke(TauriCommand.MfaFido2Pin, { instanceId, locationId, methods, token, pin });

const cancelMfa = (taskId: string): Promise<void> =>
  invoke(TauriCommand.CancelMfa, { taskId });

const mfaBeginStep = (
  instanceId: number,
  locationId: number,
  method: MfaMethodValue,
  stepPlan: MfaMethodValue[],
  token: string | null,
): Promise<MfaBeginStepResult> =>
  invoke(TauriCommand.MfaBeginStep, {
    instanceId,
    locationId,
    method,
    stepPlan,
    token,
  });

// MFA configuration

const mfaConfigStart = (instanceId: number): Promise<MfaConfigStartResult> =>
  invoke(TauriCommand.MfaConfigStart, { instanceId });

const mfaConfigSendCode = (sessionId: string): Promise<void> =>
  invoke(TauriCommand.MfaConfigSendCode, { sessionId });

const mfaConfigAuthorize = (
  sessionId: string,
  method: MfaMethodValue,
  code: string,
): Promise<MfaConfigAuthorizeResult> =>
  invoke(TauriCommand.MfaConfigAuthorize, { sessionId, method, code });

// runs challenge, ceremony and assertion in one call, so a retry is just another call.
// emits mfa-config-fido2-touch while the key waits
const mfaConfigAuthorizeFido2 = (
  sessionId: string,
  // null where the platform collects the PIN itself, see fido2CollectsPinInApp
  pin: string | null,
): Promise<MfaConfigAuthorizeResult> =>
  invoke(TauriCommand.MfaConfigAuthorizeFido2, { sessionId, pin });

// each open of the returned page supersedes the previous OpenID attempt
const mfaConfigOidcUrl = (sessionId: string): Promise<string> =>
  invoke(TauriCommand.MfaConfigOidcUrl, { sessionId });

// long-running, resolves once the login opened from mfaConfigOidcUrl completes
const mfaConfigAuthorizeOidc = (sessionId: string): Promise<MfaConfigAuthorizeResult> =>
  invoke(TauriCommand.MfaConfigAuthorizeOidc, { sessionId });

// unlike mfaConfigCancel, the session stays usable for another method
const mfaConfigAbortAttempt = (sessionId: string): Promise<void> =>
  invoke(TauriCommand.MfaConfigAbortAttempt, { sessionId });

const mfaConfigSetupStart = (
  sessionId: string,
  method: MfaMethodValue,
): Promise<MfaSetupStartResult> =>
  invoke(TauriCommand.MfaConfigSetupStart, { sessionId, method });

const mfaConfigSetupFinish = (
  sessionId: string,
  method: MfaMethodValue,
  code: string,
): Promise<MfaSetupFinishResult> =>
  invoke(TauriCommand.MfaConfigSetupFinish, { sessionId, method, code });

// Challenge, key ceremony and attestation submit in one call, so it resolves only once the
// user has touched the key. `mfa-config-fido2-touch` is emitted while it waits.
const mfaConfigSetupFido2 = (
  sessionId: string,
  name: string,
  // null where the platform collects the PIN itself, see fido2CollectsPinInApp
  pin: string | null,
): Promise<MfaSetupFinishResult> =>
  invoke(TauriCommand.MfaConfigSetupFido2, { sessionId, name, pin });

const mfaConfigCancel = (sessionId: string): Promise<void> =>
  invoke(TauriCommand.MfaConfigCancel, { sessionId });

const startDeviceVerification = (instanceId: number): Promise<DeviceVerificationInfo> =>
  invoke(TauriCommand.StartDeviceVerification, { instanceId });

const getDeviceVerificationCode = (instanceId: number): Promise<DeviceVerificationCode> =>
  invoke(TauriCommand.GetDeviceVerificationCode, { instanceId });

const cancelDeviceVerification = (instanceId: number): Promise<void> =>
  invoke(TauriCommand.CancelDeviceVerification, { instanceId });

export const api = {
  closeWelcomeWindow,
  // Instances
  getInstances,
  deleteInstance,
  updateInstance,
  saveDeviceConfig,
  // Locations
  getLocations,
  hasAnyVisibleLocations,
  getLocationDetails,
  updateLocationRouting,
  setLocationMfaStepPlan,
  setLocationAutoConnect,
  // Connections
  connect,
  checkCanConnect,
  openSystemExtensionSettings,
  disconnect,
  getLastConnection,
  getConnectionHistory,
  getActiveConnection,
  getLocationStats,
  // Tunnels
  getTunnels,
  getTunnelDetails,
  parseTunnelConfig,
  saveTunnel,
  updateTunnel,
  deleteTunnel,
  // App config
  getAppConfig,
  setAppConfig,
  // Autostart
  getAutostartEnabled,
  setAutostartEnabled,
  // Misc
  getProvisioningConfig,
  takePendingAddInstance,
  getPlatformHeader,
  getLatestAppVersion,
  startUpdate,
  cancelUpdate,
  getUpdateState,
  getUpdateCapability,
  takeUpdateResult,
  openUpdatePage,
  getUpdateWindowState,
  restartFromUpdateWindow,
  getClientBuildVersion,
  openLink,
  startGlobalLogWatcher,
  stopGlobalLogWatcher,
  getAllActiveConnections,
  disconnectLocations,
  getPostureData,
  // Window
  swapToFullView,
  initiateConfigureFactorScreen,
  swapToTray,
  closeTrayWindow,
  // Session state
  getSessionState,
  patchSessionState,
  // Enrollment
  enrollmentStart,
  enrollmentCreateDevice,
  enrollmentActivateUser,
  enrollmentRegisterMfaStart,
  enrollmentRegisterMfaFinish,
  enrollmentNetworkInfo,
  enrollmentFinish,
  // MFA
  mfaBeginStep,
  mfaFinishCode,
  mfaPollOpenId,
  mfaConnectMobileApprove,
  mfaFido2Pin,
  cancelMfa,
  // MFA configuration
  mfaConfigStart,
  mfaConfigSendCode,
  mfaConfigAuthorize,
  mfaConfigAuthorizeFido2,
  mfaConfigOidcUrl,
  mfaConfigAuthorizeOidc,
  mfaConfigAbortAttempt,
  mfaConfigSetupStart,
  mfaConfigSetupFinish,
  mfaConfigSetupFido2,
  mfaConfigCancel,
  startDeviceVerification,
  getDeviceVerificationCode,
  cancelDeviceVerification,
};
