import './style.scss';
import clsx from 'clsx';
import { Icon } from '../Icon/Icon';
import { type IconButtonProps, IconButtonVariant } from './types';

export const IconButton = ({
  icon,
  ref,
  iconRotation,
  className,
  variant = IconButtonVariant.Big,
  disabled = false,
  label,
  onClick,
}: IconButtonProps) => {
  return (
    <button
      type="button"
      ref={ref}
      className={clsx('icon-button', className, `variant-${variant}`, { disabled })}
      disabled={disabled}
      aria-label={label}
      onClick={onClick}
    >
      <Icon icon={icon} rotationDirection={iconRotation} />
    </button>
  );
};
