import './style.scss';
import clsx from 'clsx';
import type { CSSProperties } from 'react';
import { clampProgress } from './helpers';

type Props = {
  // 0 to 1, null while the total is unknown
  value: number | null;
};

export const ProgressBar = ({ value }: Props) => {
  const progress = clampProgress(value);
  const indeterminate = progress === null;

  return (
    <div
      className={clsx('progress-bar', { indeterminate })}
      role="progressbar"
      aria-valuemin={0}
      aria-valuemax={100}
      aria-valuenow={indeterminate ? undefined : Math.round(progress * 100)}
      style={{ '--progress': progress ?? 0 } as CSSProperties}
    >
      <div className="fill"></div>
    </div>
  );
};
