import './style.scss';
import type { MouseEventHandler, Ref } from 'react';

type Props = {
  onClick: MouseEventHandler<HTMLButtonElement>;
  testId?: string;
  ref?: Ref<HTMLButtonElement>;
};

export const WindowHeaderUpdateButton = ({ onClick, testId, ref }: Props) => {
  return (
    <button
      type="button"
      className="window-header-update-button"
      data-testid={testId}
      ref={ref}
      onClick={onClick}
    >
      <span className="text">Update</span>
    </button>
  );
};
