import './style.scss';
import { useMutation, useQuery } from '@tanstack/react-query';
import { error as logError } from '@tauri-apps/plugin-log';
import { openUrl } from '@tauri-apps/plugin-opener';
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
import { isPresent } from '../../../../../shared/utils/isPresent';
import { isStaleFailure } from '../../utils/updateProgress';
import { UpdateProgressRow } from '../UpdateProgressRow/UpdateProgressRow';
import bannerSrc from './assets/banner.png';

type Props = {
  info: NewAppVersionInfo;
};

export const UpdateAvailable = ({ info }: Props) => {
  const { data: capability } = useQuery(getUpdateCapabilityQueryOptions);

  const canInstallInPlace =
    capability?.supported === true && !capability.disabled_by_policy;
  const managed = capability?.disabled_by_policy === true;

  return (
    <div className="update-available">
      <div className="intro">
        <img
          className="banner"
          src={bannerSrc}
          alt=""
          loading="eager"
          width={716}
          height={160}
        />
        <div className="header">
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
        </div>
      </div>
      <div className="install">
        {canInstallInPlace ? (
          <InstallInPlace version={info.version} updateUrl={info.update_url} />
        ) : (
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
      </div>
      {isPresent(info.notes) && info.notes.length > 0 && (
        <>
          <Divider />
          <div className="notes">
            <Markdown>{info.notes}</Markdown>
          </div>
        </>
      )}
    </div>
  );
};

// Its own component so progress events don't re-render the release notes.
type InstallInPlaceProps = {
  version: string;
  updateUrl: string;
};

const InstallInPlace = ({ version, updateUrl }: InstallInPlaceProps) => {
  const { data: state } = useQuery(getUpdateStateQueryOptions);

  const { mutate: startUpdate, isPending } = useMutation({
    mutationFn: api.startUpdate,
    onError: (e) => {
      void logError(`Starting update failed: ${e}`);
      Snackbar.error(`Couldn't start the update: ${e}`);
    },
  });

  if (!isPresent(state) || state.phase === 'idle' || isStaleFailure(state, version)) {
    return (
      <div className="actions">
        <Button
          text="Update now"
          loading={isPending}
          onClick={() => startUpdate(version)}
        />
      </div>
    );
  }

  return (
    <>
      <UpdateProgressRow
        state={state}
        onCancel={() => void api.cancelUpdate()}
        onRetry={() => startUpdate(version)}
        retrying={isPending}
      />
      {state.phase === 'failed' && !state.retryable && (
        <div className="actions">
          <Button
            text="Download installer"
            variant={ButtonVariant.Secondary}
            iconRight={IconKind.OpenInNewWindow}
            onClick={() => openUrl(updateUrl)}
          />
        </div>
      )}
    </>
  );
};
