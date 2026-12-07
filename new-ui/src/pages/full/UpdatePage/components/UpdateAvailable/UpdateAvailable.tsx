import './style.scss';
import { useMutation, useQuery } from '@tanstack/react-query';
import { error as logError } from '@tauri-apps/plugin-log';
import { openUrl } from '@tauri-apps/plugin-opener';
import { platform } from '@tauri-apps/plugin-os';
import Markdown from 'react-markdown';
import { Button } from '../../../../../shared/components/Button/Button';
import { ButtonVariant } from '../../../../../shared/components/Button/types';
import { Divider } from '../../../../../shared/components/Divider/Divider';
import { IconKind } from '../../../../../shared/components/Icon';
import { Snackbar } from '../../../../../shared/providers/snackbar/snackbar';
import { api } from '../../../../../shared/rust-api/api';
import {
  getUpdateCapabilityQueryOptions,
  getUpdateStateQueryOptions,
} from '../../../../../shared/rust-api/query';
import type { NewAppVersionInfo } from '../../../../../shared/rust-api/types';
import { ThemeSpacing } from '../../../../../shared/types';
import { isPresent } from '../../../../../shared/utils/isPresent';
import { isActiveUpdate } from '../../utils/updateProgress';
import { UpdateProgressRow } from '../UpdateProgressRow/UpdateProgressRow';

// The Windows service installs updates itself, elsewhere the user installs them manually.
const isWindows = platform() === 'windows';

type Props = {
  info: NewAppVersionInfo;
};

export const UpdateAvailable = ({ info }: Props) => {
  const { data: capability } = useQuery({
    ...getUpdateCapabilityQueryOptions,
    enabled: isWindows,
  });
  const { data: state } = useQuery({ ...getUpdateStateQueryOptions, enabled: isWindows });

  const { mutate: startUpdate, isPending } = useMutation({
    mutationFn: api.startUpdate,
    onError: (e) => {
      void logError(`Starting update failed: ${e}`);
      Snackbar.error(`Couldn't start the update: ${e}`);
    },
  });

  const canInstallInPlace =
    isWindows && capability?.supported === true && !capability.disabled_by_policy;
  const managed = isWindows && capability?.disabled_by_policy === true;
  const failed = state?.stage === 'failed';

  return (
    <div className="update-available">
      <p className="title">Defguard {info.version} is available.</p>
      <p className="description">
        {isPresent(info.summary) && `${info.summary} `}
        <button
          type="button"
          className="link"
          onClick={() => openUrl(info.release_notes_url)}
        >
          Read in blog
        </button>
      </p>
      {canInstallInPlace && (isActiveUpdate(state) || state?.stage === 'failed') && (
        <UpdateProgressRow
          state={state}
          onCancel={() => void api.cancelUpdate()}
          onRetry={() => startUpdate()}
          retrying={isPending}
        />
      )}
      {canInstallInPlace && !isActiveUpdate(state) && !failed && (
        <div className="actions">
          <Button text="Update now" loading={isPending} onClick={() => startUpdate()} />
        </div>
      )}
      {canInstallInPlace && failed && !state.retryable && (
        <div className="actions">
          <Button
            text="Download installer"
            variant={ButtonVariant.Secondary}
            iconRight={IconKind.OpenInNewWindow}
            onClick={() => openUrl(info.update_url)}
          />
        </div>
      )}
      {!canInstallInPlace && (
        <div className="actions">
          <Button
            text={managed ? 'Download installer' : 'Update now'}
            iconRight={IconKind.OpenInNewWindow}
            onClick={() => openUrl(info.update_url)}
          />
        </div>
      )}
      {canInstallInPlace && (
        <p className="note">
          Your VPN connection will be temporarily disconnected during the updating
          process. Once the update is complete, the application will restart
          automatically.
        </p>
      )}
      {managed && (
        <p className="note">Updates on this device are managed by your organization.</p>
      )}
      {isPresent(info.notes) && (
        <>
          <Divider spacing={ThemeSpacing.Xl2} />
          <div className="notes">
            <Markdown>{info.notes}</Markdown>
          </div>
        </>
      )}
    </div>
  );
};
