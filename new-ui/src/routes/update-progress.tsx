import { createFileRoute } from '@tanstack/react-router';
import { UpdateProgressPage } from '../pages/updateProgress/UpdateProgressPage';

export const Route = createFileRoute('/update-progress')({
  component: UpdateProgressPage,
});
