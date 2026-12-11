import { createFileRoute, Outlet } from '@tanstack/react-router';
import { ConfirmModal } from '../shared/components/ConfirmModal/ConfirmModal';
import { AppDataProvider } from '../shared/providers/AppDataContext';
import { SnackbarManager } from '../shared/providers/snackbar/SnackbarManager';
import { TauriEventProvider } from '../shared/providers/TauriEventProvider';

// Every window but the update window, which runs without the backend these providers need.
export const Route = createFileRoute('/_app')({
  component: AppLayout,
});

function AppLayout() {
  return (
    <AppDataProvider>
      <TauriEventProvider>
        <SnackbarManager>
          <Outlet />
          <ConfirmModal />
        </SnackbarManager>
      </TauriEventProvider>
    </AppDataProvider>
  );
}
