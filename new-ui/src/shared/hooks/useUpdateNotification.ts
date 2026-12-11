import { useEffect, useRef } from 'react';
import { Snackbar } from '../providers/snackbar/snackbar';
import { SnackbarVariant } from '../providers/snackbar/types';
import { isPresent } from '../utils/isPresent';
import { useUpdateAvailable } from './useUpdateAvailable';

// Shared by every mounted header, so each version is announced once.
const notified = new Set<string>();

export const resetUpdateNotifications = () => notified.clear();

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
    if (notified.has(version)) return;
    notified.add(version);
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
