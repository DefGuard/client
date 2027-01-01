export const AppTheme = {
  Light: 'light',
  Dark: 'dark',
} as const;

export type AppThemeValue = (typeof AppTheme)[keyof typeof AppTheme];

export const AppTrayTheme = {
  Color: 'color',
  White: 'white',
  Black: 'black',
  Gray: 'gray',
} as const;

export type AppTrayTheme = (typeof AppTrayTheme)[keyof typeof AppTrayTheme];

export const LogLevel = {
  Off: 'OFF',
  Error: 'ERROR',
  Warn: 'WARN',
  Info: 'INFO',
  Debug: 'DEBUG',
  Trace: 'TRACE',
} as const;

export type LogLevel = (typeof LogLevel)[keyof typeof LogLevel];

export const LogSource = {
  All: 'All',
  Client: 'Client',
  Vpn: 'VPN',
} as const;

export type LogSource = (typeof LogSource)[keyof typeof LogSource];

export type LogItem = {
  // datetime UTC
  timestamp: string;
  level: LogLevel;
  target: string;
  fields: {
    message: string;
    interface_name?: string;
  };
  source: LogSource;
};

export const ClientTrafficPolicy = {
  None: 'none',
  DisableAllTraffic: 'disable_all_traffic',
  ForceAllTraffic: 'force_all_traffic',
} as const;

export type ClientTrafficPolicy =
  (typeof ClientTrafficPolicy)[keyof typeof ClientTrafficPolicy];

export const LocationMfaMode = {
  Disabled: 'disabled',
  Internal: 'internal',
  External: 'external',
} as const;

export type LocationMfaMode = (typeof LocationMfaMode)[keyof typeof LocationMfaMode];

export const MfaMethod = {
  Totp: 'totp',
  Email: 'email',
  Oidc: 'oidc',
  Biometric: 'biometric',
  MobileApprove: 'mobileapprove',
  Fido2: 'fido2',
} as const;

export type MfaMethodValue = (typeof MfaMethod)[keyof typeof MfaMethod];

export const ConnectionType = {
  Location: 'Location',
  Tunnel: 'Tunnel',
} as const;

export type ConnectionType = (typeof ConnectionType)[keyof typeof ConnectionType];

