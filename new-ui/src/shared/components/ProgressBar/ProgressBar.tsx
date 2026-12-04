import './style.scss';
import clsx from 'clsx';
import { type CSSProperties, useMemo } from 'react';
import { clampProgress } from './helpers';

type Props = {
  // 0 to 1, null while the total is unknown
  value: number | null;
  testId?: string;
  className?: string;
};

export const ProgressBar = ({ value, testId, className }: Props) => {
  const progress = useMemo(() => clampProgress(value), [value]);
  const indeterminate = progress === null;

  const style = useMemo(
    (): CSSProperties => ({ '--progress': progress ?? 0 }) as CSSProperties,
    [progress],
  );

  return (
    <div
      className={clsx('progress-bar', className, { indeterminate })}
      role="progressbar"
      aria-valuemin={0}
      aria-valuemax={100}
      aria-valuenow={indeterminate ? undefined : Math.round(progress * 100)}
      data-testid={testId}
      style={style}
    >
      <div className="fill"></div>
    </div>
  );
};
