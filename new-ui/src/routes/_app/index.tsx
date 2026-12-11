import { createFileRoute, Navigate } from '@tanstack/react-router';

export const Route = createFileRoute('/_app/')({
  component: Component,
});

function Component() {
  return <Navigate to="/empty" />;
}