/** Typed enum for every Tauri command available on the backend. */
export const TauriCommand = {
  // Enrollment
  EnrollmentStart: 'enrollment_start',
  EnrollmentCreateDevice: 'enrollment_create_device',
  EnrollmentActivateUser: 'enrollment_activate_user',
  EnrollmentRegisterMfaStart: 'enrollment_register_mfa_start',
  EnrollmentRegisterMfaFinish: 'enrollment_register_mfa_finish',
  EnrollmentNetworkInfo: 'enrollment_network_info',
  EnrollmentFinish: 'enrollment_finish',
  // MFA
  MfaBeginStep: 'mfa_begin_step',
  MfaFinishCode: 'mfa_finish_code',
  MfaPollOpenId: 'mfa_poll_openid',
  MfaConnectMobileApprove: 'mfa_connect_mobile_approve',
  MfaFido2Pin: 'mfa_fido2_pin',
  CancelMfa: 'cancel_mfa',
  // MFA configuration
  MfaConfigStart: 'mfa_config_start',
  MfaConfigSendCode: 'mfa_config_send_code',
  MfaConfigAuthorize: 'mfa_config_authorize',
  MfaConfigAuthorizeFido2: 'mfa_config_authorize_fido2',
  MfaConfigOidcUrl: 'mfa_config_oidc_url',
  MfaConfigAuthorizeOidc: 'mfa_config_authorize_oidc',
  MfaConfigAbortAttempt: 'mfa_config_abort_attempt',
  MfaConfigSetupStart: 'mfa_config_setup_start',
  MfaConfigSetupFinish: 'mfa_config_setup_finish',
  MfaConfigSetupFido2: 'mfa_config_setup_fido2',
  MfaConfigCancel: 'mfa_config_cancel',
  // Instances
  AllInstances: 'all_instances',
  DeleteInstance: 'delete_instance',
  UpdateInstance: 'update_instance',
  SaveDeviceConfig: 'save_device_config',
  // Locations
  AllLocations: 'all_locations',
  HasAnyVisibleLocations: 'has_any_visible_locations',
  LocationInterfaceDetails: 'location_interface_details',
  UpdateLocationRouting: 'update_location_routing',
  SetLocationMfaStepPlan: 'set_location_mfa_step_plan',
  SetLocationAutoConnect: 'set_location_auto_connect',
  // Connections
  Connect: 'connect',
  CheckCanConnect: 'check_can_connect',
  OpenSystemExtensionSettings: 'open_system_extension_settings',
  Disconnect: 'disconnect',
  LastConnection: 'last_connection',
  AllConnections: 'all_connections',
  ActiveConnection: 'active_connection',
  LocationStats: 'location_stats',
  // Tunnels
  AllTunnels: 'all_tunnels',
  TunnelDetails: 'tunnel_details',
  ParseTunnelConfig: 'parse_tunnel_config',
  SaveTunnel: 'save_tunnel',
  UpdateTunnel: 'update_tunnel',
  DeleteTunnel: 'delete_tunnel',
  // App config
  GetAppConfig: 'command_get_app_config',
  SetAppConfig: 'command_set_app_config',
  // Autostart
  GetAutostartEnabled: 'get_autostart_enabled',
  SetAutostartEnabled: 'set_autostart_enabled',
  // Misc
  GetProvisioningConfig: 'get_provisioning_config',
  TakePendingAddInstance: 'take_pending_add_instance',
  GetPlatformHeader: 'get_platform_header',
  GetLatestAppVersion: 'get_latest_app_version',
  StartUpdate: 'start_update',
  CancelUpdate: 'cancel_update',
  GetUpdateState: 'get_update_state',
  GetUpdateCapability: 'get_update_capability',
  TakeUpdateResult: 'take_update_result',
  GetUpdateWindowState: 'get_update_window_state',
  RestartFromUpdateWindow: 'restart_from_update_window',
  GetClientBuildVersion: 'get_client_build_version',
  OpenLink: 'open_link',
  StartGlobalLogWatcher: 'start_global_logwatcher',
  StopGlobalLogWatcher: 'stop_global_logwatcher',
  AllActiveConnections: 'all_active_connections',
  DisconnectLocations: 'disconnect_locations',
  GetPostureData: 'get_posture_data',
  //Window
  SwapToFullView: 'swap_to_full_view',
  InitiateConfigureFactorScreen: 'initiate_configure_factor_screen',
  SwapToTray: 'swap_to_tray',
  CloseTrayWindow: 'close_tray_window',
  // Session state
  GetSessionState: 'get_session_state',
  PatchSessionState: 'patch_session_state',
  CloseWelcomeWindow: 'close_welcome_window',
  StartDeviceVerification: 'start_device_verification',
  GetDeviceVerificationCode: 'get_device_verification_code',
  CancelDeviceVerification: 'cancel_device_verification',
} as const;

export type TauriCommand = (typeof TauriCommand)[keyof typeof TauriCommand];

/** Typed enum for every Tauri event emitted by the backend. */
export const TauriEvent = {
  ConnectionChanged: 'connection-changed',
  InstanceUpdate: 'instance-update',
  LocationUpdate: 'location-update',
  AppVersionFetch: 'app-version-fetch',
  ConfigChanged: 'config-changed',
  DeadConnectionDropped: 'dead-connection-dropped',
  DeadConnectionReconnected: 'dead-connection-reconnected',
  ApplicationConfigChanged: 'application-config-changed',
  AddInstance: 'add-instance',
  MfaTrigger: 'mfa-trigger',
  ConfigureFactorsTrigger: 'configure-factors-trigger',
  VersionMismatch: 'version-mismatch',
  UuidMismatch: 'uuid-mismatch',
  GlobalLogUpdate: 'log-update-global',
  WindowSwapped: 'window-swapped',
  SessionStateChanged: 'session-state-changed',
  MfaOpenIdComplete: 'mfa-openid-complete',
  MfaOpenIdError: 'mfa-openid-error',
  MfaOpenIdStepAdvanced: 'mfa-openid-step-advanced',
  MfaMobileComplete: 'mfa-mobile-complete',
  MfaMobileError: 'mfa-mobile-error',
  MfaMobileStepAdvanced: 'mfa-mobile-step-advanced',
  MfaFido2Complete: 'mfa-fido2-complete',
  MfaFido2StepAdvanced: 'mfa-fido2-step-advanced',
  MfaFido2Error: 'mfa-fido2-error',
  MfaFido2Touch: 'mfa-fido2-touch',
  MfaConfigFido2Touch: 'mfa-config-fido2-touch',
  TunnelsDisabled: 'tunnel-disabled-by-policy',
  TunnelsEnabled: 'tunnel-enabled-by-policy',
  DeviceVerificationResolved: 'device-verification-resolved',
  DeviceVerificationError: 'device-verification-error',
  // The compact view emits this event to the full view.
  RouteConflict: 'route-conflict',
  SystemExtensionRequired: 'system-extension-required',
  UpdateStateChanged: 'update-state-changed',
  OpenUpdatePage: 'open-update-page',
  UpdateFinished: 'update-finished',
  UpdateWindowStateChanged: 'update-window-state-changed',
} as const;

