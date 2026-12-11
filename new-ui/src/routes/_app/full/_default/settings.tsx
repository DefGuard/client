import { createFileRoute } from '@tanstack/react-router';
import { SettingsPage } from '../../../../pages/full/SettingsPage/SettingsPage';

export const Route = createFileRoute('/_app/full/_default/settings')({
  component: SettingsPage,
});
