import './style.scss';
import clsx from 'clsx';
import type { PropsWithChildren } from 'react';

type Props = PropsWithChildren<{
  className?: string;
}>;

export const PlaygroundCard = ({ children, className }: Props) => {
  return <div className={clsx('playground-card', className)}>{children}</div>;
};
