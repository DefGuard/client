import './style.scss';
import { type CSSProperties, useMemo, useState } from 'react';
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
import { useWidestPercentWidth } from './hooks/useWidestPercentWidth';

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
  if (state.stage === 'failed') {
    return <FailedRow state={state} onRetry={onRetry} retrying={retrying} />;
  }
  return <ActiveRow state={state} onCancel={onCancel} />;
};

type ActiveRowProps = {
  state: ActiveUpdateState;
  onCancel: () => void;
};

const ActiveRow = ({ state, onCancel }: ActiveRowProps) => {
  const [valueElement, setValueElement] = useState<HTMLParagraphElement | null>(null);
  const valueWidth = useWidestPercentWidth(valueElement);
  const value = useMemo(() => progressValue(state), [state]);
  const canCancel = state.stage !== 'installing';

  const style = useMemo((): CSSProperties => {
    const res: Record<string, string> = {};
    if (isPresent(valueWidth)) res['--value-width'] = `${valueWidth}px`;
    return res as CSSProperties;
  }, [valueWidth]);

  return (
    <div className="update-progress-row" data-testid="update-progress" style={style}>
      <p className="label">{progressLabel(state)}</p>
      <div className="progress">
        <ProgressBar value={value} />
        {isPresent(value) && (
          <p className="value" ref={setValueElement}>
            {`${Math.round(value * 100)}%`}
          </p>
        )}
      </div>
      <IconButton
        variant={IconButtonVariant.Small}
        icon="close"
        disabled={!canCancel}
        onClick={() => {
          if (canCancel) onCancel();
        }}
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
          disabled={retrying}
          onClick={onRetry}
        />
      )}
    </div>
  );
};
