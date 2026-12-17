import { render, waitFor } from '@testing-library/react';
import { describe, expect, it } from 'vitest';
import { ConnectButton } from './ConnectButton';

const spinner = (container: HTMLElement) => container.querySelector('.loader-spinner');
const noop = () => {};

describe('ConnectButton loading spinner', () => {
  it('is not mounted while idle', () => {
    const { container } = render(<ConnectButton active={false} onClick={noop} />);
    expect(spinner(container)).toBeNull();
  });

  it('is mounted while loading', () => {
    const { container } = render(<ConnectButton active={false} onClick={noop} loading />);
    expect(spinner(container)).not.toBeNull();
  });

  it('unmounts after loading ends', async () => {
    const { container, rerender } = render(
      <ConnectButton active={false} onClick={noop} loading />,
    );
    rerender(<ConnectButton active onClick={noop} />);
    await waitFor(() => expect(spinner(container)).toBeNull());
  });
});
