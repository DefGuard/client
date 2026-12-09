import { useQuery, useQueryClient } from '@tanstack/react-query';
import { listen } from '@tauri-apps/api/event';
import { useEffect } from 'react';
import { getUpdateWindowStateQueryOptions } from '../../../shared/rust-api/query';
import { TauriEvent, type UpdateWindowState } from '../../../shared/rust-api/types';

export const useUpdateWindowState = (): UpdateWindowState => {
  const queryClient = useQueryClient();
  const { data } = useQuery(getUpdateWindowStateQueryOptions);

  useEffect(() => {
    const unlisten = listen<UpdateWindowState>(
      TauriEvent.UpdateWindowStateChanged,
      (event) => {
        queryClient.setQueryData(
          getUpdateWindowStateQueryOptions.queryKey,
          event.payload,
        );
      },
    );
    // a failure emitted before the listener existed reached nobody
    void unlisten.then(() =>
      queryClient.invalidateQueries({
        queryKey: getUpdateWindowStateQueryOptions.queryKey,
      }),
    );
    return () => {
      void unlisten.then((fn) => fn());
    };
  }, [queryClient]);

  return data ?? 'in_progress';
};