export type TauriEventValue = (typeof TauriEvent)[keyof typeof TauriEvent];

/** Payload for the `dead-connection-dropped` event. Mirrors `DeadConnDroppedOut` in events.rs. */
export type DeadConnectionDroppedPayload = {
  name: string;
  con_type: ConnectionType;
  peer_alive_period: number;
};

/** Payload for the `dead-connection-reconnected` event. Mirrors `DeadConnReconnected` in events.rs. */
export type DeadConnectionReconnectedPayload = {
  name: string;
  con_type: ConnectionType;
  peer_alive_period: number;
};

/** Payload for the `add-instance` event. Mirrors `AddInstancePayload` in events.rs. */
export type AddInstanceEventPayload = {
  token: string;
  url: string;
};

/**
 * Which entry point asked for the Configure MFA screen. Defined here and nowhere else: the
 * backend passes the value through untouched, so the UI owns the set.
 */
export const ConfigureFactorsSource = {
  TrayConnect: 'tray_connect',
  TrayMfaEdit: 'tray_mfa_edit',
  FullConnect: 'full_connect',
  FullMfaEdit: 'full_mfa_edit',
  AddPage: 'add_page',
} as const;

export type ConfigureFactorsSourceValue =
  (typeof ConfigureFactorsSource)[keyof typeof ConfigureFactorsSource];

/** Payload for the `configure-factors-trigger` event. Mirrors `ConfigureFactorsPayload` in events.rs. */
export type ConfigureFactorsPayload = {
  /** Resolved by the backend, so the screen has everything it needs without a lookup of its own. */
  instance: InstanceInfo;
  /** Factors the caller already picked. Empty means the wizard asks, which is the usual case. */
  methods: MfaMethodValue[];
  source: ConfigureFactorsSourceValue;
  /** The location the request came from, so the screen can speak to what that location needs.
   *  Null when the flow was not started from a location. */
  location: LocationInfo | null;
};

export type InitiateConfigureFactorScreenArgs = {
  instanceId: number;
  methods: MfaMethodValue[];
  source: ConfigureFactorsSourceValue;
  /** The location the request came from. The backend resolves it and passes it to the screen. */
  locationId?: number;
};

/** Payload for the `tunnel-disabled-by-policy` event. Mirrors `TunnelsDisabled` in events.rs. */
export type TunnelsDisabledPayload = {
  names: string[];
};

export type ActiveConnectionSummary = {
  id: number;
  name: string;
  connection_type: ConnectionType;
};

export type AppConfig = {
  theme: AppThemeValue;
  tray_theme: AppTrayTheme;
  check_for_updates: boolean;
  log_level: LogLevel;
  /** Idle seconds before the connection is automatically dropped. */
  peer_alive_period: number;
  /** Maximum transmission unit; 0 means system default. */
  mtu: number;
  auto_start_openid_mfa: boolean;
  start_minimized: boolean;
  open_in_full_window: boolean;
};

export type AppConfigPatch = Partial<AppConfig>;

export const DeviceStatus = {
  Unverified: 'unverified',
  Verified: 'verified',
  Blocked: 'blocked',
} as const;

export type DeviceStatusValue = (typeof DeviceStatus)[keyof typeof DeviceStatus];

