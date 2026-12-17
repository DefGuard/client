import { render, waitFor } from '@testing-library/react';
import { describe, expect, it } from 'vitest';
import { Button } from './Button';

const spinner = (container: HTMLElement) => container.querySelector('.loader-spinner');

describe('Button loading spinner', () => {
  it('is not mounted while idle', () => {
    const { container } = render(<Button text="Save" />);
    expect(spinner(container)).toBeNull();
  });

  it('is mounted while loading', () => {
    const { container } = render(<Button text="Save" loading />);
    expect(spinner(container)).not.toBeNull();
  });

  it('is not mounted when loading but disabled', () => {
    const { container } = render(<Button text="Save" loading disabled />);
    expect(spinner(container)).toBeNull();
  });

  it('unmounts after loading ends', async () => {
    const { container, rerender } = render(<Button text="Save" loading />);
    rerender(<Button text="Save" />);
    await waitFor(() => expect(spinner(container)).toBeNull());
  });
});
