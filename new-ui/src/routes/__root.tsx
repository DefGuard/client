import type { QueryClient } from '@tanstack/react-query';
import { createRootRouteWithContext, Outlet, useLocation } from '@tanstack/react-router';
import { ConfirmModal } from '../shared/components/ConfirmModal/ConfirmModal';
import { AppDataProvider } from '../shared/providers/AppDataContext';
import { SnackbarManager } from '../shared/providers/snackbar/SnackbarManager';
import { TauriEventProvider } from '../shared/providers/TauriEventProvider';

interface RouterContext {
  queryClient: QueryClient;
}

export const Route = createRootRouteWithContext<RouterContext>()({
  component: RootComponent,
  pendingMs: 500,
  pendingMinMs: 250,
});

function RootComponent() {
  const { pathname } = useLocation();
  // the update window runs without the client's backend, which these providers need
  if (pathname.startsWith('/update-progress')) return <Outlet />;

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