export type InstanceInfo = {
  id: number;
  name: string;
  /** Server-side UUID (not the SQLite row id). */
  uuid: string;
  url: string;
  proxy_url: string;
  /** True when at least one location of this instance has an active connection. */
  active: boolean;
  pubkey: string;
  client_traffic_policy: ClientTrafficPolicy;
  enterprise_enabled: boolean;
  disable_tunnels: boolean;
  openid_display_name: string | null;
  openid_provider_kind: 'custom' | 'google' | 'microsoft' | 'okta' | 'jumpcloud';
  /** Factors set up on the account, as last reported. Null when the instance predates the API. */
  mfa_configured_methods: MfaMethodValue[] | null;
  /** Null when this Core cannot configure MFA from the client. */
  mfa_capabilities: MfaCapabilities | null;
  /** Null when Core predates the report, read as configured. */
  smtp_configured: boolean | null;
  /** Null when Core predates the report, read as available. */
  openid_available: boolean | null;
  /** Null when Core predates device verification. Every connect is refused while blocked. */
  device_status: DeviceStatusValue | null;
  device_verification_available: boolean;
};

/** What Core accepts, static per Core version. Offer only what this client also drives. */
export type MfaCapabilities = {
  setup_methods: MfaMethodValue[];
  authorize_methods: MfaMethodValue[];
};

export type MfaStepMethod = {
  method: MfaMethodValue;
  configured: boolean;
};

export type MfaStep = {
  methods: MfaStepMethod[];
};

export type LocationInfo = {
  id: number;
  instance_id: number;
  name: string;
  address: string;
  endpoint: string;
  active: boolean;
  route_all_traffic: boolean;
  connection_type: ConnectionType;
  pubkey: string;
  network_id: number;
  location_mfa_mode: LocationMfaMode;
  mfa_method?: MfaMethodValue;
  posture_check_required: boolean;
  mfa_steps: MfaStep[];
  mfa_step_plan: MfaMethodValue[];
  auto_connect: boolean;
  auto_connect_blocked: AutoConnectBlockValue | null;
  /** Effective under the instance's traffic policy, unlike `route_all_traffic`. */
  routes_all_traffic: boolean;
};

export const AutoConnectBlock = {
  Mfa: 'mfa',
  ServiceLocation: 'service_location',
  AllTrafficTaken: 'all_traffic_taken',
} as const;

export type AutoConnectBlockValue =
  (typeof AutoConnectBlock)[keyof typeof AutoConnectBlock];

export type LocationStats = {
  collected_at: number;
  download: number;
  upload: number;
};

export type Connection = {
  id: number;
  location_id: number;
  connected_from: string;
  start: string;
  end: string;
  upload?: number;
  download?: number;
};

export type TunnelInfo = {
  id?: number;
  name: string;
  address: string;
  endpoint: string;
  route_all_traffic: boolean;
  active: boolean;
  connection_type: ConnectionType;
  instance_id: number;
  network_id: number;
  pubkey: string;
  prvkey: string;
  server_pubkey: string;
  preshared_key?: string;
  allowed_ips?: string;
  dns?: string;
  persistent_keep_alive: number;
  pre_up?: string;
  post_up?: string;
  pre_down?: string;
  post_down?: string;
};

export type LocationDetails = {
  location_id: number;
  name: string;
  pubkey: string;
  address: string;
  dns?: string;
  listen_port: number;
  peer_pubkey: string;
  peer_endpoint: string;
  allowed_ips: string;
  persistent_keepalive_interval?: number;
  last_handshake?: number;
  mfa_method?: MfaMethodValue;
};

export type NewAppVersionInfo = {
  version: string;
  release_date: string;
  release_notes_url: string;
  update_url: string;
  summary?: string | null;
  notes?: string | null;
  update_available: boolean;
};

/** Mirrors `ActiveStage` in src-tauri/src/updater/mod.rs. */
export type ActiveUpdateStage =
  | { stage: 'checking' }
  | { stage: 'downloading'; version: string; downloaded: number; total: number | null }
  | { stage: 'verifying'; version: string }
  | { stage: 'installing'; version: string };

/** Mirrors `UpdateState` in src-tauri/src/updater/mod.rs. */
export type UpdateState =
  | { phase: 'idle' }
  | ({ phase: 'active' } & ActiveUpdateStage)
  | { phase: 'failed'; version: string; message: string; retryable: boolean };

/** Mirrors `UpdateWindowState` in src-tauri/src/updater/windows/update_window.rs. */
export type UpdateWindowState = 'in_progress' | 'failed';

