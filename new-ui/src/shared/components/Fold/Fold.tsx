import './style.scss';
import clsx from 'clsx';
import type { HTMLAttributes, PropsWithChildren, Ref } from 'react';

export const Fold = ({
  ref,
  className,
  children,
  open,
  contentClassName,
  ...rest
}: {
  open: boolean;
  ref?: Ref<HTMLDivElement>;
  contentClassName?: string;
} & PropsWithChildren &
  HTMLAttributes<HTMLDivElement>) => {
  return (
    <div
      ref={ref}
      {...rest}
      className={clsx('fold', className, {
        folded: !open,
      })}
    >
      {/* clipping alone leaves hidden controls reachable by keyboard */}
      <div className={clsx('fold-content', contentClassName)} inert={!open}>
        {children}
      </div>
    </div>
  );
};
