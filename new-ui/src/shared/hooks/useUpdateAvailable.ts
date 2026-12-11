import { useQuery } from '@tanstack/react-query';
import {
  getAppConfigQueryOptions,
  getLatestAppVersionQueryOptions,
} from '../rust-api/query';
import type { NewAppVersionInfo } from '../rust-api/types';

export const useUpdateAvailable = (): {
  updateAvailable: boolean;
  latest: NewAppVersionInfo | undefined;
} => {
  const { data: config } = useQuery(getAppConfigQueryOptions);
  const checkForUpdates = config?.check_for_updates ?? false;
  const { data: latest } = useQuery({
    ...getLatestAppVersionQueryOptions,
    enabled: checkForUpdates,
  });

  return {
    updateAvailable: checkForUpdates && latest?.update_available === true,
    latest,
  };
};
