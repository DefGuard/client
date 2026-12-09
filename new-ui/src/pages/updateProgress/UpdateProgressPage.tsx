import './style.scss';
import { useMutation } from '@tanstack/react-query';
import { api } from '../../shared/rust-api/api';
import { UpdateFailed } from './components/UpdateFailed/UpdateFailed';
import { UpdateInProgress } from './components/UpdateInProgress/UpdateInProgress';
import { useUpdateWindowState } from './hooks/useUpdateWindowState';

export const UpdateProgressPage = () => {
  const state = useUpdateWindowState();
  const { mutate: restart, isPending } = useMutation({
    mutationFn: api.restartFromUpdateWindow,
  });

  return (
    <main id="update-progress-page" data-tauri-drag-region>
      {state === 'failed' ? (
        <UpdateFailed loading={isPending} onRestart={() => restart()} />
      ) : (
        <UpdateInProgress />
      )}
    </main>
  );
};
