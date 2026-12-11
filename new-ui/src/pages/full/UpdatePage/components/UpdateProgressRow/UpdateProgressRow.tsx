import './style.scss';
import { IconButton } from '../../../../../shared/components/IconButton/IconButton';
import { IconButtonVariant } from '../../../../../shared/components/IconButton/types';
import { ProgressBar } from '../../../../../shared/components/ProgressBar/ProgressBar';
import { isPresent } from '../../../../../shared/utils/isPresent';
import {
  type ActiveUpdateState,
  type FailedUpdateState,
  failureMessage,
  progressLabel,
  progressValue,
} from '../../utils/updateProgress';

type Props = {
  state: ActiveUpdateState | FailedUpdateState;
  onCancel: () => void;
  onRetry: () => void;
  retrying?: boolean;
};

export const UpdateProgressRow = ({
  state,
  onCancel,
  onRetry,
  retrying = false,
}: Props) => {
  if (state.phase === 'failed') {
    return <FailedRow state={state} onRetry={onRetry} retrying={retrying} />;
  }
  return <ActiveRow state={state} onCancel={onCancel} />;
};

type ActiveRowProps = {
  state: ActiveUpdateState;
  onCancel: () => void;
};

const ActiveRow = ({ state, onCancel }: ActiveRowProps) => {
  const value = progressValue(state);
  const canCancel = state.stage !== 'installing';

  return (
    <div className="update-progress-row" data-testid="update-progress">
      <p className="label">{progressLabel(state)}</p>
      <div className="progress">
        <ProgressBar value={value} />
        {isPresent(value) && (
          <div className="value">
            <p className="placeholder">100%</p>
            <p>{`${Math.round(value * 100)}%`}</p>
          </div>
        )}
      </div>
      <IconButton
        variant={IconButtonVariant.Small}
        icon="close"
        label="Cancel update"
        disabled={!canCancel}
        onClick={onCancel}
      />
    </div>
  );
};

type FailedRowProps = {
  state: FailedUpdateState;
  onRetry: () => void;
  retrying: boolean;
};

const FailedRow = ({ state, onRetry, retrying }: FailedRowProps) => {
  return (
    <div className="update-progress-row" data-testid="update-failed">
      <p className="label">An error occurred during upload.</p>
      <p className="error" title={state.message}>
        {failureMessage(state)}
      </p>
      {state.retryable && (
        <IconButton
          variant={IconButtonVariant.Small}
          icon="refresh"
          label="Retry update"
          disabled={retrying}
          onClick={onRetry}
        />
      )}
    </div>
  );
};
