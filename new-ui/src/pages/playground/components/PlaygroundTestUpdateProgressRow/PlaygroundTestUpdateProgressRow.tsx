import './style.scss';
import { UpdateProgressRow } from '../../../full/UpdatePage/components/UpdateProgressRow/UpdateProgressRow';
import type {
  ActiveUpdateState,
  FailedUpdateState,
} from '../../../full/UpdatePage/utils/updateProgress';
import { PlaygroundCard } from '../PlaygroundCard/PlaygroundCard';
import { PlaygroundGroup } from '../PlaygroundGroup/PlaygroundGroup';

type Variant = {
  title: string;
  state: ActiveUpdateState | FailedUpdateState;
};

const version = '2.2.2';
const totalBytes = 80_000_000;
const downloadedFractions = [0, 0.1, 0.5, 1];

const variants: Variant[] = [
  { title: 'Checking', state: { phase: 'active', stage: 'checking' } },
  {
    title: 'Downloading, size unknown',
    state: { phase: 'active', stage: 'downloading', version, downloaded: 0, total: null },
  },
  ...downloadedFractions.map(
    (fraction): Variant => ({
      title: `Downloading ${Math.round(fraction * 100)}%`,
      state: {
        phase: 'active',
        stage: 'downloading',
        version,
        downloaded: Math.round(totalBytes * fraction),
        total: totalBytes,
      },
    }),
  ),
  { title: 'Verifying', state: { phase: 'active', stage: 'verifying', version } },
  {
    title: 'Installing, cancel disabled',
    state: { phase: 'active', stage: 'installing', version },
  },
  {
    title: 'Failed, retryable',
    state: {
      phase: 'failed',
      version,
      message: 'download failed: error sending request',
      retryable: true,
    },
  },
  {
    title: 'Failed, final',
    state: {
      phase: 'failed',
      version,
      message: 'installer signature rejected: signer certificate not found',
      retryable: false,
    },
  },
];

export const PlaygroundTestUpdateProgressRow = () => {
  return (
    <PlaygroundCard className="wide">
      <div className="playground-test-update-progress-row">
        <h3>UpdateProgressRow</h3>
        {variants.map((variant) => (
          <PlaygroundGroup key={variant.title} title={variant.title}>
            <UpdateProgressRow
              state={variant.state}
              onCancel={() => {}}
              onRetry={() => {}}
            />
          </PlaygroundGroup>
        ))}
      </div>
    </PlaygroundCard>
  );
};
