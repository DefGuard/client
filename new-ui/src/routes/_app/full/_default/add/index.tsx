import { createFileRoute } from '@tanstack/react-router';
import { AddPage } from '../../../../../pages/full/AddPage/AddPage';

export const Route = createFileRoute('/_app/full/_default/add/')({
  component: AddPage,
});
