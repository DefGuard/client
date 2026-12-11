import { createFileRoute } from '@tanstack/react-router';
import { UpdatePage } from '../../../../pages/full/UpdatePage/UpdatePage';

export const Route = createFileRoute('/_app/full/_default/update')({
  component: UpdatePage,
});
