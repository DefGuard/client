import './style.scss';
import { useMemo } from 'react';
import { IconButton } from '../../../../../shared/components/IconButton/IconButton';
import { IconButtonVariant } from '../../../../../shared/components/IconButton/types';
import { ProgressBar } from '../../../../../shared/components/ProgressBar/ProgressBar';
import { isPresent } from '../../../../../shared/utils/isPresent';
import {
  type ActiveUpdateState,
  progressLabel,
  progressValue,
} from '../../utils/updateProgress';

type Props = {
  state: ActiveUpdateState;
  onCancel: () => void;
};

export const UpdateProgressRow = ({ state, onCancel }: Props) => {
  const value = useMemo(() => progressValue(state), [state]);
  const canCancel = state.stage !== 'installing';

  return (
    <div className="update-progress-row" data-testid="update-progress">
      <p className="label">{progressLabel(state)}</p>
      <ProgressBar value={value} />
      <p className="value">{isPresent(value) ? `${Math.round(value * 100)}%` : ''}</p>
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
