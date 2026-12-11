import { fireEvent, render, screen } from '@testing-library/react';
import { describe, expect, it, vi } from 'vitest';
import { IconButton } from './IconButton';
import { IconButtonVariant } from './types';

describe('IconButton', () => {
  it('is a focusable native button named by its label', () => {
    const onClick = vi.fn();
    render(
      <IconButton
        variant={IconButtonVariant.Small}
        icon="close"
        label="Cancel update"
        onClick={onClick}
      />,
    );
    const button = screen.getByRole('button', { name: 'Cancel update' });
    expect(button.tagName).toBe('BUTTON');
    expect(button.getAttribute('type')).toBe('button');

    button.focus();
    expect(document.activeElement).toBe(button);
    fireEvent.click(button);
    expect(onClick).toHaveBeenCalledOnce();
  });

  it('leaves the tab order and ignores clicks while disabled', () => {
    const onClick = vi.fn();
    render(
      <IconButton
        variant={IconButtonVariant.Small}
        icon="refresh"
        label="Retry update"
        disabled
        onClick={onClick}
      />,
    );
    const button = screen.getByRole('button', { name: 'Retry update' });
    expect((button as HTMLButtonElement).disabled).toBe(true);
    fireEvent.click(button);
    expect(onClick).not.toHaveBeenCalled();
  });
});
