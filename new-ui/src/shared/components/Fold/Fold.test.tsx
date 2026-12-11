import { render, screen } from '@testing-library/react';
import { describe, expect, it } from 'vitest';
import { Fold } from './Fold';

const renderFold = (open: boolean) =>
  render(
    <Fold open={open}>
      <button type="button">Edit</button>
    </Fold>,
  );

describe('Fold', () => {
  it('makes folded content inert so its controls leave the tab order', () => {
    const { container } = renderFold(false);
    expect(container.querySelector('.fold-content')?.hasAttribute('inert')).toBe(true);
  });

  it('keeps open content interactive', () => {
    const { container } = renderFold(true);
    expect(container.querySelector('.fold-content')?.hasAttribute('inert')).toBe(false);
    expect(screen.getByRole('button', { name: 'Edit' })).toBeDefined();
  });
});
