import './style.scss';
import { Button } from '../../../../shared/components/Button/Button';
import { ButtonVariant } from '../../../../shared/components/Button/types';
import { IconKind } from '../../../../shared/components/Icon';
import { Snackbar, SnackbarAnchor } from '../../../../shared/providers/snackbar/snackbar';
import { SnackbarVariant } from '../../../../shared/providers/snackbar/types';
import { PlaygroundCard } from '../PlaygroundCard/PlaygroundCard';
import { PlaygroundGroup } from '../PlaygroundGroup/PlaygroundGroup';

const renderVersion = () => <span>v2.2.2</span>;

type Trigger = {
  title: string;
  onClick: () => void;
};

type TriggerGroup = {
  title: string;
  triggers: Trigger[];
};

const loadingStepMs = 2_000;
const progressStepMs = 600;
const progressSteps = [0, 25, 50, 75, 100];
const persistentId = 'playground-snackbar-persistent';

const wait = (ms: number) =>
  new Promise<void>((resolve) => {
    window.setTimeout(resolve, ms);
  });

const spawnLoadingThenSuccess = async () => {
  const anchor = Snackbar.loading('Connecting to location', 'playground-loading-success');
  await wait(loadingStepMs);
  anchor.update({ variant: SnackbarVariant.Success, text: 'Connected' }, true);
};

const spawnLoadingThenError = async () => {
  const anchor = Snackbar.loading('Connecting to location', 'playground-loading-error');
  await wait(loadingStepMs);
  anchor.update(
    { variant: SnackbarVariant.Error, text: 'Connection failed', dismissible: true },
    true,
  );
};

const spawnLoadingThenDismiss = async () => {
  const anchor = Snackbar.loading('Syncing configuration', 'playground-loading-dismiss');
  await wait(loadingStepMs);
  anchor.dismiss();
};

const spawnLoadingWithProgress = async () => {
  const anchor = Snackbar.loading('Downloading 0%', 'playground-loading-progress');
  for (const step of progressSteps) {
    anchor.update({ text: `Downloading ${step}%` });
    await wait(progressStepMs);
  }
  anchor.update({ variant: SnackbarVariant.Success, text: 'Download complete' }, true);
};

const spawnPersistentThenRegular = async () => {
  Snackbar.custom({
    id: persistentId,
    variant: SnackbarVariant.Default,
    text: 'Persistent, gives way to the next one',
    persistent: true,
    dismissible: true,
  });
  await wait(loadingStepMs);
  Snackbar.success('Regular snackbar took over');
};

const groups: TriggerGroup[] = [
  {
    title: 'Variants, auto close after 5s, click to dismiss',
    triggers: [
      { title: 'Default', onClick: () => Snackbar.default('Settings saved') },
      { title: 'Success', onClick: () => Snackbar.success('Location connected') },
      { title: 'Warning', onClick: () => Snackbar.warning('Session expires soon') },
      { title: 'Error', onClick: () => Snackbar.error('Failed to connect') },
    ],
  },
  {
    title: 'Content',
    triggers: [
      {
        title: 'Custom icon',
        onClick: () => {
          Snackbar.custom({
            id: 'playground-custom-icon',
            variant: SnackbarVariant.Default,
            icon: IconKind.InfoOutlined,
            text: 'Snackbar with a custom icon',
          });
        },
      },
      {
        title: 'Action',
        onClick: () => {
          Snackbar.custom({
            id: 'playground-action',
            variant: SnackbarVariant.Default,
            text: 'Instance configuration changed',
            action: {
              text: 'Undo',
              onClick: () => Snackbar.success('Change reverted'),
            },
          });
        },
      },
      {
        title: 'Dismissible',
        onClick: () => {
          Snackbar.custom({
            id: 'playground-dismissible',
            variant: SnackbarVariant.Error,
            text: 'Close with the button, closes itself after 90s',
            dismissible: true,
          });
        },
      },
      {
        title: 'Dismissible with action',
        onClick: () => {
          Snackbar.custom({
            id: 'playground-dismissible-action',
            variant: SnackbarVariant.Success,
            text: 'New update available',
            dismissible: true,
            action: {
              text: 'Update now',
              onClick: () => {
                new SnackbarAnchor('playground-dismissible-action').dismiss();
              },
            },
          });
        },
      },
      {
        title: 'Custom render',
        onClick: () => {
          Snackbar.custom({
            id: 'playground-custom-render',
            variant: SnackbarVariant.Default,
            customRender: renderVersion,
            text: 'is ready to install',
          });
        },
      },
      {
        title: 'Long text',
        onClick: () => {
          Snackbar.error(
            'Failed to establish connection with the location because the gateway did not respond in time',
          );
        },
      },
    ],
  },
  {
    title: 'Loading, updated through the anchor',
    triggers: [
      { title: 'Loading then success', onClick: spawnLoadingThenSuccess },
      { title: 'Loading then error', onClick: spawnLoadingThenError },
      { title: 'Loading then dismiss', onClick: spawnLoadingThenDismiss },
      { title: 'Loading with progress', onClick: spawnLoadingWithProgress },
    ],
  },
  {
    title: 'Persistent, stays until dismissed',
    triggers: [
      {
        title: 'Persistent',
        onClick: () => {
          Snackbar.custom({
            id: persistentId,
            variant: SnackbarVariant.Default,
            text: 'Persistent, click to dismiss',
            persistent: true,
          });
        },
      },
      {
        title: 'Persistent dismissible',
        onClick: () => {
          Snackbar.custom({
            id: persistentId,
            variant: SnackbarVariant.Success,
            text: 'Persistent, close with the button',
            persistent: true,
            dismissible: true,
          });
        },
      },
      {
        title: 'Dismiss by id',
        onClick: () => {
          new SnackbarAnchor(persistentId).dismiss();
        },
      },
      { title: 'Persistent then regular', onClick: spawnPersistentThenRegular },
    ],
  },
  {
    title: 'Queue',
    triggers: [
      {
        title: 'Burst of three',
        onClick: () => {
          Snackbar.default('First, shown now');
          Snackbar.warning('Second, dropped');
          Snackbar.success('Third, shown after the first');
        },
      },
      { title: 'Clear all', onClick: Snackbar.clear },
    ],
  },
];

export const PlaygroundTestSnackbar = () => {
  return (
    <PlaygroundCard className="wide">
      <div className="playground-test-snackbar">
        <h3>Snackbar</h3>
        {groups.map((group) => (
          <PlaygroundGroup key={group.title} title={group.title}>
            <div className="triggers">
              {group.triggers.map((trigger) => (
                <Button
                  key={trigger.title}
                  text={trigger.title}
                  variant={ButtonVariant.Outlined}
                  onClick={trigger.onClick}
                />
              ))}
            </div>
          </PlaygroundGroup>
        ))}
      </div>
    </PlaygroundCard>
  );
};
