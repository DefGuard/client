import './style.scss';
import type { MouseEventHandler } from 'react';

type Props = {
  onClick: MouseEventHandler<HTMLButtonElement>;
  testId?: string;
};

export const WindowHeaderUpdateButton = ({ onClick, testId }: Props) => {
  return (
    <button
      type="button"
      className="window-header-update-button"
      data-testid={testId}
      onClick={onClick}
    >
      <span className="text">Update</span>
    </button>
  );
};
