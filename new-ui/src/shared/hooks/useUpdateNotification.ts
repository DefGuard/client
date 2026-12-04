import { useEffect, useRef } from 'react';
import { create } from 'zustand';
import { Snackbar } from '../providers/snackbar/snackbar';
import { SnackbarVariant } from '../providers/snackbar/types';
import { isPresent } from '../utils/isPresent';
import { useUpdateAvailable } from './useUpdateAvailable';

interface NotifiedStore {
  notified: string[];
  markNotified: (version: string) => void;
}

export const useUpdateNotificationStore = create<NotifiedStore>((set) => ({
  notified: [],
  markNotified: (version) => {
    set((state) => ({ notified: [...state.notified, version] }));
  },
}));

const snackbarId = 'update-available';

export const useUpdateNotification = (onUpdateNow: () => void) => {
  const { updateAvailable, latest } = useUpdateAvailable();
  const version = updateAvailable ? latest?.version : undefined;
  const onUpdateNowRef = useRef(onUpdateNow);

  useEffect(() => {
    onUpdateNowRef.current = onUpdateNow;
  }, [onUpdateNow]);

  useEffect(() => {
    if (!isPresent(version)) return;
    const { notified, markNotified } = useUpdateNotificationStore.getState();
    if (notified.includes(version)) return;
    markNotified(version);
    const anchor = Snackbar.custom({
      id: snackbarId,
      variant: SnackbarVariant.Success,
      text: 'New update available',
      dismissible: true,
      persistent: true,
      action: {
        text: 'Update now',
        onClick: () => {
          anchor.dismiss();
          onUpdateNowRef.current();
        },
      },
    });
  }, [version]);
};