export type UpdateCapability = {
  supported: boolean;
  disabled_by_policy: boolean;
};

export type UpdateResult = {
  version: string;
  succeeded: boolean;
  message: string;
};

export type ProvisioningConfig = {
  enrollment_token: string;
  enrollment_url: string;
};

export type Device = {
  id: number;
  name: string;
  pubkey: string;
  privateKey?: string;
  user_id: number;
  created_at: number;
};

export type DeviceConfig = {
  network_id: number;
  network_name: string;
  config: string;
};

export type CreateDeviceResponse = {
  device: Device;
  configs: DeviceConfig[];
  instance: InstanceInfo;
};

export type SaveDeviceConfigResponse = {
  instance: InstanceInfo;
  locations: LocationInfo[];
};

export type ConnectionArgs = {
  locationId: number;
  connectionType: ConnectionType;
};

export type RoutingArgs = {
  locationId: number;
  connectionType: ConnectionType;
  routeAllTraffic?: boolean;
};

export type StatsArgs = {
  locationId: number;
  connectionType: ConnectionType;
  from?: string;
};

export type LocationDetailsArgs = {
  locationId: number;
  connectionType: ConnectionType;
};

export type TunnelRequest = {
  name: string;
  pubkey: string;
  prvkey: string;
  address: string;
  server_pubkey: string;
  preshared_key?: string;
  allowed_ips?: string;
  endpoint: string;
  dns?: string;
  persistent_keep_alive: number;
  route_all_traffic: boolean;
  pre_up?: string;
  post_up?: string;
  pre_down?: string;
  post_down?: string;
};

export type UpdateTunnelRequest = TunnelRequest & {
  id: number;
  preshared_key?: string;
  route_all_traffic: boolean;
};

export type SaveConfigArgs = {
  privateKey: string;
  response: CreateDeviceResponse;
};

export type UpdateInstanceArgs = {
  instanceId: number;
  response: CreateDeviceResponse;
};

export type SetLocationMfaStepPlanArgs = {
  locationId: number;
  mfaStepPlan: MfaMethodValue[];
};

export type SetLocationAutoConnectArgs = {
  locationId: number;
  autoConnect: boolean;
};

export type AutoConnectDisabled = boolean;

export type OverviewViewSelection = {
  kind: 'instance' | 'tunnel';
  id: number;
};

export type SessionState = {
  view_selection: OverviewViewSelection | null;
  connection_mfa_method: Record<string, MfaMethodValue | undefined>;
};

export type SessionStatePatch = Partial<SessionState>;

/** User information returned by enrollment_start.
 *
 * Mirrors `InitialUserInfo` from `client_types.proto`. */
export type EnrollmentUserInfo = {
  first_name: string;
  last_name: string;
  login: string;
  email: string;
  phone_number: string | null;
  is_active: boolean;
  device_names: string[];
  enrolled: boolean;
  is_admin: boolean;
  password_management_disabled: boolean;
};

/** Administrator information returned by enrollment_start.
 *
 * Mirrors `AdminInfo` from `client_types.proto`. */
export type EnrollmentAdminInfo = {
  name: string;
  phone_number: string | null;
  email: string;
};

/** Enrollment settings returned by enrollment_start.
 *
 * Mirrors `EnrollmentSettings` from `client_types.proto`. */
export type EnrollmentSettings = {
  vpn_setup_optional: boolean;
  only_client_activation: boolean;
  admin_device_management: boolean;
  smtp_configured: boolean;
  mfa_required: boolean;
};

/** Instance info returned by enrollment_start.
 *
 * Mirrors `InstanceInfo` from `client_types.proto`. */
export type EnrollmentInstanceInfo = {
  id: string;
  name: string;
  url: string;
  proxy_url: string;
  username: string;
  enterprise_enabled: boolean;
  openid_display_name: string | null;
};

/** Full result from the enrollment_start Tauri command. */
export type EnrollmentStartResult = {
  session_id: string;
  user: EnrollmentUserInfo;
  admin: EnrollmentAdminInfo;
  settings: EnrollmentSettings;
  instance: EnrollmentInstanceInfo;
  deadline_timestamp: number;
  final_page_content: string;
};

