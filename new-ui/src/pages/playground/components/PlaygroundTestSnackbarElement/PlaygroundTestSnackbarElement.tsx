import './style.scss';
import { IconKind } from '../../../../shared/components/Icon';
import { SnackbarElement } from '../../../../shared/providers/snackbar/SnackbarElement/SnackbarElement';
import {
  type SnackbarConfig,
  SnackbarVariant,
} from '../../../../shared/providers/snackbar/types';
import { PlaygroundCard } from '../PlaygroundCard/PlaygroundCard';
import { PlaygroundGroup } from '../PlaygroundGroup/PlaygroundGroup';

const renderVersion = () => <span>v2.2.2</span>;

type PreviewItem = {
  key: string;
  config: SnackbarConfig;
};

type PreviewGroup = {
  title: string;
  items: PreviewItem[];
};

const noop = () => {};

const groups: PreviewGroup[] = [
  {
    title: 'Variants',
    items: [
      {
        key: 'default',
        config: { variant: SnackbarVariant.Default, text: 'Settings saved' },
      },
      {
        key: 'success',
        config: { variant: SnackbarVariant.Success, text: 'Location connected' },
      },
      {
        key: 'warning',
        config: { variant: SnackbarVariant.Warning, text: 'Session expires soon' },
      },
      {
        key: 'error',
        config: { variant: SnackbarVariant.Error, text: 'Failed to connect' },
      },
      {
        key: 'loading',
        config: { variant: SnackbarVariant.Loading, text: 'Connecting to location' },
      },
    ],
  },
  {
    title: 'Custom icons',
    items: [
      {
        key: 'info',
        config: {
          variant: SnackbarVariant.Default,
          icon: IconKind.InfoOutlined,
          text: 'Configuration synced in the background',
        },
      },
      {
        key: 'notification',
        config: {
          variant: SnackbarVariant.Default,
          icon: IconKind.Notification,
          text: 'New message from administrator',
        },
      },
      {
        key: 'sync',
        config: {
          variant: SnackbarVariant.Default,
          icon: IconKind.Sync,
          text: 'Instance configuration updated',
        },
      },
      {
        key: 'download',
        config: {
          variant: SnackbarVariant.Success,
          icon: IconKind.Download,
          text: 'Update downloaded',
        },
      },
      {
        key: 'lock',
        config: {
          variant: SnackbarVariant.Success,
          icon: IconKind.LockClosed,
          text: 'MFA session established',
        },
      },
      {
        key: 'attention',
        config: {
          variant: SnackbarVariant.Warning,
          icon: IconKind.AttentionFilled,
          text: 'Session expires soon',
        },
      },
      {
        key: 'globe-blocked',
        config: {
          variant: SnackbarVariant.Error,
          icon: IconKind.GlobeBlocked,
          text: 'Gateway unreachable',
        },
      },
      {
        key: 'service-unavailable',
        config: {
          variant: SnackbarVariant.Error,
          icon: IconKind.ServiceUnavailable,
          text: 'Service unavailable',
        },
      },
    ],
  },
  {
    title: 'Action',
    items: [
      {
        key: 'default',
        config: {
          variant: SnackbarVariant.Default,
          text: 'Instance removed',
          action: { text: 'Undo' },
        },
      },
      {
        key: 'success',
        config: {
          variant: SnackbarVariant.Success,
          text: 'New update available',
          action: { text: 'Update now' },
        },
      },
      {
        key: 'error',
        config: {
          variant: SnackbarVariant.Error,
          text: 'Connection failed',
          action: { text: 'Retry' },
        },
      },
    ],
  },
  {
    title: 'Dismissible',
    items: [
      {
        key: 'default',
        config: {
          variant: SnackbarVariant.Default,
          text: 'Settings saved',
          dismissible: true,
        },
      },
      {
        key: 'success',
        config: {
          variant: SnackbarVariant.Success,
          text: 'Location connected',
          dismissible: true,
        },
      },
      {
        key: 'warning',
        config: {
          variant: SnackbarVariant.Warning,
          text: 'Session expires soon',
          dismissible: true,
        },
      },
      {
        key: 'error',
        config: {
          variant: SnackbarVariant.Error,
          text: 'Failed to connect',
          dismissible: true,
        },
      },
      {
        key: 'loading',
        config: {
          variant: SnackbarVariant.Loading,
          text: 'Connecting to location',
          dismissible: true,
        },
      },
    ],
  },
  {
    title: 'Dismissible with action',
    items: [
      {
        key: 'success',
        config: {
          variant: SnackbarVariant.Success,
          text: 'New update available',
          dismissible: true,
          action: { text: 'Update now' },
        },
      },
      {
        key: 'error',
        config: {
          variant: SnackbarVariant.Error,
          icon: IconKind.GlobeBlocked,
          text: 'Gateway unreachable',
          dismissible: true,
          action: { text: 'Retry' },
        },
      },
    ],
  },
  {
    title: 'Custom render',
    items: [
      {
        key: 'default',
        config: {
          variant: SnackbarVariant.Default,
          customRender: renderVersion,
          text: 'is ready to install',
        },
      },
      {
        key: 'success',
        config: {
          variant: SnackbarVariant.Success,
          customRender: renderVersion,
          text: 'installed',
        },
      },
      {
        key: 'error',
        config: {
          variant: SnackbarVariant.Error,
          customRender: renderVersion,
          text: 'failed to install',
          dismissible: true,
        },
      },
    ],
  },
];

export const PlaygroundTestSnackbarElement = () => {
  return (
    <PlaygroundCard className="wide">
      <div className="playground-test-snackbar-element">
        <h3>SnackbarElement</h3>
        {groups.map((group) => (
          <PlaygroundGroup key={group.title} title={group.title}>
            <div className="list">
              {group.items.map((item) => (
                <SnackbarElement
                  key={item.key}
                  data={item.config}
                  onClose={noop}
                  onExitAnimationEnd={noop}
                />
              ))}
            </div>
          </PlaygroundGroup>
        ))}
      </div>
    </PlaygroundCard>
  );
};
