import { createFileRoute } from '@tanstack/react-router';
import { SessionTimeoutPage } from '../../../pages/full/SessionTimeoutPage/SessionTimeoutPage';

export const Route = createFileRoute('/_app/full/session-timeout')({
  component: SessionTimeoutPage,
});