/** Result from enrollment_register_mfa_start and mfa_config_setup_start. */
export type MfaSetupStartResult = {
  totp_secret: string | null;
};

/** Result from enrollment_register_mfa_finish and mfa_config_setup_finish. Core issues recovery
 *  codes for the first factor only, so an empty list is an ordinary success. */
export type MfaSetupFinishResult = {
  recovery_codes: string[];
};

/** Result from mfa_config_start. `available_methods` holds only factors that can authorize,
 *  `configured_methods` every factor Core reported, whether or not it can authorize. */
export type MfaConfigStartResult = {
  session_id: string;
  available_methods: MfaMethodValue[];
  configured_methods: MfaMethodValue[];
  email_fallback: boolean;
  deadline_timestamp: number;
};

/** Result from mfa_config_authorize. `recovery_codes` is filled only by the email fallback,
 *  where verifying the code also enables the email factor. */
export type MfaConfigAuthorizeResult = {
  deadline_timestamp: number;
  recovery_codes: string[];
};

/** Result from mfa_begin_step Tauri command. */
export type MfaBeginStepResult = {
  token: string;
  challenge: string | null;
  stepAttemptId: string | null;
  credentialIds: string[];
};

/** Payload for mfa-openid-error / mfa-mobile-error events. */
export type MfaErrorPayload = {
  error: string;
};

/** Payload for mfa-openid-step-advanced / mfa-mobile-step-advanced events. */
export type MfaStepAdvancedPayload = {
  nextStep: number;
};

/** Payload for the FIDO2 step-advanced event, including the session token. */
export type MfaFido2StepAdvancedPayload = {
  nextStep: number;
  token: string;
};

/** `network`: the request could not be sent, most likely a bad URL.
 *  `unauthorized`: the server responded 401, the token is invalid.
 *  `server`: any other failure response. */
export type EnrollmentErrorKind = 'network' | 'unauthorized' | 'server';

export type AddInstanceRequest = { url: string; token: string; name: string };

export type AddInstanceErrorKind = EnrollmentErrorKind | 'name_taken';

export type AddInstanceResult = {
  startResponse?: EnrollmentStartResult;
  session_id?: string;
  /** The instance is already saved with its device, do not create another one. */
  deviceExists?: boolean;
  error?: string;
  errorKind?: AddInstanceErrorKind;
};

export type UpdateInstanceRequest = { instanceId: number; url: string; token: string };

export type UpdateInstanceResult = {
  startResponse?: EnrollmentStartResult;
  session_id?: string;
  error?: string;
  errorKind?: EnrollmentErrorKind;
};

/** 'unknown' is an outcome from a newer Core, wait on it like 'pending'. */
export type DeviceVerificationOutcome =
  'pending' | 'verified' | 'blocked' | 'cancelled' | 'expired' | 'unknown';

export type DeviceVerificationCode = {
  code: string;
  /** Seconds, ask for a new code when it runs out. */
  expires_in: number;
};

export type DeviceVerificationInfo = {
  session_id: number;
  digits: number;
  /** Seconds. */
  period: number;
  /** Unix timestamp in seconds. */
  expires_at: number;
  code: DeviceVerificationCode;
};

/** Commands reject with it as a JSON string, see parseDeviceVerificationError. */
export type DeviceVerificationError =
  | { type: 'network'; message: string }
  | { type: 'license_required' }
  /** The device was removed or enrolled again. */
  | { type: 'device_token_invalid' }
  | { type: 'user_inactive' }
  | { type: 'device_blocked' }
  /** The session is gone, start a new one. */
  | { type: 'session_not_found' }
  | { type: 'unsupported_algorithm' }
  | { type: 'invalid_response'; message: string }
  | { type: 'proxy'; status: number; message: string }
  | { type: 'cancelled' }
  /** Codes are asked for after the session ended, it carries the outcome the event had. */
  | { type: 'resolved'; outcome: DeviceVerificationOutcome; resolved_at: number | null }
  | { type: 'other'; message: string };

export type DeviceVerificationResolvedPayload = {
  instance_id: number;
  session_id: number;
  outcome: DeviceVerificationOutcome;
  /** Unix timestamp in seconds, set only for an administrator decision. */
  resolved_at: number | null;
};

export type DeviceVerificationErrorPayload = {
  instance_id: number;
  session_id: number;
  error: DeviceVerificationError;
};
